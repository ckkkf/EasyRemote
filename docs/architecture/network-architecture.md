# 网络架构

> 上游文档：[总体架构](overview.md)（3.2 通道表、4.2 的 ⑤⑥⑦）、[服务端架构](server-architecture.md) 第 8 节（中继格式）。
> 本文描述数据面：候选收集 → STUN → 打洞 → 选路 → 中继降级 → 可靠字节流 → 媒体分片 → 重放与自适应 → 切换恢复 → 诊断指标。
>
> 核实基准：2026-11-28 工作树。**重要前提**：`er-net` 的各组件都已实现并有单测，但"选路/降级/切换"的**编排**尚未接入 `er-agent`（见第 9 节）。凡属此类的段落都标了"未接线"。

## 目录

- [1. 数据面总览](#1-数据面总览)
- [2. 候选收集](#2-候选收集)
- [3. STUN](#3-stun)
- [4. 打洞](#4-打洞)
- [5. 路径选择](#5-路径选择)
- [6. 中继与降级](#6-中继与降级)
- [7. 可靠字节流](#7-可靠字节流)
- [8. 媒体分片与 NACK](#8-媒体分片与-nack)
- [9. 重放防护](#9-重放防护)
- [10. 带宽自适应](#10-带宽自适应)
- [11. 网络切换与恢复](#11-网络切换与恢复)
- [12. 诊断指标的定义与计算](#12-诊断指标的定义与计算)
- [13. 现状与参数速查](#13-现状与参数速查)

---

## 1. 数据面总览

一条 UDP socket 承载全部数据面流量。发送/接收按 `MediaHeader.kind` 分流：

| kind | 值 | 加密 | 可靠性 | 用途 |
|---|---|---|---|---|
| `Video` | 1 | AEAD（视频密钥+视频前缀） | 不可靠（不重传） | H.264 Annex-B 分片 |
| `Audio` | 2 | AEAD（音频密钥+音频前缀） | 不可靠 | AAC/Opus 帧 |
| `Feedback` | 3 | AEAD（视频密钥+视频前缀） | 不可靠（丢了就等下一次） | 收端报告：丢包/抖动/RTT/NACK |
| `Probe` | 4 | AEAD | 不可靠 | 连通性探测（回显 nonce） |
| `Handshake` | 5 | **明文**（Noise 自身加密） | 靠重试 | Noise XX 的 3 条消息 |
| `Control` | 6 | AEAD（控制密钥+控制前缀） | **可靠**（内嵌 `ReliableSender`） | `Frame`（输入/剪贴板/文件消息/统计） |

设计取舍：

- **控制与媒体共用一条 socket**：NAT 映射只需打一次；代价是控制流的重传与媒体争抢同一队列（用不同 `kind` 分流，OS 层面无优先级）。
- **媒体永不重传**：实时视频重传只会加重拥塞；恢复靠 NACK + 关键帧。
- **反馈也是不可靠的**：丢一条 `Feedback` 只是让发送端晚 100ms 知道，不需要重传。

---

## 2. 候选收集

### 2.1 候选种类与优先级

| 种类 | `CandidateDto.kind` | 优先级 | 生成方式 | 何时有效 |
|---|---|---|---|---|
| 主机 | `host` | 100 | 枚举本机网卡地址（`if-addrs`），排除 loopback/组播 | 同一局域网 |
| 服务器反射 | `srflx` | 80 | 用**同一个**已绑定的 UDP socket 向 STUN 查询，拿到 NAT 映射后的地址 | NAT 为 endpoint-independent 时 |
| 中继 | `relay` | 10 | 控制面 `POST /sessions/:id/relay` 分配 tag | 前两者都失败 |

`CandidateDto::priority_for` 与 `CandidateKind::priority` 必须一致（都是 100/80/10）；不一致会导致"同一候选在两端口径不同"，改一处要改两处。

### 2.2 收集流程（`er-net/src/candidate.rs`）

```
socket = UdpSocket::bind(0.0.0.0:media_port 或 :0)
    │
    ├─ host_candidates(local_addr)
    │     ├─ 若绑定在具体 IP → 只用这一个
    │     └─ 若绑定 0.0.0.0 → 枚举所有非 loopback 单播地址，端口取绑定端口
    │
    └─ if !stun_servers.is_empty()
          query_any(socket, servers, timeout)  // 复用同一 socket，保证映射一致
             ├─ Ok(mapped) → 追加 srflx(mapped, base=local)
             └─ Err(e)     → 只记 warn，不失败（LAN 与中继仍可用）
    │
    └─ 按 priority 降序、地址升序排序
```

关键细节：

- **STUN 必须复用媒体 socket**。用另一个 socket 查到的映射端口与实际媒体端口不同，srflx 候选就是废的。
- `primary_address()` 用 "`connect` 到 8.8.8.8:80 但不发包" 的技巧问内核出口地址；失败则跳过。
- `local_addresses()` 结果去重排序；若为空则退回 `primary_address()`。
- 默认 STUN：`stun:stun.l.google.com:19302`（`NetworkConfig::stun_servers`）；生产应换成自建。

### 2.3 候选在控制面的流转

```
设备A: gather() → POST /sessions/:id/candidates {candidates[]}
      ← 202 CandidateListDto{merged, generation}
服务端: 落 candidates 表（UNIQUE(session_id,device_id,generation)）
        → 转发原始列表给 B（WS Candidates）
设备B: 收到对端候选 → 与自己本地候选做"笛卡尔积"排序（计划：order_candidates）
```

限制（服务端强制）：单次 ≤32 条、地址串 ≤128 字节、字段非空；generation 单调（取 `max(hint, next)`）。

---

## 3. STUN

### 3.1 实现范围（RFC 5389 子集）

| 项 | 实现 | 说明 |
|---|---|---|
| Binding Request/Response | ✅ | `BINDING_REQUEST=0x0001`、`BINDING_SUCCESS=0x0101`、`BINDING_ERROR=0x0111` |
| MAGIC COOKIE | ✅ | `0x2112A442`，校验失败即丢弃 |
| 事务 ID | ✅ | 12 字节随机；响应必须匹配，否则继续等 |
| XOR-MAPPED-ADDRESS | ✅ | 优先解析 |
| MAPPED-ADDRESS | ✅ | 回退 |
| SOFTWARE 属性 | ✅ | 发送时带 `EasyRemote` |
| ERROR-CODE | ✅ | 解析出 3 位 class + 8 位 number（如 401） |
| 源地址校验 | ✅ | 响应必须来自查询的服务器地址，否则忽略 |
| TURN（Allocate/Refresh/ChannelData） | ❌ | 未实现；中继是自研 tag 转发，不是 TURN |
| ICE 完整状态机 | ❌ | 未实现（无 candidate pair、无 priority/foundation） |
| 认证（MESSAGE-INTEGRITY） | ❌ | 只用公开 STUN 服务器的匿名 Binding |

### 3.2 重试与超时

```
query(socket, server, timeout, attempts=2)：每次 attempt 内 send → 等 timeout
query_any(servers)：按顺序尝试，首个成功即返回；全失败返回最后一个错误（ER-3002）
```

超时值由调用方传入（`candidate::gather` 用 `NetworkConfig::candidate_timeout_ms`，默认 3000ms）。**注意**：默认值 3s × 2 次 × N 台服务器会显著拖慢首连；建议生产只配 1–2 台自建 STUN。

---

## 4. 打洞

### 4.1 现状：隐式打洞

代码里没有独立的"连通性检查"阶段。实际行为是：

```
双方拿到对端候选（按优先级排序）
  → 直接向候选地址发 Noise Handshake 消息（MediaKind::Handshake）
  → 每 400ms 一次接收窗口，失败计数，最多 12 次 / 总预算 5s
  → 收到对端第一条消息即认为"路径可通"
```

也就是说：**打洞 = "向候选地址发握手包，谁回就通"**。这对"双方都在锥形 NAT 后"通常够用（先发包的一方在 NAT 上开洞），但对以下场景会失败：

| 场景 | 失败原因 | 现状 |
|---|---|---|
| 双对称 NAT | 映射端口随机，双方发出的包到达对方 NAT 的端口永远不匹配 | 无中继降级（未接线） |
| 一方在 CGNAT 后且无 STUN | 只有 host 候选，跨网不可达 | 无中继降级 |
| IPv6-only 与 IPv4-only 混合 | 无地址族转换 | `ER-3006` 未使用 |
| 企业防火墙只放行 443/80 | UDP 全封 | 无 TCP/WS 兜底（Web 端除外） |

### 4.2 计划（未实现）

```
1) 候选对排序：order_candidates()（已实现，v4 优先）
2) 逐对探测：向每个候选发 Probe{nonce}，等回显（MediaKind::Probe 已定义）
3) 3 次失败（probe_fail_threshold）→ 换下一对
4) 全部失败 → 请求中继分配 → 用 Dest::Relay 重跑握手
5) 成功后记录 PathSnapshot（kind=Direct|Relay）
```

`NetworkConfig` 里已经为此预留了字段：`probe_interval_ms=500`、`probe_fail_threshold=3`、`relay_fallback=true`、`address_family="auto"`——**但没有任何代码读它们**（`ClientConfig` 只为将来准备）。

---

## 5. 路径选择

### 5.1 排序规则（已实现）

`path::order_candidates`：

```
sort key = (priority DESC, ip_kind_rank ASC, address ASC)
ip_kind_rank: IPv4=0, 其他=1
```

即：先看候选类型（host > srflx > relay），同类型里 IPv4 优先，再按地址字典序（保证确定性，便于复现测试）。

### 5.2 质量评分（已实现）

`path::quality_score(rtt_us, jitter_us, loss_permille) -> u8`：

```
rtt_factor    = clamp(1 - (rtt_ms  - 20) / 280, 0, 1)     // ≤20ms 满分，≥300ms 为 0
jitter_factor = clamp(1 - (jit_ms  -  5) /  55, 0, 1)     // ≤5ms 满分，≥60ms 为 0
loss_factor   = clamp(1 - loss_permille / 50, 0, 1)       // 0% 满分，≥5% 为 0
score = round(100 × (0.45×rtt_factor + 0.25×jitter_factor + 0.30×loss_factor))
```

标签映射（`PathSnapshot::label_for`）：≥85 `excellent`、70–84 `good`、50–69 `fair`、<50 `poor`。

> 权重与阈值是产品主观设定，不是物理量。调整时只改 `quality_score` 一处，并同步本文与需求文档。

### 5.3 健康监测器（已实现，未接线）

`HealthMonitor`：

| 项 | 行为 |
|---|---|
| 状态 | `Probing → Connected / Degraded / Failed` |
| RTT 平滑 | 首次直接取样本；之后 `rtt = 0.875×rtt + 0.125×sample` |
| 抖动 | `jitter = 0.875×jitter + 0.125×abs(sample - rtt)` |
| 判降级 | `jitter > 40ms` 或 `rtt > 200ms` → `Degraded` |
| 判死 | 连续失败 ≥ `fail_threshold`（默认 3，来自 `NetworkConfig.probe_fail_threshold`）→ `Failed` |
| 恢复 | 任意一次成功回复 → 失败计数清零 → `Connected` |
| 丢包率 | `probes_lost / probes_sent × 1000`（per mille，上限 1000） |

### 5.4 选路决策（计划）

```
候选对全部探测完 → 选 score 最高且 state==Connected 的路径
若最高分路径 Degraded 且存在次优路径 → 切换（需要重握手，因为对端地址变了）
若全部 Failed → 中继
```

**为什么切换必须重握手**：不同路径上 NAT 映射不同，且 `session_tag` 相同的数据报可能来自不同五元组；继续用旧密钥会让"同时存在两条路径"时的重放窗口混乱。重握手还能顺带刷新密钥（见 [security](security.md) 第 7 节）。

---

## 6. 中继与降级

### 6.1 客户端侧（`er-net/src/relay.rs`）

```
RelayClient::new(socket, endpoint, tag, local_slot)
send(payload) → [tag u32][slot u8][payload]        → endpoint
recv(buf)     → 校验来源==endpoint、tag 一致、from != local_slot
                → 去掉 5 字节头，返回 payload
```

- `local_slot`：主控端 0、被控端 1（**与服务端常量相反**：服务端 `SLOT_HOST=0`、`SLOT_CONTROLLER=1`）。
  → 这是真实的坑：`er-net` 的注释写"0 for the controller, 1 for the host"，而 `er-server` 写"0 host, 1 controller"。两端若按各自注释取值，转发会错向。**必须统一**（建议以服务端为准：host=0）。
- `recv` 会拒绝"自己发的包被回显"（`header.from == local_slot`）与来源不符的包。

### 6.2 服务端侧（`er-server/src/relay.rs`）

见 [server-architecture](server-architecture.md) 第 8 节：tag + 槽位绑定 + 原样转发；**不校验 token、不限速**。

### 6.3 降级策略（未接线）

| 触发 | 动作 | 现状 |
|---|---|---|
| 直连握手 12 次/5s 超时 | 请求中继分配 → 用 `Dest::Relay` 重发握手 | 未实现（`SessionRunner` 固定 `Dest::Direct`） |
| 已连接但质量持续 poor（score<50 超过 N 秒） | 切中继 | 未实现 |
| 中继也不可用 | 明确报 `ER-3004`，不要静默重试 | 未实现（`NetRelayUnavailable` 只在 relay 客户端 send 失败时抛） |
| 中继恢复 | 反向切回直连（"升级"） | 未实现（建议先不做，避免抖动） |

### 6.4 端口与防火墙

| 用途 | 协议/端口 | 说明 |
|---|---|---|
| 媒体/控制/握手 | UDP，任意（默认 ephemeral，可配 `NetworkConfig.media_port`） | 客户端出站即可；入站被 NAT 挡住即靠打洞/中继 |
| 中继 | UDP 3479（`relay_bind`） | 必须公网可达；部署时放行 |
| 控制面 | TCP 8787（`bind`） | 生产放 TLS 终止（443） |
| STUN | UDP 3478（外部依赖） | 自建建议与中继同机不同端口 |

---

## 7. 可靠字节流

### 7.1 报文格式（明文，交给外层 AEAD）

```
DATA: [type=1][offset u64][len u16][payload …]                  // 11 字节头
ACK : [type=2][ack_offset u64][bitmap u64][max_packet u16]      // 19 字节
```

常量：`DATA_HEADER_LEN=11`、`ACK_LEN=19`、`RELIABLE_MAX_PAYLOAD=1100`。

> 1100 的来历：数据报上限 1200 − 媒体头 20 − AEAD tag 16 = 1164；再留 64 字节余量给未来的扩展字段。可靠层不感知加密，所以它按 1100 分段，外层加密后仍 < 1200。

### 7.2 发送端（`ReliableSender`）

| 参数 | 值 | 含义 |
|---|---|---|
| `max_payload` | 1100 | 单段最大字节 |
| `window` | 64 | 在途段上限 |
| `rto` | 180 ms | 基础重传超时 |
| `max_retries` | 12 | 单段重传上限，超过置 `retries_exhausted` |

行为：

1. `enqueue(bytes)` 进待发队列（`VecDeque<u8>`，按字节而非段）；
2. `poll(now)`：先处理重传——第 i 段的退避 = `rto << min(retries, 6)`（180ms、360ms、720ms… 上限 11.5s）；
3. 再发新段，直到在途段数达到 `window`；
4. `on_ack(ack)`：清掉 `offset < ack_offset` 的段；再用 `bitmap` 清掉 `ack_offset + i×max_payload`（i∈[1,63]）已确认的段。

**没有拥塞控制**：窗口固定 64 段（≈70 KB 在途）。在 50ms RTT 的链路上上限约 11 Mbps——够控制流与文件，不够 4K 视频（所以视频走不可靠通道）。

### 7.3 接收端（`ReliableReceiver`）

```
on_data(body):
  解析失败 → None
  offset + len <= expected          → 重复计数（duplicate_packets++），仍回 ACK
  offset == expected                → 追加到 stream，expected += len，再排空 out_of_order 中连续的段
  offset >  expected                → 放进 BTreeMap（上限 window×2 = 128 段），超限计为重复并丢弃
  返回 current_ack()
```

`current_ack()` 的位图语义：bit i（i≥1）表示 `expected + i×max_payload` 已在 `out_of_order` 中；bit 0 恒为 0（`ack_offset` 本身已隐含连续）。

### 7.4 帧重组（`FrameReader`）

可靠流交付的是**字节流**，`FrameReader` 负责切帧：

```
buffer.len() < 8            → 等更多
peek_header(buffer[..8])    → (kind, len)
buffer.len() < 8 + len      → 等更多
切出 Frame::decode(...)      → 失败则丢这一帧（其后字节仍保留）
```

注意：`FrameReader` 在 decode 失败时只丢"这一帧"，不会清空 buffer——如果对端持续发送畸形帧，会形成"每次重试都从同一位置失败"的死循环。建议改为"失败即丢弃整个 buffer 并重置连接"（未实现）。

### 7.5 ACK 时序（`er-agent`）

- 收到 DATA 立刻回一条 ACK（`on_data` 的返回值）；
- 另外每 20ms 至少发一条 ACK（`send_ack`），保证"只有单向数据"时对端也能推进；
- ACK 本身也走 `MediaKind::Control` 的 AEAD 路径，用独立 `control_seq` 作为 nonce 计数。

---

## 8. 媒体分片与 NACK

### 8.1 分片

```
fragment_frame(frame_id, data, max_payload=1164, start_seq, session_tag, kind)
  count = ceil(len / 1164)（空帧也是 1 片）
  header{kind, session_tag, seq=start_seq+i, frame_id, fragment_index=i, fragment_count=count}
  每片独立 AEAD（AD = 整个 20 字节头）
```

- `MAX_FRAGMENTS = 4096` → 单个 access unit 上限 ≈ 4096 × 1164 ≈ **4.66 MB**（4K 关键帧可能逼近，需要监控）。
- 视频与音频的 `seq` **各自独立计数**（`next_video_seq` / `next_audio_seq`），因为两者用不同 nonce 前缀；共用计数器会让重放窗口错乱。

### 8.2 重组

`FrameAssembler`：

| 规则 | 行为 |
|---|---|
| 首片到达 | 建 `PartialFrame{expected, received=0, offsets: Vec<Option<(usize,usize)>>}` |
| `fragment_count` 不一致 | 丢弃整个 frame，`dropped++` |
| 重复片 | 忽略（`offsets[idx].is_some()`） |
| 收齐 | 按 `fragment_index` 顺序拼接，返回 `AssembledFrame{frame_id, data, keyframe}` |
| 超时 | `expire(now)`：`now - first_seen > 250ms` 丢弃并计数 |

**为什么要按 index 拼接而不是按到达顺序**：乱序到达时按到达顺序拼会得到错误的比特流。`offsets` 记录了每片在 `payload` 里的位置，最后按索引顺序重排。

### 8.3 关键帧识别

`contains_keyframe(data)` 扫描 Annex-B 起始码（`00 00 01` 或 `00 00 00 01`），看 NAL type 是否为 5（IDR）或 7（SPS）。首片命中即标记 `keyframe`；整帧重组后再扫一次（防止首片丢失时漏判）。

### 8.4 NACK 与关键帧请求

`MediaReceiver::on_frame_complete`：

```
if frame_id > expected_frame:
    missing = frame_id - expected_frame
    nack 追加 [expected_frame .. frame_id)（最多 64 个）
    frames_lost += missing
    if missing > 3: need_keyframe = true
elif frame_id < expected_frame:
    frames_late += 1
expected_frame = frame_id + 1
```

`feedback()` 输出：`{highest_seq, received_bitmap(当前恒 0), loss_permille, jitter_us, rtt_us, queue_delay_ms, target_bitrate_kbps, nack, request_keyframe}`。

**现状（重要）**：

- `nack` 与 `request_keyframe` 会通过 `SessionEvent::Feedback` 交给上层，但**没有任何上层代码消费它们**；
- 发送端没有"按 NACK 重传媒体"的实现（按设计也不该重传视频），但"请求关键帧 → 编码器强制 IDR"这条链路缺失；
- `received_bitmap` 恒为 0（未实现按包位图）。

→ 结论：**丢包恢复目前只有"等下一个自然关键帧"**（`VideoProfile.keyframe_interval=120` 帧 ≈ 2 秒 @60fps）。要做低延迟恢复，必须实现"收到 `request_keyframe` → `Encoder::set_bitrate` 式重启 或 编码器 force-IDR 参数"。

### 8.5 损失与延迟的权衡

| 策略 | 恢复时间 | 带宽代价 | 现状 |
|---|---|---|---|
| 等自然关键帧 | ≤ GOP 长度（2s） | 0 | 唯一可用 |
| 请求 IDR | 1 个 RTT + 编码延迟 | 一个关键帧（视分辨率 100–500 KB） | 未实现 |
| NACK 重传分片 | 1 个 RTT | 重传字节 | 未实现（且对实时视频不推荐） |
| FEC | 0（无 RTT） | 固定冗余（10–30%） | 未实现 |

---

## 9. 重放防护

两套机制，对应两种通道：

### 9.1 流记录（`RecordSender/RecordReceiver`）

```
record = [counter u64 BE][ciphertext …]        // 计数器同时作为 AEAD 的 AAD
nonce  = [prefix 4B][counter 8B]               // 共 12 字节
接收端：counter != next_counter → 拒绝
          counter <  next_counter → ReplayDetected
          counter >  next_counter → RecordOutOfOrder
```

严格递增意味着"乱序即拒绝"——所以流记录只能跑在有序传输上（TCP/本进程管道）。当前 `RecordSender/Receiver` **没有**被 `er-agent` 使用（控制流走的是数据报 + 可靠层），保留给未来的 TCP/WS 隧道。

### 9.2 数据报（`PacketSender/PacketReceiver` + `ReplayWindow`）

```
nonce = [prefix 4B][seq 8B]
接收：先解密（AEAD 认证失败即丢），再走 1024 位滑动窗口：
  seq > highest      → 窗口右移 (seq-highest) 位，置 bit0，接受
  highest - seq >= 1024 → 拒绝（太旧）
  该位已置           → 拒绝（重复）
  否则               → 置位，接受
```

要点：

- **先解密再判重**：顺序不能反。反了会让攻击者用伪造 seq 撑爆窗口，把合法包挤出去（DoS）。
- 窗口 1024 位 = 128 字节，按 60fps×每帧 10 片 ≈ 600 包/秒计，可覆盖约 1.7 秒的乱序——足够。
- 窗口只对"同一密钥+同一前缀"的流有意义。视频/音频/控制各有独立 `PacketReceiver` 实例，互不干扰。

### 9.3 前缀分配（防 nonce 复用）

| 通道 | 密钥 | 前缀 |
|---|---|---|
| 控制（出） | `control_c2s` 或 `control_s2c` | `[0xC0,0x01,0x00,0x00]` |
| 控制（入） | 对方向 | `[0xC0,0x01,0x00,0x01]` |
| 视频（出） | `media_c2s`/`media_s2c` | `media_prefix_*`（SHA-256("er-media-prefix-c2s"‖hash)[..4]） |
| 音频（出） | 同视频密钥 | 视频前缀末字节 `^ 0x01` |
| 反馈 | 同视频 | 复用视频前缀（与视频共用 nonce 空间，但 seq 取自 `next_video_seq`） |

**为什么控制前缀是常量也没问题**：控制密钥按方向不同（`c2s`/ `s2c`），同一方向同一会话内只有一个发送者，且 `control_seq` 单调。跨会话复用同一前缀时密钥已不同（密钥由 handshake_hash + ticket 派生）。

---

## 10. 带宽自适应

### 10.1 控制器（已实现，未接线）

`BitrateController`（AIMD）：

```
on_feedback(fb):
  if fb.loss_permille >= 30:
      current = max(min, current × 0.80)          // 丢包 ≥3%：乘性下降
  elif fb.loss_permille <= 5 and since_last >= 500ms:
      current = min(max, current + max(current/20, 64))   // 丢包 ≤0.5%：加性上升（5%，至少 64kbps）
  if fb.target_bitrate_kbps > 0:
      current = clamp(min(fb.target_bitrate_kbps, current), min, max)  // 接收端天花板优先
```

初值：`(min+max)/2`；`min` 至少 100 kbps；`max ≥ min`。

### 10.2 接收端报告

| 字段 | 计算 | 现状 |
|---|---|---|
| `loss_permille` | `frames_lost / (frames + frames_lost) × 1000` | 已实现（按帧，不按包） |
| `jitter_us` | 到达间隔的 EWMA（0.9/0.1） | 已实现（近似 RFC 3550，未做 transit 差分） |
| `rtt_us` | 直接取上一条 `Feedback.rtt_us`（回声） | 已实现（被动，不主动测量） |
| `queue_delay_ms` | `set_queue_delay(ms)` 外部注入 | 未接线（无人调用） |
| `target_bitrate_kbps` | 接收端拥塞控制给出 | 未实现（恒 0） |

### 10.3 接入编码器的现实约束

`FfmpegEncoder::set_bitrate` **会重启 ffmpeg 子进程**：

```
flush 当前编码器 → kill 子进程 → 用新 -b:v 重开 → 产生新 IDR
```

后果：

- 每次调码率 = 一次关键帧 = 一次带宽尖峰 + 一次画面重建；
- 频繁 AIMD 调整会"抖动"（每次 ±20% 都重启，代价过高）。

→ 接入时必须加**死区与最小间隔**（建议：变化 <20% 不调、两次调整间隔 ≥5s）。这条约束必须在实现前写进代码注释，否则一定会被调成"每秒重启一次"。

---

## 11. 网络切换与恢复

### 11.1 需求场景

| 场景 | 现象 | 期望行为 |
|---|---|---|
| Wi-Fi ↔ 4G 切换 | 源 IP 变了，旧五元组失效 | 重新收集候选 → 重新协商 → 恢复会话（不必重建控制面会话） |
| NAT 重绑定 | 映射端口变了，srflx 候选过期 | 同上 |
| 短暂断网（<10s） | 收不到任何包 | 保持会话，重连后请求关键帧 |
| 长时间断网 | 对端已放弃 | 明确结束 + 通知控制面 |

### 11.2 现状

**没有实现。** 具体缺口：

- `SessionRunner` 只接受来自 `self.remote` 的数据报；源地址一变，所有包被丢弃（`Ok(_) => continue`）；
- 没有空闲超时（不会因为"10 秒没包"而报错或重建）；
- `HealthMonitor` 与 `Probe` 报文都未被使用。

### 11.3 计划方案（未实现）

```
1) 会话层每 500ms 发 Probe{nonce}，同时跑 HealthMonitor
2) 连续 3 次失败 → 状态 Degraded → 通知 UI（不断流，继续发）
3) 连续 6 次失败（≈3s）→ 进入 Recovering：
     a. 重新 gather()（网卡/NAT 可能已变）
     b. 通过控制面重新交换候选（同一 session_id，generation+1）
     c. 用新候选重跑 Noise 握手（新密钥、新 session_tag 仍然相同）
     d. 成功后 RequestKeyframe + 重置 ReplayWindow
4) 30s 内未恢复 → End{reason:"network lost"}，通知控制面结束会话
```

**重放窗口必须重置**：新路径上 seq 从 0 重新开始（新 `MediaSender`），旧窗口的 `highest` 会让所有新包被判"太旧"。

**为什么允许同一 session_id 重握手**：控制面会话（授权）与对等会话（密钥）是两层。前者只有 `approved/ended` 两个关键点，后者可以多次协商。当前代码没有把两者绑定（票据一次性使用，见 [security](security.md) 第 6.4 节），所以重握手需要新票据——这也是"票据 TTL 120s"的一个副作用：**断线超过 2 分钟就无法用旧票据重连**。

---

## 12. 诊断指标的定义与计算

### 12.1 指标表

| 指标 | 定义 | 计算位置 | 单位 | 现状 |
|---|---|---|---|---|
| RTT | 一次 Probe/Ping 的往返 | `HealthMonitor`（EWMA 0.875/0.125）或 `Feedback.rtt_us` 回声 | ms | 已实现（HealthMonitor 未接线） |
| 抖动 | RTT/到达间隔的偏差 | `HealthMonitor`：`jitter = 0.875×j + 0.125×abs(sample-rtt)` | ms | 已实现 |
| 丢包率 | 丢失包/帧占比 | 收端 `frames_lost/(frames+frames_lost)`；路径侧 `probes_lost/probes_sent` | ‰ | 已实现 |
| 路径质量分 | 0–100 综合分 | `quality_score`（0.45/0.25/0.30） | 分 | 已实现 |
| 路径标签 | excellent/good/fair/poor | `PathSnapshot::label_for` | — | 已实现 |
| 编码延迟 | 提交帧到拿到 access unit | `EncoderMetrics`（`encode_us`） | ms | 已实现 |
| 采集延迟 | 帧时间戳到读出 | `CaptureMetrics`（`latency_us`） | ms | 已实现 |
| 端到端延迟 | capture+encode+network+jitter buffer+decode+render | `LatencyBudget::total_ms()` | ms | 结构已实现，数据未采集 |
| 控制回路延迟 | 上述 + input | `control_loop_ms()` | ms | 同上 |
| 主导阶段 | 最大贡献项 | `dominant_stage()` | — | 同上 |
| 帧率 | 实际输出帧/秒 | `HostStats.fps_x100` / `ClientStats.fps_x100` | fps×100 | 类型已定义，采集未接线 |
| 码率 | 实际发送码率 | `HostStats.bitrate_kbps` | kbps | 同上 |
| 队列深度 | 编码器待处理帧 | `HostStats.queue_depth` | 帧 | 同上 |
| 中继计数器 | 转发/丢弃分类 | `RelayStatsSnapshot` | 次/字节 | 已实现，无出口 |

### 12.2 展示规则（UI 契约）

1. **没有数据就显示"无数据"**，不要显示 0（0 会被误读为"完美"）。
2. 指标必须带采样窗口（"最近 5s"）、样本数（"12 次心跳"）。`apps/web/src/pages/DiagnosticsPage.tsx` 已经在这么做（显示"心跳采样 N 次"）。
3. 直连/中继必须显式标注（`PathKind::Direct|Relay`），不允许用"已连接"糊过去。
4. 中继时不得显示"P2P 成功"；反之亦然。

### 12.3 一次"连接质量"的完整判定（建议算法，未实现）

```
quality = quality_score(rtt_ms, jitter_ms, loss_permille)
if path.kind == Relay:  quality = min(quality, 80)   // 中继上限，提示用户
if loss_permille > 100: quality = min(quality, 40)
if state != Connected:  quality = 0
```

---

## 13. 现状与参数速查

### 13.1 状态表

| 能力 | 状态 |
|---|---|
| host/srflx 候选收集 | 已实现 |
| STUN Binding | 已实现（无认证/TURN） |
| 显式打洞（Probe/连通性检查） | 未实现 |
| 候选对排序 | 已实现（未被调用） |
| 路径评分/标签 | 已实现（未被调用） |
| 健康监测 | 已实现（未被调用） |
| 中继客户端/服务端 | 已实现（回环测试通过） |
| 自动中继降级 | 未实现 |
| 可靠字节流 | 已实现（含丢包/乱序/重复测试） |
| 媒体分片/重组 | 已实现 |
| NACK 生成 | 已实现（无消费者） |
| 关键帧请求 → 编码器 | 未实现 |
| 重放窗口 | 已实现（1024 位） |
| 带宽自适应 | 已实现（未被调用） |
| 网络切换恢复 | 未实现 |
| 诊断指标计算 | 部分（结构齐、数据缺） |

### 13.2 参数速查

| 参数 | 值 | 位置 |
|---|---|---|
| `RELIABLE_MAX_PAYLOAD` | 1100 | `er-net/src/reliable.rs` |
| 可靠窗口 | 64 段 | 同上 |
| RTO | 180 ms（退避上限 `<<6`） | 同上 |
| 重传上限 | 12 | 同上 |
| `DATA_HEADER_LEN` / `ACK_LEN` | 11 / 19 | 同上 |
| `MEDIA_HEADER_LEN` | 20 | `er-proto/src/media.rs` |
| `MAX_DATAGRAM` | 1200 | 同上 |
| 媒体分片有效载荷 | 1164（1200−20−16） | `er-net/src/media_transport.rs` |
| `MAX_FRAGMENTS` | 4096 | `er-proto/src/media.rs` |
| 重组超时 | 250 ms | 同上 |
| 重放窗口 | 1024 位 | `er-crypto/src/record.rs` |
| 握手重试 | 12 次 / 5 s | `er-agent/src/session.rs` |
| 接收窗口（单次等待） | 400 ms | 同上 |
| 探测间隔 | 500 ms（配置项，未使用） | `er-core/src/config.rs` |
| 判死阈值 | 3 次（配置项，未使用） | 同上 |
| 候选超时 | 3000 ms | 同上 |
| STUN 尝试 | 2 次/服务器 | `er-net/src/stun.rs` |
| ACK 周期 | 20 ms | `er-agent/src/session.rs` |
| tick 周期 | 10 ms | 同上 |
