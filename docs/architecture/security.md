# 安全模型

> 上游文档：[总体架构](overview.md) 第 3 节（边界）、[网络架构](network-architecture.md) 第 9 节（重放）、[服务端架构](server-architecture.md) 第 5/8 节（令牌与中继）。
> 本文给出威胁模型、身份与授权链条、密钥派生、权限模型、数据面保护、以及**尚未覆盖的风险**。
>
> 核实基准：2026-11-28 工作树。文中所有密码学参数都能在 `crates/er-crypto`、`crates/er-server` 中找到对应常量。

## 目录

- [1. 信任边界](#1-信任边界)
- [2. 威胁模型（STRIDE）](#2-威胁模型stride)
- [3. 设备身份与指纹](#3-设备身份与指纹)
- [4. 配对码](#4-配对码)
- [5. 票据（授权凭证）](#5-票据授权凭证)
- [6. Noise XX 与票据 prologue](#6-noise-xx-与票据-prologue)
- [7. 密钥派生与会话密钥](#7-密钥派生与会话密钥)
- [8. 重放防护](#8-重放防护)
- [9. 权限模型](#9-权限模型)
- [10. 文件路径沙箱](#10-文件路径沙箱)
- [11. 剪贴板权限](#11-剪贴板权限)
- [12. 中继零知识](#12-中继零知识)
- [13. 日志脱敏](#13-日志脱敏)
- [14. 本地密钥存储](#14-本地密钥存储)
- [15. 未覆盖的风险与后续计划](#15-未覆盖的风险与后续计划)

---

## 1. 信任边界

```
┌──────────────┐          TLS（部署层）           ┌────────────────────┐
│ 控制器        │◄───────────────────────────────►│ 控制面 er-server    │
│ （可能被入侵） │   REST/WS：身份、授权、候选      │ 信任级别：高        │
└──────┬───────┘                                 │ 可见：元数据        │
       │                                         └─────────┬──────────┘
       │  UDP：Noise + AEAD（端到端）                       │ 只转发密文
       │                                                    ▼
       │                                          ┌────────────────────┐
       │                                          │ 中继（可能被入侵）  │
       │                                          │ 信任级别：低        │
       │                                          └─────────┬──────────┘
       ▼                                                    │
┌──────────────┐  ◄──────────────────────────────────────────┘
│ 被控端        │   数据面：画面/输入/文件/剪贴板 全程 AEAD
│ （可能被入侵） │
└──────────────┘
```

三条信任假设（如果它们不成立，本模型失效）：

1. **控制面是可信的**：它签发授权、保存设备公钥与令牌哈希。控制面被入侵 = 可以给任意设备签发会话票据（但仍无法解密数据面，除非再伪装成设备完成 Noise 握手——见第 6 节）。
2. **中继是不可信的**：设计上假设它可能被完全控制，因此不得持有任何密钥。
3. **设备本地是"半可信"的**：同一用户下的恶意进程可以读密钥文件（见第 14、15 节），这在桌面产品里是既定风险。

---

## 2. 威胁模型（STRIDE）

| 类别 | 具体威胁 | 现有对策 | 缺口/备注 |
|---|---|---|---|
| **S**poofing（伪装） | 攻击者冒充被控端骗取画面 | Noise XX 双向静态密钥认证 + 设备公钥在注册时绑定 + `expected_remote` 校验 | 公钥绑定发生在"首次注册"，账号被盗即可注册新设备（无二次确认） |
| | 冒充控制面（中间人） | 端到端 AEAD；控制面证书错误会导致登录失败 | 客户端**未强制** TLS 校验（依赖 `reqwest` 默认 rustls 行为）；开发默认 `http://127.0.0.1` |
| **T**ampering（篡改） | 篡改媒体/输入 | ChaCha20-Poly1305，AAD 绑定 20 字节头 | 头部 `fragment_count` 等字段被改会导致丢帧而非报错（可接受） |
| | 篡改票据 | HMAC-SHA256 + 常数时间比较 | — |
| **R**epudiation（抵赖） | 否认发起过远控 | `audit_log` 记录 actor/target/detail/remote_addr | 审计表**无查询接口**，且未做完整性保护（可被 DBA 改） |
| **I**nformation disclosure（泄露） | 中继窃取画面 | 中继只看到密文 | 见第 12 节 |
| | 日志泄露剪贴板/按键 | `PeerMessage::is_sensitive()` + `logging::redact` | **调用方必须自觉**；没有编译期强制 |
| | 令牌泄露 | 设备令牌只存 SHA-256；refresh 轮换 + 家族撤销 | 访问令牌是自签 JWT，无法单条吊销 |
| **D**enial of service | 洪水输入事件 | `InputSession` 令牌桶 1000 eps / burst 250 | 中继无限速、WS 无背压（见 [overview](overview.md) R7） |
| | 超大帧/分片炸弹 | `MAX_FRAME_LEN` 先校验后分配；`MAX_FRAGMENTS`；`MAX_CHUNK_LEN` | `fragment_frame` 超限是 panic 而非错误 |
| **E**levation of privilege | 控制器越权注入 | `SessionPermissions.input` 由控制面裁剪 + 审批 | **被控端不做运行时二次校验**（见 9.4） |
| | 未信任设备发起连接 | `devices.trusted` 字段存在 | **未强制**：`create_session` 不检查 `trusted` |

---

## 3. 设备身份与指纹

### 3.1 两把长期密钥

| 密钥 | 算法 | 用途 | 存储 |
|---|---|---|---|
| 签名密钥 | Ed25519 | 设备身份、公钥注册、指纹 | `identity.json`（0600） |
| 静态密钥 | X25519 | Noise XX 的静态密钥 | 同上 |

`DeviceIdentity` 同时持有两者；`noise_static_public()` 给对端做 pinning，`public_key()` 给控制面做注册。

### 3.2 指纹

```
fingerprint = hex( SHA-256(Ed25519 公钥)[..8] )   // 16 个 hex 字符
```

- 服务端在注册时计算并存入 `devices.fingerprint`（`routes/devices.rs` 用 `sha256_hex(public_key)[..16]`）。
- 用途：让用户在两台设备上口头/扫码比对，防止"账号被盗后偷偷加了一台设备"。
- **限制**：16 hex = 64 位，抗碰撞强度足够做"人工比对"，但不足以做机器信任决策。真正的信任来自 Noise 握手里对 `expected_remote` 的完整 32 字节比较。

### 3.3 注册时的身份绑定

```
POST /devices {name, capabilities, public_key(base64 Ed25519), os_version}
  → 服务端 decode 32 字节公钥（失败即 400）
  → 生成 device_token（前缀 erd），只存 SHA-256
  → 返回一次（之后无法再取，丢失需重新注册）
```

注意：`public_key` 是 **Ed25519** 公钥；Noise 用的是 **X25519** 静态公钥。当前协议里没有把 X25519 静态公钥上传给控制面——对端的 `expected_remote` 从哪来？答案是：**目前的 e2e/selftest 是直接传内存里的公钥**，生产链路缺少"交换 Noise 静态公钥"的字段。这是必须补的协议缺口（见第 15 节 X1）。

---

## 4. 配对码

### 4.1 目标

让"新设备加入账号"这一步需要**物理接近或带外信道**，避免仅凭密码就把陌生设备加进来。

### 4.2 实现（服务端）

```
POST /pairings {device_id}
  code = 6 位随机数字（000000–999999，均匀）
  code_hash = HMAC-SHA256(ticket_secret, "pair|<pairing_id>|<code>")   // hex
  存 pairings{code_hash, attempts=0, expires_at=now+300s}

POST /pairings/confirm {pairing_id, code}
  校验：未过期、attempts < 5、code 形状合法、常数时间比较 hash
  成功 → confirmed=1；并 `update_device(..., trusted=Some(true))`（已实现）
  失败 → attempts+1；达 5 次返回 ER-2009（作废，需重新申请）
```

### 4.3 安全分析

| 项 | 评估 |
|---|---|
| 码空间 | 10^6；5 次尝试 → 盲猜成功率 ≤ 5×10^-6 |
| 限次 | 每次配对 5 次，超限作废（`MAX_PAIRING_ATTEMPTS=5`） |
| TTL | 300s（`DEFAULT_PAIRING_TTL_SECS`） |
| 存储 | 只存 HMAC，泄露数据库也无法反推（但可离线爆破 10^6 空间——**如果攻击者拿到 `ticket_secret`**，所以 secret 必须强随机） |
| 传输 | 码在 `PairingDto` 里**明文**返回给调用方；设计上应由"已在账号内的设备"展示给用户，再由新设备输入 |
| 现状缺口 | 没有任何"新设备输入码"的端点：`confirm` 要求调用者已登录（用户令牌）。因此当前配对实际是"已登录用户确认某设备可信"，**不构成对新设备的带外验证** |

---

## 5. 票据（授权凭证）

### 5.1 会话票据（`st1`）

服务端 `er-server/src/ticket.rs`：

```
payload  = {"session_id","host_device_id","controller_device_id","permissions","issued_at","expires_at"}
sig      = HMAC-SHA256(ticket_secret, "st1|<session_id>|<host>|<controller>|<perm_bits>|<expires_at>")
token    = "st1." + b64url(payload_json) + "." + b64url(sig)
```

- `expires_at = min(now + ticket_ttl, session.expires_at)`（票据不会活过会话）。
- 校验：三段式、版本前缀、常数时间比较签名、过期检查。
- **单次使用**：代码里没有 nonce/已用标记，所以严格说不是"一次性"；它的时效性靠 120s TTL + 会话状态（终态时 `ticket=NULL`）。

### 5.2 中继令牌（`rly1`）

```
sig   = HMAC-SHA256(ticket_secret, "relay|<tag>|<session_id>|<expires_at>")
token = "rly1." + expires_at + "." + b64url(sig)
```

校验函数 `verify_relay_token` 存在并有单测，但**中继转发路径不调用它**（见第 12 节）。

### 5.3 两套票据实现的冲突（必须修）

| 项 | `er-server/src/ticket.rs` | `er-crypto/src/ticket.rs` |
|---|---|---|
| 结构 | `SessionTicket{session_id, host, controller, permissions: SessionPermissions, issued_at, expires_at}` | `SessionTicket{session_id, host, controller, permissions: u8, issued_at_ms, expires_at_ms, nonce: [u8;8]}` |
| 签名输入 | 把 `st1` 与各字段用竖线拼成一条字符串 | 序列化后的 payload JSON |
| token 形态 | 三段 `st1.payload.sig` | 两段 `payload.sig` |
| 校验入口 | `verify_ticket(secret, token, now_ms)` | `verify_ticket(secret, token, now_ms)` |
| 实际用途 | 服务端签发、测试校验 | 只有 `ticket_digest` 被 `er-agent` 使用（做 prologue） |

后果：**`er-crypto::verify_ticket` 无法验证服务端签发的三段式票据**（`split_once('.')` 会把 `st1` 当 payload）。目前没有代码路径踩到（因为客户端只调 `ticket_digest`），但一旦有人在客户端"顺手校验票据"，就会得到 `TicketInvalid` 或更糟——用错误的密钥学假设继续。

建议：删掉 `er-crypto` 里的签名/校验实现，只保留 `ticket_digest`；票据的解析与校验统一由 `er-server::ticket`（或抽到 `er-proto` 的 `ticket` 模块）提供。

---

## 6. Noise XX 与票据 prologue

### 6.1 为什么是 XX

| 模式 | 静态密钥保密 | 双向认证 | 说明 |
|---|---|---|---|
| NN | — | ❌ | 不认证 |
| NK | 发起方知道响应方 | 单向 | 客户端无法证明自己 |
| XX | ✅ | ✅ | **选它**：双方都需证明"我持有控制面登记的那把密钥" |
| IK | 响应方身份对被动观察者可见 | 单向+ | 需要预知对端静态密钥，且泄露身份 |

### 6.2 参数

```
Noise_XX_25519_ChaChaPoly_BLAKE2s
  DH: X25519
  Cipher: ChaCha20-Poly1305
  Hash: BLAKE2s
  消息上限: MAX_HANDSHAKE_MESSAGE = 4096
```

改任何一个分量都是协议破坏（`NOISE_PARAMS` 常量注释已写明）。

### 6.3 prologue 绑定授权

```
prologue = SHA-256("EasyRemote/v1/ticket-prologue" || ticket_token)
```

性质：

1. **票据 = 授权**：没有控制面签发的票据，就无法算出正确的 prologue，握手在第 2 条消息就解密失败（`er-crypto` 有专门的测试 `mismatched_prologue_breaks_the_handshake`）。
2. **票据不可跨会话复用**：token 里含 `session_id` 与 `expires_at`，为会话 A 签的票据在会话 B 上 prologue 不同。
3. **票据内容不被保密**：prologue 只用了 token 的哈希，但 token 本身是 base64 的明文 JSON——**知道 token 的人能看到 permissions 与设备 ID**。因此 token 只能经 TLS 下发，不得写日志。
4. **票据泄露 = 可离线尝试**：拿到 token 的攻击者仍需要目标设备的 X25519 静态私钥才能完成握手（XX 要求双方静态密钥）。所以票据泄露单独不构成接管，但会降低门槛（可与"伪造设备"组合）。

### 6.4 票据生命周期

| 阶段 | 行为 |
|---|---|
| 签发 | `approve`（或自动批准）时，`ticket_ttl` 与 `session_ttl` 取小 |
| 下发 | REST `SessionDto.ticket` + WS `SessionState`（无 ticket 字段）/ `IncomingSession`（含 ticket） |
| 使用 | 仅在 Noise prologue 中使用一次（握手成功后不再需要） |
| 失效 | 会话终态置 `ticket=NULL`；TTL 到期自然失效 |
| 重连 | **必须重新申请**（旧票据可能已过期）→ 断线 >120s 需要回到控制面 |

---

## 7. 密钥派生与会话密钥

### 7.1 派生过程

```
handshake_hash（Noise 输出，32B）
        │
        ├── master = "EasyRemote/v1/session" || handshake_hash || ticket_bytes
        │
        └── HKDF-SHA256(master, info="er-channel", 6 个 32B 密钥)
              label_i = "er-channel" || 0x00 || u32_be(i)      // i = 0..5
              keys[0] = control_c2s
              keys[1] = control_s2c
              keys[2] = file_c2s
              keys[3] = file_s2c
              keys[4] = media_c2s
              keys[5] = media_s2c
        另：prefix_c2s = SHA-256("er-media-prefix-c2s" || handshake_hash)[..4]
            prefix_s2c = SHA-256("er-media-prefix-s2c" || handshake_hash)[..4]
```

要点：

- **master 里带 ticket**：同一对设备、同样的 handshake_hash（理论上不会重复）但不同票据 → 不同密钥。这把"授权"钉进了密钥材料。
- **6 把密钥按通道与方向分离**：控制/文件/媒体各双向。当前 `file_*` 两把**未被使用**（文件走控制流的可靠层），属于预留。
- `expand()` 的 label 里带 `0x00` 分隔符 + 大端序号，避免 `"er-channel1"` 与 `"er-channel" + 0x01` 之类的歧义。

### 7.2 nonce 构造

```
nonce(12B) = prefix(4B) || counter_or_seq(8B, 大端)
```

### 7.3 视频/音频 nonce 前缀分离（关键）

问题：视频与音频共用 `media_*` 密钥（为省一次 HKDF），如果前缀也相同，**两个独立的 seq 空间会在同一密钥下产生重复 nonce**——这是 ChaCha20-Poly1305 的致命错误（可恢复明文、可伪造）。

方案（`er-agent/src/session.rs`）：

```
video_prefix    = media_prefix_c2s（或 s2c）
audio_prefix    = video_prefix，但最后一个字节 XOR 0x01
```

效果：

| 流 | 密钥 | 前缀 | seq 空间 |
|---|---|---|---|
| 视频 | media | P | 独立（`next_video_seq`） |
| 音频 | media | P ^ …01 | 独立（`next_audio_seq`） |
| 反馈 | media | P（与视频共用前缀） | 复用视频 seq 计数 |

风险点：反馈与视频共用前缀与计数器。只要**同一方向只有一个发送者**且计数连续，就不会重复；若未来允许多路视频（多显示器）或并行发送，必须重新设计（给每路分配独立前缀）。

### 7.4 控制通道前缀

```
control 出: prefix = [0xC0,0x01,0x00,0x00]
control 入: prefix = [0xC0,0x01,0x00,0x01]
```

前缀是常量，安全性来自"密钥按方向不同 + 每会话唯一"。这依赖 handshake_hash 唯一（Noise 的 ephemeral 保证）。

### 7.5 密钥生命周期

- 会话结束 → `SessionKeys` 随 `SessionRunner` drop → `SymmetricKey` 实现 `ZeroizeOnDrop`，内存被清零。
- **没有前向保密轮换**：会话内不 rekey；长期静态密钥泄露后，历史会话的 `handshake_hash` 仍依赖 ephemeral（XX 有 ee），所以历史流量**不会**被事后解密——除非攻击者同时拿到当时的 ephemeral 私钥（未持久化）。这一点比纯静态 DH 好。

---

## 8. 重放防护

两套机制（细节见 [network-architecture](network-architecture.md) 第 9 节）：

| 通道 | 机制 | 拒绝条件 | 错误映射 |
|---|---|---|---|
| 流记录（未启用） | 显式 64 位计数器严格递增 | `counter < next` → `ReplayDetected`；`>` → `RecordOutOfOrder` | `NetPacketAuthFailed` |
| 数据报（在用） | 1024 位滑动窗口 | 重复 / 超出窗口（`highest - seq >= 1024`） | `ReplayDetected`（在 `MediaReceiver` 里计数后丢弃，不报错） |

注意顺序：**先 AEAD 解密，再判重**。若先判重，攻击者可用伪造 seq 把窗口推到未来，挤掉合法包（DoS）。

---

## 9. 权限模型

### 9.1 位图

`SessionPermissions`（`er-proto/src/capability.rs`）6 位，`#[serde(default, deny_unknown_fields)]`：

| 位 | 字段 | 默认（`control()`） | `view_only()` | 含义 |
|---|---|---|---|---|
| 0 | `video` | ✅ | ✅ | 看画面 |
| 1 | `audio` | ✅ | ✅ | 听声音 |
| 2 | `input` | ✅ | ❌ | 键鼠/触摸注入 |
| 3 | `clipboard` | ❌ | ❌ | 剪贴板双向同步 |
| 4 | `files` | ✅ | ❌ | 文件传输 |
| 5 | `files_write` | ❌ | ❌ | 允许写入对端（否则只读） |

`to_bits()/from_bits()` 用于票据与数据库（`sessions.permissions INTEGER`）。

### 9.2 模式裁剪（控制面强制）

`service::permissions_for_mode`：

| 模式 | 结果 |
|---|---|
| `control` | 用请求值（缺省 `control()`） |
| `view` | 保留 `video/audio`，**强制** `input=false, clipboard=false, files=false, files_write=false` |
| `files` | 只保留 `files`/`files_write`，**强制** `video/audio/input/clipboard=false` |

这条裁剪发生在**创建会话时**，写进票据与数据库；之后所有展示（Web 的 `PermissionPicker`）都读它。

### 9.3 用户可见性

`SessionPermissions::summary()` 生成审批弹窗文案（如 `"screen, audio, input, files (read/write)"`）。UI 必须展示**实际授予**而非"申请"的内容——`HostApprovalModal` 展示的是 `SessionDto.permissions`（已裁剪）。

### 9.4 缺口

| 缺口 | 影响 | 建议 |
|---|---|---|
| 被控端不做运行时二次校验 | 若票据/状态被篡改（或客户端有 bug），被控端可能执行未授权输入 | 被控端在收到 `PeerMessage::Input` 前检查本地策略（用户可临时"仅观看"），不依赖控制面 |
| `trusted` 未强制 | 新注册设备（未配对）也能发起会话 | `create_session` 增加 `if !host.trusted { ER-2008/4006 }`，或按账号策略 |
| 无"每次连接确认"开关 | `require_approval` 是全局配置，不能按设备/按会话 | 增加设备级策略 |
| PIN 未校验 | `requires_pin` 字段存在但服务端忽略 | 被控端本地校验 + 限次 + 与噪声通道绑定 |
| 无权限变更（会话中升降权） | 用户想"先看后控"必须重建会话 | 增加 `PeerMessage::SetPermissions`（需重签票据） |

---

## 10. 文件路径沙箱

`er-files/src/path.rs` 是接收端最后一道防线，**不信任发送端**。接收流程：

```
FileOffer.name（单段）+ relative_dir（可选，已由发送端清理）
  → normalize_separators（\ → /）
  → 拒绝对路径（/ 开头或 X: 盘符）
  → 拒绝 Windows 设备名（CON/PRN/AUX/NUL/COM1-9/LPT1-9）
  → 拒绝 NUL 字符、空名、超长（MAX_NAME_BYTES=255、MAX_RAW_BYTES=4096）
  → relative_dir 逐段检查：拒绝 ".."、"."、空段；深度 ≤ MAX_DIR_DEPTH=32
  → 逐级 create_dir，每级检查是否为符号链接（是则中止）
  → 目标文件若已存在且是符号链接 → 即使 overwrite 也拒绝
  → 写入 .er-files/ 临时文件 → 校验 SHA-256 → 原子 rename 到最终名
```

覆盖策略：`allow_overwrite=false` 时 `overwrite` 会被降级为 `rename`；`Ask` 超时回退为 `Skip`（`ask_fallback`）。

为什么逐级检查符号链接：只检查最终路径不够——中间目录被替换成指向 `/etc` 的符号链接时，写文件会写到沙箱外。逐级 `symlink_metadata` 检查能挡住这种 TOCTOU 的常见变体（但**不能**完全消除 TOCTOU：检查与写入之间仍有窗口，需要 `O_NOFOLLOW` 或目录 fd 相对打开来彻底解决，当前未做）。

---

## 11. 剪贴板权限

### 11.1 两道闸门

| 闸门 | 层 | 默认 | 作用 |
|---|---|---|---|
| `SessionPermissions.clipboard` | 会话 | ❌ | 控制面裁决"这个会话能不能同步" |
| `ClipboardPermission` | 本地 | ❌（`deny`） | 用户在本机明确允许"远端写入我的剪贴板" |

两者都通过才写入。**读**（把本地剪贴板发出去）只受第一道闸门与 `SyncConfig.enabled/text_enabled` 控制。

### 11.2 为什么写入方向要独立授权

写入是"侵入性"的：远端可以在用户不知情时替换剪贴板内容，诱导用户粘贴恶意命令（经典 attack）。因此 `permission.rs` 的注释明确：默认拒绝，与同步开关无关。

### 11.3 回环抑制（防止 A→B→A 风暴）

两层：

1. **origin 标记**：`ClipboardUpdate.origin` 是本机 → 直接丢弃（`ApplyOutcome::Echo`）；
2. **摘要比对**：应用远端内容后记录 `last_remote_digest` 与 `pending_echo`（吸收 `pbcopy/pbpaste` 的换行归一化），下次轮询看到相同内容不再上传。

摘要计算对行尾归一化（`\r\n`/`\r` → `\n`），避免 Windows 与 Unix 之间无限来回。

### 11.4 限制

- 仅纯文本（`ClipboardContent::Text`）。图片/HTML/文件列表不在线格式中（`clipboard.rs` 注释明确）。
- 单条上限 `MAX_TEXT_BYTES = 512 KiB`；含 NUL 直接拒（`ClipboardUnsupportedFormat`）。
- `seq` 按 origin 单调，倒退视为过期（`ApplyOutcome::OutOfOrder`）。

---

## 12. 中继零知识

### 12.1 中继能看到什么

| 可见 | 不可见 |
|---|---|
| 32 位 tag、槽位号（0/1）、数据报长度、发送时间、源/目的 IP:port | 载荷内容（AEAD 密文）、会话密钥、设备身份、文件内容、剪贴板、画面 |

推论：中继可以推断"某两个 IP 在传视频"（按包长分布与频率），但无法还原内容。这是**流量分析**层面的残留风险（见第 15 节 X4）。

### 12.2 为什么密钥不会到中继

- `SessionKeys` 只在两个端点的内存中派生（`SessionKeys::derive` 的输入是 handshake_hash + ticket，两者都不发给中继）；
- 控制面只签发 ticket，不参与 handshake_hash 的计算；
- 中继代码里没有任何解密调用（`er-server/src/relay.rs` 只做 `recv_from`/`send_to`）。

### 12.3 中继的防护与缺口

| 项 | 现状 |
|---|---|
| 槽位地址绑定 | 首次绑定后地址变化即丢弃（`dropped_spoofed`） |
| tag 空间 | 32 位随机、非零；碰撞时重新抽取 |
| 过期 | 1800s TTL + 30s 清理 |
| **token 校验** | ❌ 未实现（`verify_relay_token` 未被调用）→ 任何知道 tag 的人都能在绑定前抢占槽位 |
| **速率限制** | ❌ 未实现 → 可被用作 UDP 反射/放大跳板（虽然不放大，但会消耗带宽） |
| **审计** | 只有计数器，无 per-tag 日志 |

补强顺序建议：① 每 tag 令牌桶；② 绑定前要求携带 token（把 token 从"凭证"变成"准入"）；③ 每 tag 连接数上限。

---

## 13. 日志脱敏

### 13.1 工具

`er-core/src/logging.rs`：

```
redact("")                → "<empty>"
redact("short")           → "***"                      // ≤8 字符全遮
redact("abcdefghijkl")    → "ab***kl(len=12)"
redact_opt(None)          → "<none>"
```

特点：保留首尾 2 字符用于关联，长度保留用于排障。

### 13.2 必须脱敏的对象

| 对象 | 标记方式 |
|---|---|
| 剪贴板内容 | `PeerMessage::is_sensitive()` 返回 true |
| 输入事件 | 同上 |
| PIN | 同上（`PinSubmit`） |
| device_token / refresh_token / access_token | `SecretStore` 的 `Debug` 已重写为只打印 key 名 |
| 票据 | 不打印；错误信息只说"票据无效" |
| 设备私钥 | `DeviceIdentity` 的 `Debug` 只打印公钥与指纹 |

### 13.3 缺口

- `is_sensitive()` 是**约定**，不是类型系统强制。任何 `tracing::info!(?msg)` 都会绕过它。建议给 `PeerMessage` 包一层 `LogSafe` 新类型，或在会话层统一用 `msg.name()` 记录。
- 服务端审计的 `detail` 字段可能被塞入任意字符串（`session.create` 的 detail 是拼接串，安全；但 `deny` 的 reason 来自用户，已被截断到 200 字符，未做控制字符过滤）。
- `remote_addr` 只取 `X-Forwarded-For` 首段并截断 64 字符，**可被伪造**（除非部署层覆盖该头）。审计里的 IP 只应作为线索，不能作为证据。

---

## 14. 本地密钥存储

### 14.1 现状（ADR-0006）

| 文件 | 内容 | 权限 | 写入方式 |
|---|---|---|---|
| `<data_dir>/identity.json` | Ed25519 私钥（hex）+ X25519 私钥（hex）+ created_at | 0600（Unix） | 临时文件 + `sync_all` + `rename` |
| `<data_dir>/secrets.json` | `device_token`、`refresh_token` 等键值 | 0600（Unix） | 同上 |

`data_dir` 默认：macOS `~/Library/Application Support/EasyRemote`、Windows `%APPDATA%/EasyRemote`、Linux `$XDG_CONFIG_HOME/easyremote` 或 `~/.config/easyremote`。

### 14.2 安全属性

- **原子写**：崩溃不会留下半个密钥文件（`rename` 是原子的）。
- **不落日志**：`SecretStore` 的 `Debug` 只列 key 名。
- **不导出**：API 里没有"导出私钥"。

### 14.3 风险

| 风险 | 说明 |
|---|---|
| 同用户恶意进程可读 | 0600 只挡其他用户，不挡同用户进程（桌面应用的普遍风险） |
| 备份/同步工具会复制 | Time Machine/iCloud/Dropbox 可能把 `data_dir` 带走 → 运维文档需说明排除 |
| 无加密 | 明文 hex；建议后续用 OS keychain 或 DPAPI |
| 无法撤销本地泄露 | 只能"在控制面撤销设备"（`devices.revoked`），但撤销后旧会话数据面仍可能存活（见第 15 节 X2） |

计划迁移：Keychain / Credential Manager / libsecret / Keystore，保留文件格式版本号，读取旧格式后写入新存储并擦除。

---

## 15. 未覆盖的风险与后续计划

| 编号 | 风险/缺口 | 严重度 | 现状 | 计划 |
|---|---|---|---|---|
| X1 | 协议里没有"上传 X25519 静态公钥"的字段 | **高** | 对端 `expected_remote` 只能靠带外/内存传递 | `DeviceRegisterRequest` 增加 `noise_static_key`（base64），服务端存并在会话上下发；否则 pinning 形同虚设 |
| X2 | 设备撤销不影响已建立的数据面 | 高 | UDP 会话不查库 | 短时密钥轮换（每 5 分钟重握手）或会话内定期校验 |
| X3 | 两套票据实现 | 中 | 见 5.3 | 合并到一处 |
| X4 | 流量分析 | 中 | 中继可见大小/时序 | 填充（padding）到固定包长；代价是带宽 |
| X5 | 中继不验 token、不限速 | 中 | 见 12.3 | 令牌桶 + 准入校验 |
| X6 | `trusted` 未强制 | 中 | 见 9.4 | `create_session` 校验 |
| X7 | PIN 未实现 | 中 | `_pin` 形参 | 被控端本地校验 |
| X8 | 无 TLS 强制 | 中 | 客户端可配 `http://` | 生产构建下拒绝非 https（除 loopback） |
| X9 | JWT 无法单条吊销 | 低 | 只有 refresh 家族撤销 | 短 TTL + 黑名单（Redis）或改用不透明令牌 |
| X10 | 文件锁屏（`lock_local_input`）未实现 | 低 | 配置项存在 | 注入侧拦截本地事件（平台相关） |
| X11 | 无速率限制中间件 | 低 | 只有错误码 | 按 IP/账号限流 |
| X12 | 审计无完整性保护 | 低 | 明文表 | 追加写入 + 定期哈希链/外发 |
| X13 | 配对码不构成带外验证 | 中 | 见 4.3 | 增加"新设备提交码"的端点与流程 |
| X14 | 屏幕内容敏感（密码、验证码）无遮挡 | 中 | 无"隐私屏" | 被控端黑屏/暂停推流开关 |
| X15 | 没有撤销接口，只有硬删除设备 | 中 | `devices.revoked` 无写入路径 | 增加 revoke：置位 + 踢 WS + 保留审计行 |

### 15.1 安全相关的验收清单（给测试）

1. 篡改任一数据报的一个字节 → 对端丢弃且不崩溃（AEAD 覆盖）。
2. 重放任一数据报 → `replay_rejected` 计数 +1，画面不受影响。
3. 用会话 A 的票据连会话 B → 握手在第 2 条消息失败。
4. 用错误的对端静态公钥握手 → `PeerKeyMismatch`。
5. `..` / 绝对路径 / Windows 设备名的文件 offer → `ER-6004`，且沙箱外无文件生成。
6. 未授权时远端剪贴板写入 → `ER-7002`，本地剪贴板不变。
7. 撤销设备后，设备令牌立即失效（`ER-2003`）；已建立会话的数据面行为需明确记录（当前：继续）。
8. 日志中搜索 `device_token`/`pin`/`clipboard` 的明文 → 无命中。
