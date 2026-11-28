# EasyTier 网络层深度分析（面向 EasyRemote 复用评估）

> 分析对象：[`EasyTier/EasyTier`](https://github.com/EasyTier/EasyTier)（Rust，LGPL-3.0）
> 源码快照：`main` @ `177107e`（2026-11-28），workspace 版本 `2.7.1`
> 分析方式：`git clone --depth 1` 到 `/tmp/research/easytier`（48 MB）后阅读真实源码，辅以仓库内 `docs/`、`README_CN.md` 与 GitHub REST API
> 证据约定：结论后附 `相对路径:行号`；无法从源码或官方文档直接验证的内容统一标注 **待确认**，并在第 8 节汇总
> 目标读者：EasyRemote 架构/网络/客户端团队

---

## 0. 一页结论（先给判断）

| 结论 | 判断 | 关键证据 |
| --- | --- | --- |
| 网络层形态 | 三层（L3）虚拟网络，TUN + 用户态转发，**没有二层/TAP 桥接** | `easytier/src/instance/virtual_nic.rs:530,611`（`config.layer(Layer::L3)`）；Ethernet 帧只出现在 FakeTCP 的原始包注入（`easytier/src/socket/fake_tcp/packet.rs:108-113`），不是二层桥接 |
| 路由 | 自研 **OSPF-like** 链路状态路由：每节点广播 `RoutePeerInfo` + 邻接表，本地跑 Dijkstra，默认最少跳、可选延迟最小 | `easytier-core/src/peers/route/peer_ospf_route.rs:379-510`、`graph_algo.rs:63-123` |
| NAT 穿透 | 工业级实现：STUN(RFC5389) 多服务器 NAT 分类 + UDP cone/easy-sym/hard-sym 打洞 + UPnP/NAT-PMP + TCP 打洞 | `connectivity/stun/client.rs:454-518`、`connectivity/hole_punch/udp/client.rs:38-49` |
| P2P 失败降级 | 走路由中继：中间 peer 转发；Secure Mode 下中继端到端 Noise 加密，中继节点不可解密 | `peers/relay_peer_map.rs:692-720`、`README_CN.md:95` |
| 传输 | 自研 UDP 会话（Syn/Sack/Data/Fin，**数据面无重传/拥塞控制**）+ TCP/WS/WSS/QUIC(BBR)/WireGuard/FakeTCP 隧道 | `packet/mod.rs:40-51`、`socket/udp/mod.rs:10-12`、`easytier/src/tunnel/quic.rs:366-376` |
| 加密 | 握手 `Noise_XX_25519_ChaChaPoly_SHA256`；数据包 AEAD（默认 AES-GCM）；另有 Secure Mode 的凭据体系 | `peers/conn/peer_conn.rs:814-819`、`tunnel/encrypt/mod.rs:60-84` |
| 集成面 | CLI/daemon、C ABI（`easytier-ffi`）、data-plane ABI v3、WASM(WASI/Go/JS)、Android JNI/iOS C ABI、`no_tun` 模式 | `easytier-contrib/easytier-ffi/src/lib.rs:67-356`、`DATA_PLANE_ABI.md:27` |
| 对 EasyRemote 的建议 | **P0：独立进程（sidecar）+ `no_tun` + port-forward/SOCKS5；P1：桌面端 FFI 内嵌；不建议前期 Fork** | 见第 7 节 |

一句话：EasyTier 是一个**成熟度较高、迭代很快**的 L3 overlay 网络，NAT 穿透与路由是它最强的地方；它不是为"低延迟媒体串流"设计的传输，UDP 数据面没有拥塞控制，串流的 QoS 必须由 EasyRemote 自己承担。

---

## 1. 仓库结构与 crate 职责

### 1.1 workspace 成员

`Cargo.toml:3-14` 定义 11 个成员，`Cargo.toml:16` 指定默认构建 `easytier` + `easytier-web`，`Cargo.toml:20-21` 要求 `edition = "2024"`、`rust-version = "1.95"`：

```toml
# Cargo.toml:3-16
members = [
    "easytier-core",
    "easytier-proto",
    "easytier",
    "easytier-web",
    "easytier-gui/src-tauri",
    "easytier-contrib/easytier-mini",
    "easytier-contrib/easytier-ffi",
    "easytier-contrib/easytier-uptime",
    "easytier-contrib/easytier-android-jni",
    "easytier-contrib/easytier-ios",
    "easytier-contrib/easytier-ohrs", # it needs ohrs sdk
]
default-members = ["easytier", "easytier-web"]
```

顶层还有三个"非 Cargo 成员"目录，它们是独立生态：

- `easytier-go/`：Go 侧 host，用 wazero 跑 `wasm32-wasip1` 的 core（`easytier-go/README.md:1-5`）。
- `easytier-js/`：浏览器 / Cloudflare Workers 的 WASM host（`easytier-js/README.md:1-8`）。
- `tauri-plugin-vpnservice/`：Tauri 的移动端 VPN 服务插件（供 GUI 的 Android/iOS 打包使用）。

### 1.2 关键 crate 分工

官方在仓库内维护了一份架构权威文档 `docs/core-architecture.md`，其第 10-19 行把 crate 角色写成三句话：

```text
# docs/core-architecture.md:12-19
- easytier-core owns portable EasyTier configuration, protocol state,
  routing, peer state, connectivity orchestration, packet processing, and
  instance lifecycle.
- easytier is the native composition root. It owns operating-system
  resources, native protocol engines, process integration, CLI and native
  presentation.
- easytier-proto owns generated protobuf and RPC types, descriptor data, and
  the feature slices needed by core and presentation users.
```

依赖方向被强制为单向（`docs/core-architecture.md:56-58`）：

```text
easytier-proto <- easytier-core <- easytier
```

| crate | 职责 | 关键证据 |
| --- | --- | --- |
| `easytier-proto` | protobuf 生成、RPC 描述与运行时、配置/管理消息；按 feature 切片（`core`/`api`/`json-rpc`/`full`） | `docs/core-architecture.md:65-93`；`easytier-proto/proto/*.proto` |
| `easytier-core` | 可移植核心：`config/packet/socket/host/tunnel/connectivity/peers/rpc/gateway/instance/management` 十层；**不直接做 OS socket/TUN/路由/DNS** | `easytier-core/src/lib.rs:4-19`；`docs/core-architecture.md:95-104,126-139` |
| `easytier` | 原生组合根：真实 TCP/UDP/DNS/TUN/raw socket/namespace、UPnP/NAT-PMP、WS/WSS/QUIC/WireGuard/KCP 引擎、Magic DNS、CLI/管理展示 | `docs/core-architecture.md:106-118` |
| `easytier-web` | 配置服务器 + Web 控制台后端 + 中央网络管理（设备注册、网关运行时） | `easytier-web/Cargo.toml:6`；`easytier-web/src/main.rs:30-42` |
| `easytier-gui/src-tauri` | Tauri2 桌面/移动 GUI 后端 | `easytier-gui/README.md:1-3` |
| `easytier-contrib/easytier-ffi` | **C ABI**（实例管理 + JSON-RPC + data-plane ABI v3） | `easytier-contrib/easytier-ffi/src/lib.rs:1-36` |
| `easytier-contrib/easytier-android-jni` | Android JNI 封装（复用 FFI） | `.../android-jni/README.md:3-11` |
| `easytier-contrib/easytier-ios` | iOS C ABI，**明确不依赖 TUN/NEPacketTunnel**，靠回环端口转发 | `.../easytier-ios/easytier-ios.h:1-16` |
| `easytier-contrib/easytier-mini` | 小型二进制 POC（静态链接目标 < 5 MB），共享 TOML/协议/TUN/smoltcp/STUN 打洞 | `.../easytier-mini/README.md:3-8,30-33` |
| `easytier-contrib/easytier-uptime` | 独立的节点在线探测服务（含前端） | 目录结构 `easytier-contrib/easytier-uptime/{src,frontend}` |
| `easytier-contrib/easytier-ohrs` | OpenHarmony/HarmonyOS 集成 | 目录 + `docs/ohos-downstream-builds.md` |

### 1.3 二进制与默认端口

`easytier` crate 产出两个 bin（`easytier/Cargo.toml:18-27`）：

| 二进制 | 入口 | 说明 |
| --- | --- | --- |
| `easytier-core` | `easytier/src/easytier-core.rs` → `easytier::core::main()` | 节点守护进程；`--daemon` 后台运行（`easytier/src/core.rs:157`） |
| `easytier-cli` | `easytier/src/easytier-cli.rs` | 管理客户端，默认连 `127.0.0.1:15888` 的 RPC portal（`easytier/src/easytier-cli.rs:96`） |

单端口 `11010` 会按协议自动展开（`easytier-core/src/connectivity/protocol/mod.rs:42-63`）：

| scheme | 端口偏移 | 默认端口 | 传输 |
| --- | --- | --- | --- |
| `tcp` / `udp` | +0 | 11010 | TCP / EasyTier UDP 多路复用 |
| `wg` / `ws` | +1 | 11011 | UDP(WireGuard) / WebSocket |
| `quic` / `wss` | +2 | 11012 | QUIC / WebSocket over TLS |
| `faketcp` | +3 | 11013 | 原始套接字伪 TCP |

> **注意（文档与代码不一致）**：`README_CN.md:153-158` 写的是"TCP 11010 / UDP 11010 / WS 11011 / WSS 11012 / **WireGuard 11013**"，但代码里 `wg` 的偏移是 +1（即 11011），11013 实际是 `faketcp`（`easytier-core/src/connectivity/protocol/mod.rs:44-52`）。默认监听由 `IpScheme::VARIANTS` 全量展开（`easytier/src/core.rs:540-549`），因此以代码为准；**待确认**：README 是否只是过时描述（建议实测 `easytier-core -l 11010` 后 `ss -lntup` 核对）。

---

## 2. 网络模型

### 2.1 虚拟 IP 与地址分配

虚拟 IP 来自 TOML 顶层 `ipv4`/`ipv6`（`easytier-core/src/config/toml.rs:421-422`），也可以走 DHCP（`dhcp`/`dhcpv6`，`toml.rs:426-427`）。

一个容易被忽略的细节：**只写地址不写掩码时会被补成 /24**。

```rust
// easytier-core/src/config/toml.rs:701-713
fn get_ipv4(&self) -> Option<cidr::Ipv4Inet> {
    let locked_config = self.config.lock().unwrap();
    locked_config.ipv4.as_ref().and_then(|s| s.parse().ok())
        .map(|c: cidr::Ipv4Inet| {
            if c.network_length() == 32 {
                cidr::Ipv4Inet::new(c.address(), 24).unwrap()
            } else { c }
        })
}
```

peer 身份（`peer_id`）在 2.7 里是**运行时随机生成**的，不是配置项——这点对"节点可观测性/会话连续性"很关键：

```rust
// easytier-core/src/peers/peer_manager.rs:888-891
// Peer IDs identify one live process incarnation. They are never
// configuration: every new PeerManager gets a fresh runtime identity.
let my_peer_id = random_peer_id();
runtime.core.node.peer_id = Some(my_peer_id);
```

也就是说，TOML/CLI 里即便存在 `peer_id` 字段，进程重启后路由表看到的仍是新 peer_id（**待确认**：是否有上层逻辑依赖稳定 peer_id 做展示/鉴权；至少在路由与 peer map 中它是易变的）。

### 2.2 三层转发：TUN → PeerManagerHeader → 路由 → 隧道

数据面是纯 L3：虚拟网卡显式设为 L3，没有 Ethernet/TAP 分支。

```rust
// easytier/src/instance/virtual_nic.rs:530
config.layer(Layer::L3);
```

跨节点数据包统一带 16 字节的 `PeerManagerHeader`（`easytier-core/src/packet/mod.rs:146-157`）：

```rust
// easytier-core/src/packet/mod.rs:146-157
#[repr(C, packed)]
pub struct PeerManagerHeader {
    pub from_peer_id: U32<DefaultEndian>,
    pub to_peer_id: U32<DefaultEndian>,
    pub packet_type: u8,
    pub flags: u8,
    pub forward_counter: u8,
    reserved: u8,
    pub len: U32<DefaultEndian>,
}
```

- `flags` 位图包含 `ENCRYPTED / LATENCY_FIRST / EXIT_NODE / NO_PROXY / COMPRESSED` 等（`packet/mod.rs:130-144`）。
- `forward_counter` 即 TTL：**超过 7 跳直接丢弃**；超过 2 跳时不再使用"延迟优先"选路（`peers/peer_manager.rs:3120-3142`）。
- 包类型枚举包含 Data/Ping/Pong/RPC/KCP/QUIC/Noise 握手/中继握手等（`packet/mod.rs:92-117`）。

### 2.3 二层/三层能力边界（明确回答"有没有 L2"）

- **没有** L2 桥接：虚拟网卡显式设为 L3（`easytier/src/instance/virtual_nic.rs:530,611`），全仓未发现 TAP/bridge 或以太网交换逻辑。唯一的 Ethernet 帧处理在 FakeTCP：它自造以太网头以便用原始套接字/BPF/WinDivert 注入 IP 包（`easytier/src/socket/fake_tcp/packet.rs:108-113`、`netfilter/macos_bpf.rs:113`），属于"伪装链路层"，不是把虚拟网做成广播域。
- 广播/组播能力由应用层代理补足：`gateway/udp_broadcast.rs`（UDP 广播中继）、`gateway/magic_dns`（DNS）、`gateway/vpn_portal`（给 WireGuard 客户端提供三层接入）。
- 结论：**若 EasyRemote 需要"同一广播域"（例如依赖 mDNS/LLMNR/NetBIOS 的局域网发现）**，EasyTier 只能通过 UDP 广播中继 / Magic DNS / 应用层发现来模拟，而不是真正的 L2 桥。

### 2.4 子网代理（site-to-site 的关键）

TOML 的 `[[proxy_network]]`（`toml.rs:292-297`）：

```toml
[[proxy_network]]
cidr = "10.1.1.0/24"          # 本节点可访问的真实子网
mapped_cidr = "10.2.2.0/24"   # 可选：映射到另一个网段，避免冲突
allow = ["group-a"]           # 可选：仅允许某些 ACL 组访问
```

字段语义在 `ProxyNetworkConfig`（`toml.rs:293-297`），映射网段长度必须一致（`toml.rs:791-799`）。代理网段通过路由广播到全网，接收端用前缀树做 CIDR → peer 查找（`peers/route/peer_ospf_route.rs:225-226`）。

### 2.5 路由：OSPF-like，自研但有明确的工程取舍

**结论先说**：EasyTier 的路由是"**链路状态 + Dijkstra**"的 OSPF 思想实现，但**不是 OSPF 协议**（没有 Hello/LSA/DR/BDR，也没有 RFC 2328 的报文格式），而是自研的 `OspfRouteRpc.SyncRouteInfo` 全量/增量同步。

核心数据结构（`peer_ospf_route.rs:204-228`）：

```rust
// easytier-core/src/peers/route/peer_ospf_route.rs:204-215
type PeerGraph = Graph<PeerId, u64, Directed>;
type PeerIdToNodeIdxMap = HashMap<PeerId, NodeIndex>;

pub struct OspfNextHopInfo {
    pub next_hop_peer_id: PeerId,
    pub path_latency: i32,
    pub path_len: usize, // path includes src and dst.
    pub version: Version,
}
```

构建与计算流程（`peer_ospf_route.rs:300-510`）：

1. 用 `RoutePeerInfo.version == 0` 过滤无效节点，把自己标为源点（`300-324`）。
2. 对每个节点的邻接表加有向边，边权 = `cost_calc.calculate_cost(src,dst)`；若该节点声明 `avoid_relay_data`，边权加 `AVOID_RELAY_COST = i32::MAX`（`333-347`，常量在 `85-87`）。
3. 默认策略 `LeastHop`：先跑一次 Dijkstra 得到跳数，再在"最短跳子图"上跑第二次 Dijkstra 选最小代价（`379-428`）。
4. 策略 `LeastCost`：直接按代价跑 `dijkstra_with_first_hop`（`430-465`）。
5. 结果写入 `next_hop_map`，并用 `AtomicVersion` 做过期判定：版本低于当前的一律视为不可达（`244-259`、`467-510`）。

代价来源：默认所有边代价为 1（`peers/route/mod.rs:66-82`）；开启 peer-center 后改用**直连延迟（ms）**，缺失时回退 500 ms：

```rust
// easytier-core/src/peers/peer_center/instance.rs:379-394
fn directed_cost(&self, src: PeerId, dst: PeerId) -> Option<i32> {
    self.global_peer_map_clone.map.get(&src)
        .and_then(|p| p.direct_peers.get(&dst))
        .map(|info| info.latency_ms)
}
fn calculate_cost(&self, src: PeerId, dst: PeerId) -> i32 {
    if let Some(cost) = self.directed_cost(src, dst) { return cost; }
    self.directed_cost(dst, src).unwrap_or(500)
}
```

peer-center 的定位（`peers/peer_center/mod.rs:1-8`）：在网内选一个"peer id 最小"的节点做拓扑聚合中心，减少 O(N²) 的互报开销；它**不是**控制面服务器，节点进出会漂移。

同步节奏与容错：

- 路由通过 `OspfRouteRpc.SyncRouteInfo` 交换（`easytier-proto/proto/peer_rpc.proto:111-140`）。
- 每条会话至少约 10 s 触发一次周期同步（`peer_ospf_route.rs:1982` 注释）。
- 未知 protobuf 字段在转发时会保留，保证混合版本互通（`docs/core-architecture.md:81-88`）。
- 拓扑收敛后 `clean_expired_route_info` 清理不可达 peer 的 next hop / IP 映射（`peer_ospf_route.rs:353-377`）。

**与 OSPF 的差异（对复用很重要）**：没有区域（area）、没有 DR/BDR、没有 LSA 老化泛洪；`RoutePeerInfo` 是全量信息（含 hostname、NAT 类型、proxy_cidrs、公钥等），靠版本号做新鲜度判定。这意味着**路由收敛依赖"每条直连邻接的周期性全量同步"**，网络规模大时控制面带宽与 CPU 需要实测（大规模表现 **待确认**，仓库未给出 >100 节点基准）。

### 2.6 节点发现：没有 rendezvous 服务

源码中检索 `rendezvous|dht|DHT` 在 `*.rs` 中 **0 命中**。EasyTier 的"发现"实际由四条路径组成：

1. **静态 peer 列表**：TOML `[[peer]] uri = "tcp://host:11010"`（`toml.rs:286-290,433`）。
2. **HTTP(S) endpoint discovery**：`http(s)://` 形式的 peer URL 会先做一次 HTTP 请求解析出真实 endpoint（`connectivity/manual/discovery/implementation.rs:76-90`）；STUN 服务器还支持 `txt:` 前缀做 DNS TXT 展开（`connectivity/stun/client.rs:92-110`）。
3. **路由传播**：只要连上任意一个节点，就能通过 `SyncRouteInfo` 获知全网 peer 与虚拟 IP，从而主动直连（`peer_ospf_route.rs:515-560` 建立 ipv4→peer 映射）。
4. **公共共享节点**：README 里的"共享节点"只是"有公网 IP 的普通节点"，不是注册中心；P2P 失败时流量从它中转（`README_CN.md:93-97`），节点通过 `is_public_server` 特性位标识（`easytier-proto/proto/common.proto:255`）。

`easytier-web` 提供的是**可选**的配置下发/中央管理面（`easytier-web/src/main.rs:30-42`、`CONTEXT.md:139-152`），不参与数据面发现。

---
### 2.7 配置格式：TOML 全字段

配置文件模型集中在 `easytier-core/src/config/toml.rs`，顶层结构是私有 `Config`（`toml.rs:413-461`），对外只暴露 `TomlConfig` 句柄（`toml.rs:502-505`）。字段全部可选，缺省由 `Flags::defaults()` 与各子结构补齐。

#### 2.7.1 顶层字段

| TOML 字段 | 类型 | 含义 | 证据 |
| --- | --- | --- | --- |
| `netns` | string | Linux network namespace 名 | `toml.rs:416` |
| `hostname` | string | 节点显示名（≤32 字符，过滤控制字符） | `toml.rs:417`、`658-679` |
| `dns` | table | Magic DNS 静态区/记录 | `toml.rs:418`、`config/dns.rs`、`core_config.proto:61-108` |
| `instance_name` | string | 实例名（多实例管理） | `toml.rs:419` |
| `instance_id` | UUID | 实例 ID | `toml.rs:420` |
| `ipv4` | CIDR/地址 | 虚拟 IPv4，裸地址补 /24 | `toml.rs:421`、`701-713` |
| `ipv6` | CIDR | 虚拟 IPv6 | `toml.rs:422` |
| `ipv6_public_addr_provider` | bool | 是否作为公网 IPv6 提供者 | `toml.rs:423` |
| `ipv6_public_addr_auto` | bool | 自动申请公网 IPv6 前缀 | `toml.rs:424` |
| `ipv6_public_addr_prefix` | CIDR | 公网 IPv6 前缀 | `toml.rs:425` |
| `dhcp` | bool/table | IPv4 DHCP 地址池 | `toml.rs:426` |
| `dhcpv6` | bool/table | IPv6 DHCP 地址池 | `toml.rs:427` |
| `[network_identity]` | table | 网络名 + 网络密钥 | `toml.rs:428` |
| `listeners` | URL 数组 | 监听端点，如 `tcp://0.0.0.0:11010` | `toml.rs:429` |
| `mapped_listeners` | URL 数组 | 公网映射后的外部可达地址 | `toml.rs:430` |
| `exit_nodes` | IP 数组 | 出口节点（全局代理出口） | `toml.rs:431` |
| `[[peer]]` | table 数组 | 初始对端 | `toml.rs:433` |
| `[[proxy_network]]` | table 数组 | 子网代理 | `toml.rs:434` |
| `[vpn_portal_config]` | table | WireGuard 门户（服务端） | `toml.rs:436` |
| `routes` | CIDR 数组 | 手动路由（空数组 = 不装任何远端子网路由） | `toml.rs:438`、`docs/core-architecture.md:510-518` |
| `socks5_proxy` | URL | 内置 SOCKS5 监听 | `toml.rs:440` |
| `[[port_forward]]` | table 数组 | TCP/UDP 端口转发 | `toml.rs:442`、`config/gateway.rs:11-19` |
| `[secure_mode]` | table | 凭据模式（X25519 身份） | `toml.rs:444`、`common.proto:281-289` |
| `[flags]` | table | 行为开关（见 2.7.4） | `toml.rs:446-447` |
| `acl` | table | ACL v1（组、规则、组密钥） | `toml.rs:449` |
| `tcp_whitelist`/`udp_whitelist` | string 数组 | 端口白名单 | `toml.rs:451-452` |
| `stun_servers`/`tcp_stun_servers`/`stun_servers_v6` | string 数组 | STUN 服务器（支持 `txt:` 前缀） | `toml.rs:453-455` |
| `credential_file` | path | 凭据文件 | `toml.rs:457` |
| `[[managed_credentials]]` | table 数组 | 受管凭据（id/secret/组/是否允许中继/过期） | `toml.rs:375-396,458-459` |

#### 2.7.2 `[network_identity]`

```toml
[network_identity]
network_name = "office"
network_secret = "******"      # 为空且 secure_mode.enabled 时进入"凭据模式"
```

结构见 `toml.rs:182-188`；`network_secret_digest` 是运行时字段（`#[serde(skip)]`）。凭据模式判定逻辑在 `toml.rs:617-635`：**secure_mode 开启且没写 network_secret** 时用 `NetworkIdentity::new_credential()`，身份由 X25519 密钥对承担。

#### 2.7.3 `[[peer]]` / `[[proxy_network]]` / `[vpn_portal_config]`

```toml
[[peer]]
uri = "tcp://1.2.3.4:11010"    # 支持 tcp/udp/ws/wss/quic/wg/faketcp/http(s) 发现
peer_public_key = "base64..."  # 可选：固定对端 Noise 静态公钥

[[proxy_network]]
cidr = "192.168.1.0/24"
mapped_cidr = "10.10.1.0/24"
allow = ["dev"]

[vpn_portal_config]
enabled = true
wireguard_listen = "0.0.0.0:11013"
wireguard_private_key = "..."   # 缺省自动生成
clients = [{ name = "phone", virtual_ip = "10.14.14.2/24", groups = ["dev"] }]
```

字段来源：`PeerConfig`（`toml.rs:286-290`）、`ProxyNetworkConfig`（`toml.rs:292-297`）、`VpnPortalConfig/VpnPortalClientConfig`（`toml.rs:331-365`）。

#### 2.7.4 `[flags]` 全量（46 项）

`[flags]` 的真身在 protobuf：`easytier-proto/proto/common.proto:8-95`，默认值写在 `(easytier.flag) = { default: ... }` 注解里，由代码生成器变成 CLI/REST 的默认值。下表按 proto 顺序完整列出 46 项（字段号最大到 47，其中 14 号已废弃），"默认"即该注解：

| flag | 默认 | 含义 |
| --- | --- | --- |
| `default_protocol` | `tcp` | 未写 scheme 时的默认协议 |
| `dev_name` | 空 | 绑定网卡名 |
| `enable_encryption` | `true` | 数据包 AEAD 开关 |
| `enable_ipv6` | `true` | 虚拟 IPv6 开关 |
| `mtu` | `1380` | TUN/隧道 MTU |
| `latency_first` | `false` | 选路以延迟优先（否则最少跳） |
| `enable_exit_node` | `false` | 作为出口节点转发全部流量 |
| `no_tun` | `false` | 不创建 TUN，仅用户态代理 |
| `use_smoltcp` | `false` | 用 smoltcp 用户态栈 |
| `relay_network_whitelist` | `*` | 允许中继的网络名通配 |
| `disable_p2p` | `false` | 禁止 P2P（只走中继） |
| `relay_all_peer_rpc` | `false` | 中继所有 peer RPC |
| `disable_udp_hole_punching` | `false` | 关闭 UDP 打洞 |
| `multi_thread` | `true` | 每实例多线程运行时 |
| `data_compress_algo` | `None` | 压缩算法（zstd/lzo） |
| `bind_device` | `true` | socket 绑定物理网卡 |
| `enable_kcp_proxy` | `false` | TCP 流量转 KCP |
| `disable_kcp_input` | `false` | 不接受 KCP 输入 |
| `disable_relay_kcp` | `false` | 不中继 KCP |
| `proxy_forward_by_system` | `false` | 用系统协议栈转发代理流量 |
| `accept_dns` | `false` | 启用 Magic DNS |
| `private_mode` | `false` | 私有模式（不响应非成员） |
| `enable_quic_proxy` | `false` | TCP 流量转 QUIC |
| `disable_quic_input` | `false` | 不接受 QUIC 输入 |
| `disable_relay_quic` | `false` | 不中继 QUIC |
| `quic_listen_port` | 已废弃 | — |
| `foreign_relay_bps_limit` | 无限制 | 跨网络中继带宽上限 |
| `multi_thread_count` | `2` | 工作线程数 |
| `enable_relay_foreign_network_kcp` | `false` | 跨网络中继 KCP |
| `enable_relay_foreign_network_quic` | `false` | 跨网络中继 QUIC |
| `encryption_algorithm` | `aes-gcm` | `xor/aes-gcm/aes-256-gcm/chacha20` |
| `disable_sym_hole_punching` | `false` | 关闭对称型 NAT 打洞 |
| `tld_dns_zone` | 已废弃 | — |
| `p2p_only` | `false` | 只允许 P2P，不走中继 |
| `disable_tcp_hole_punching` | `false` | 关闭 TCP 打洞 |
| `lazy_p2p` | `false` | 延迟 P2P（有需求才连） |
| `need_p2p` | `false` | 强制要求 P2P |
| `instance_recv_bps_limit` | 无限制 | 单实例接收限速 |
| `disable_upnp` | `false` | 关闭 UPnP/NAT-PMP |
| `disable_relay_data` | `false` | 不中继数据（只中继 RPC） |
| `enable_udp_broadcast_relay` | `false` | UDP 广播中继 |
| `socket_mark` | 未设置 | Linux SO_MARK |
| `prefer_peer_relay` | `false` | 优先使用已中继到目标的直连凭据 peer |
| `enable_udp_fec` | `false` | UDP FEC |
| `enable_udp_fec_kcp` | `false` | KCP 流量纳入 FEC |
| `enable_udp_fec_quic` | `false` | QUIC 流量纳入 FEC |

> 注意：`[flags]` 只是 TOML 名；同一份语义在 CLI 里是 `--mtu`、`--latency-first`、`--no-tun` 等，在 REST/管理面里是 `FlagsPatch`。三者的字段映射由 proto 注解生成，改名时容易踩坑（例如 API 侧 `disable_encryption` 是 `enable_encryption` 的取反，见 `common.proto:11`）。

---

## 3. NAT 穿透、中继与加密

### 3.1 STUN 与 NAT 分类

STUN 客户端基于 `stun_codec 0.4`，走 RFC 5389 Binding（`connectivity/stun/client.rs:14,33`）。它支持：

- **多服务器**：至少两个 STUN 响应才给出确定 NAT 类型（`client.rs:454-457`）。
- **DNS TXT 展开**：`txt:example.com` 会先查 TXT 再拼接服务器列表（`client.rs:92-110`）。
- **TCP STUN**：TCP 通道也做一遍分类，写入 `StunInfo.tcp_nat_type`（`client.rs:502-518`、`common.proto:245-252`）。

UDP NAT 分类算法（`client.rs:445-500`）可以直接读成一张判定树：

```text
if 响应服务器 < 2: Unknown
elif 映射地址唯一（cone）:
    if 换 IP 后仍收到响应: OpenInternet / NoPat / FullCone
    elif 换端口后仍收到响应: Restricted
    else: PortRestricted
else:
    if 公网 IP 不唯一 or 可用响应 <=1 or 映射端口极差 > 15: Symmetric
    elif 额外 bind 测试显示端口递增且差值 <100: SymmetricEasyInc
    elif 递减且差值 <100: SymmetricEasyDec
    else: Symmetric
```

这套分类对应 `NatType` 枚举（`common.proto:181-193`），其中 `SymmetricEasyInc/SymmetricEasyDec` 是 EasyTier 自加的"可预测递增/递减型对称 NAT"，用于提高对称 NAT 下的打洞成功率。

### 3.2 UDP 打洞：四种场景 + 信令 + 端口扫描

打洞入口是 peer RPC 信令 + 本地 socket 阵列。客户端侧常量（`connectivity/hole_punch/udp/client.rs:38-49`）：

```rust
const UDP_ARRAY_SIZE_FOR_HARD_SYM: usize = 84;
const UDP_ARRAY_SIZE_FOR_BOTH_EASY_SYM: usize = 25;
const DST_PORT_OFFSET: u16 = 20;
const REMOTE_WAIT_TIME_MS: u64 = 5000;
```

- **Cone ↔ Cone**：先 `select_punch_listener` 让对端准备一个 listener 并返回其公网映射地址（`client.rs:52-108`），双方同时对映射地址发 punch 包；支持"端口映射（UPnP）优先"（`prefer_port_mapping: true`，`client.rs:67-72`）。
- **Easy Sym**：按对端端口可预测性做 ±20 偏移（`client.rs:43-49`）。
- **Hard Sym**：开 84 个本地 socket 做端口扇出（`server.rs:82-83` 的 `shuffled_port_vec` 为 1..=65535 全端口随机序，用于猜测/扫描）。
- **Both Easy Sym**：25 个 socket 的对偶组合。
- 服务端随机化上限 `MAX_K1_FOR_RANDOM_HARD_SYM = 180`（`server.rs:37`），避免暴力扫描过度消耗。

打洞包本身很小，只携带事务 ID 与填充体（`packet/hole_punch.rs:23-40`）；UDP 层还有专门的控制包类型 `HolePunch/V4HolePunch/V6HolePunch`，其中 V4/V6 控制包只接受来自 loopback 的请求，用来让本机向指定地址打洞（`packet/mod.rs:40-67`、`socket/udp/layer.rs:1073-1134`）。这是一条**很重要的安全边界**：本机 127.0.0.1 上能发包的进程可以指挥 EasyTier 向任意地址打洞。

### 3.3 端口映射与 TCP 打洞

- **端口映射**：`connectivity/hole_punch/port_mapping.rs` 定义租约 `UdpPortMappingLease`；原生侧 UPnP/NAT-PMP 实现在 `easytier/src/igd_next/*`。映射优先级由 `prefer_port_mapping` 控制，Cone 打洞会尽量复用一个已映射端口。
- **TCP 打洞**：独立 feature `tcp-hole-punch`（`easytier/Cargo.toml` 的 default 列表），实现于 `connectivity/hole_punch/tcp.rs`（1123 行），信令为 `TcpHolePunchRpc`（`tcp.rs:30-40`），失败后按 `BackOff` 策略重试（`hole_punch/policy.rs:4-34`）。

### 3.4 策略矩阵：什么时候打洞、什么时候中继

打洞尝试由 `should_try_p2p_with_peer` / `should_background_p2p_with_peer` 决定（`hole_punch/policy.rs:36-64`），输入是四元组：对端 `PeerFeatureFlag`、本地 `allow_public_server`、`local_disable_p2p`、`local_need_p2p`：

```rust
// connectivity/hole_punch/policy.rs:42-48
feature_flag.map(|flag| {
    (allow_public_server || !flag.is_public_server)
        && (!local_disable_p2p || flag.need_p2p)
        && (!flag.disable_p2p || local_need_p2p)
}).unwrap_or(!local_disable_p2p)
```

配合 `lazy_p2p`（只有对端 `need_p2p` 才后台尝试），可以得到一张实用表格：

| 场景 | 行为 |
| --- | --- |
| 默认 | 启动即尝试直连/打洞；失败后数据走路由中继 |
| `--p2p-only` | 只允许 P2P；P2P 失败即不可达（`common.proto:71`） |
| `--disable-p2p` | 只走中继；若对端 `need_p2p` 仍会尝试 |
| `--lazy-p2p` | 后台不打洞，只有对端显式 `need_p2p` 才尝试 |
| 对端 `is_public_server` | 默认不与其打洞（它就是中继节点），除非本端允许 |
| 对端 `avoid_relay_data` | 不经过它中继数据（边权设为 `i32::MAX`，`peer_ospf_route.rs:341-344`） |

### 3.5 中继机制

中继有两条独立路径：

1. **路由中继（数据面）**：`PeerManager` 收到目的 peer 非直连的包时，查路由下一跳并转发（`peers/peer_manager.rs:2585-2621,3540-3600`）。中继节点只做转发，`forward_counter` 递增，超 7 跳丢弃（`3120`）。
2. **Relay 会话（安全模式）**：`peers/relay_peer_map.rs` 为"经中继到达的对端"建立一条**端到端**加密会话；中继节点仍然转发，但看不到明文。

Relay 会话的关键参数（`relay_peer_map.rs:29-34`）：

```rust
const RELAY_NOISE_VERSION: u32 = 1;
const RELAY_NOISE_PROLOGUE: &[u8] = b"easytier-relay-noise";
const HANDSHAKE_TIMEOUT_SECS: u64 = 5;
const HANDSHAKE_RETRY_BASE_MS: u64 = 200;
const HANDSHAKE_MAX_ATTEMPTS: u32 = 3;
const MAX_PENDING_PACKETS_PER_PEER: usize = 32;
```

握手用 **Noise IK**（有对端静态公钥，因此 1-RTT 且能隐藏发起者身份），并在握手消息里同步每对 peer 的会话根密钥：

```rust
// peers/relay_peer_map.rs:602-614
let (local_private_key, _local_public_key) = self.get_local_keypair()?;
let params: NoiseParams = "Noise_IK_25519_ChaChaPoly_SHA256".parse()?;
let builder = snow::Builder::new(params);
let mut hs = builder
    .prologue(RELAY_NOISE_PROLOGUE)?
    .local_private_key(&local_private_key)?
    .build_responder()?;
```

响应方会用路由里广播的 `noise_static_pubkey`（`peer_rpc.proto:46`）校验发起者静态公钥（`relay_peer_map.rs:632-641`），不匹配直接拒绝——这挡住了"中继节点冒充对端"。握手期间的数据包会缓存（上限 32/peer），完成后 flush（`relay_peer_map.rs:685-687`）。

**仅在 Secure Mode 下**才做这层 E2E：`decrypt_if_needed` 开头就是 `if !self.is_secure_mode_enabled() { return Ok(false) }`（`relay_peer_map.rs:692-695`）。非 Secure Mode 下，中继节点作为"网络内的一个 peer"能看到转发内容——这是网络密钥信任模型的自然结果。

`relay_network_whitelist` 决定哪些网络名允许被中继（`peers/whitelist.rs:6-12`，默认 `*`），`disable_relay_data` 则完全关闭数据中继（`common.proto:79`）。

### 3.6 加密：握手、密钥、防重放

**握手**：对等连接使用 `Noise_XX_25519_ChaChaPoly_SHA256`，prologue 为 `easytier-peerconn-noise`（`peers/conn/peer_conn.rs:814-819` 客户端、`1045-1048` 服务端）。XX 模式双向认证，双方静态公钥在握手后可见。

**网络准入**：握手完成后交换 `HandshakeRequest`，其中 `network_secret_digest` 用于判断网络是否一致（`peer_conn.rs:1220-1231,1273`）。它决定"是否回显真实网络名"，避免把网络名泄露给不匹配的对端。

**数据包加密**：`PeerManagerHeader.flags.ENCRYPTED` + 尾部 `StandardAeadTail`（tag 16B + nonce 12B，`packet/mod.rs:352-367`）。

```rust
// tunnel/encrypt/mod.rs:60-69（节选）
pub fn derive_key_128(secret: &str) -> [u8; 16] {
    let mut key = [0u8; 16];
    let mut hasher = DefaultHasher::new();
    hasher.write(secret.as_bytes());
    key[0..8].copy_from_slice(&hasher.finish().to_be_bytes());
    hasher.write(&key[0..8]);
    key[8..16].copy_from_slice(&hasher.finish().to_be_bytes());
    hasher.write(&key);
    key
}
```

密钥来源是网络密钥：

```rust
// peers/peer_manager.rs:900-914
let secret = runtime.network_identity.network_secret.as_deref().unwrap_or_default();
let encryptor: Arc<dyn Encryptor> = if flags.enable_encryption {
    validate_algorithm(&flags.encryption_algorithm)?;
    create_encryptor(&flags.encryption_algorithm, derive_key_128(secret), derive_key_256(secret))
} else { Arc::new(NullCipher) };
```

> **必须点名的风险**：这里用的是 Rust 标准库 `DefaultHasher`（SipHash-1-3，固定种子 0/0），**不是密码学 KDF**。安全强度上限 = 网络密钥熵；弱口令/短密钥的网络可以被离线暴力（抓一个包即可验证猜测）。这不是"实现 bug"，而是设计取舍，但对 EasyRemote 这种面向企业/个人部署的产品，**必须要求用户使用高熵 network_secret，或改用 Secure Mode 的 X25519 凭据**。已在第 7 节风险表登记。

**防重放**：`tunnel/secure_datagram.rs` 为每个 peer 会话维护双向 `epoch + seq` 计数器，nonce = `epoch(4B) || seq(8B)`（`secure_datagram.rs:473-482`），接收侧用 256 位滑动窗口去重（`ReplayWindow256`，`67-72`），并拒绝"超前超过 3 个 epoch"的包（`255`）：

```rust
// tunnel/secure_datagram.rs:716-741（节选）
let epoch = u32::from_be_bytes(nonce_bytes[..4].try_into().unwrap());
let seq = u64::from_be_bytes(nonce_bytes[4..].try_into().unwrap());
if !self.precheck_replay(epoch, seq, dir, now_ms) {
    return Err(anyhow!("replay rejected"));
}
...
if !self.commit_replay(epoch, seq, dir, now_ms) {
    return Err(anyhow!("replay rejected"));
}
```

密钥轮换：每 100 万包或 10 分钟换 epoch（`253-254`），并用 HKDF-HMAC-SHA256 按 `"et-traffic" || epoch || dir` 派生流量密钥（`391-410`）；连续解密失败 10 次则判会话失效（`256`）。

**加密算法可选**：`xor`（仅混淆）、`aes-gcm`（默认）、`aes-256-gcm`、`chacha20-poly1305`（`config/encryption.rs:21-55`，默认值断言见 `81-83`）。

---
## 4. 传输层

### 4.1 隧道协议矩阵

`easytier` crate 的默认 feature 已经包含几乎全部协议（`easytier/Cargo.toml` 的 `[features] default`）：

```text
default = ["cli","wireguard","websocket","smoltcp","tun","socks5","kcp","quic",
           "faketcp","magic-dns","zstd","lzo","upnp","icmp-proxy","management",
           "endpoint-discovery","extended-services","linux-netlink","tcp-hole-punch"]
```

协议到传输的映射（`easytier-core/src/connectivity/protocol/mod.rs:23-36`）：

| scheme | 底层 | 实现位置 | 备注 |
| --- | --- | --- | --- |
| `tcp` | TCP + 4 字节长度前缀 | `packet/mod.rs:30-36`、`tunnel/tcp.rs` | 最稳，穿透性最好 |
| `udp` | 自研 UDP 会话（多路复用） | `socket/udp/*`、`tunnel/udp.rs` | 打洞主通道，无拥塞控制 |
| `ws` / `wss` | WebSocket / TLS WebSocket | `easytier/src/tunnel/websocket.rs` | 可过 HTTP 代理，默认端口 80/443 |
| `quic` | QUIC（quinn + rustls） | `easytier/src/tunnel/quic.rs` | BBR，见 4.3 |
| `wg` | WireGuard（boringtun） | `easytier/src/tunnel/wireguard.rs` | 同时用于 VPN Portal |
| `faketcp` | 原始套接字伪 TCP | `easytier/src/socket/fake_tcp/*` | 需要特权，抗干扰 |
| `unix` | Unix domain socket | `connectivity/protocol/raw.rs` | 仅 unix，本机场景 |

### 4.2 UDP 会话：有握手、有 SACK，但数据面不重传

UDP 隧道不是"裸 UDP 打洞"，而是有连接语义的会话层，报文类型只有 5 种（`packet/mod.rs:38-51`）：

```rust
pub enum UdpPacketType {
    Invalid = 0, Syn = 1, Sack = 2, Data = 3, Fin = 4,
    HolePunch = 5, V4HolePunch = 6, V6HolePunch = 7,
}
```

会话头是 `conn_id(u32) + msg_type(u8) + padding(u8) + len(u16)`（`packet/mod.rs:69-77`）。参数都在 `socket/udp/mod.rs:10-12`：

```rust
const UDP_SESSION_RESEND_INTERVAL: Duration = Duration::from_millis(200);
const UDP_SESSION_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const UDP_SESSION_QUEUE_CAPACITY: usize = 128;
```

- 建连：客户端发 `Syn`，200 ms 重发，3 s 超时（`socket/udp/layer.rs:325-352`）；连接建立后 `Data` 包**没有逐包 ACK、没有重传、没有拥塞窗口**——全目录检索不到 `cwnd/ssthresh/congestion` 实现（`socket/udp` 下 0 命中）。
- 单会话最大 datagram 8 KiB（`socket/udp/virtual_socket.rs:34`），超长直接拒绝（`session.rs:442-447`）。
- 可靠性由上层承担：TCP 代理、KCP、QUIC 各自有重传；纯 UDP 业务丢包就是丢包。

> **对串流的意义**：这条路径适合"实时媒体，允许丢包"的场景；如果 EasyRemote 的视频流是自定义 UDP 协议，必须在应用层自带 FEC/重传/拥塞控制，不能指望 EasyTier 的 UDP 层。

### 4.3 QUIC：BBR + 5 s keep-alive + 1200 初始 MTU

```rust
// easytier/src/tunnel/quic.rs:366-376
pub fn transport_config() -> Arc<TransportConfig> {
    let mut config = TransportConfig::default();
    config
        .keep_alive_interval(Some(Duration::from_secs(5)))
        .initial_mtu(1200)
        ...
        .congestion_controller_factory(Arc::new(BbrConfig::default()));
}
```

QUIC 有两个用途，别混淆：

1. **peer 隧道协议**（`quic://host:11012`，`IpScheme::Quic`），用于节点间传输；
2. **TCP 代理的 wrapped transport**（`gateway/quic_proxy.rs`，`enable_quic_proxy`），把 TCP 流转成 QUIC 流以抗丢包。

对 NAT 穿透不友好（QUIC 走 UDP 但自带加密与连接 ID，打洞实现仍以 `udp` scheme 为主），所以实践中"打洞用 udp、稳定传输用 tcp/quic"是常见组合。

### 4.4 KCP / WireGuard / WebSocket / FakeTCP

- **KCP**：通过 `kcp-sys` 引入（`easytier/Cargo.toml` 的 `kcp = [...]`），定位是 **TCP 代理的加速传输**（`gateway/dataplane/mod.rs:616-660` 的 `PreferKcp` 分支），不是 peer 隧道 scheme。
- **WireGuard**：`boringtun` 实现（`wireguard = ["vpn-portal", "dep:boringtun", ...]`），既是 `wg://` 隧道，也是 `[vpn_portal_config]` 给手机/路由器接入的标准 WG 服务端。
- **WebSocket/WSS**：`tokio-websockets`，用于过 CDN/反代；WSS 自带 TLS，与 EasyTier 自身加密叠加。
- **FakeTCP**：原始套接字自造 TCP 状态机（`easytier/src/socket/fake_tcp/`），用于屏蔽 UDP 的受限网络，需要 root/CAP_NET_RAW。

### 4.5 MTU、分片、FEC

| 项 | 值/行为 | 证据 |
| --- | --- | --- |
| 默认 MTU | 1380 | `common.proto:13` |
| UDP 代理响应 MTU | 1280 | `config/gateway.rs:78` |
| QUIC 初始 MTU | 1200 | `tunnel/quic.rs:373` |
| 单 UDP 会话 datagram 上限 | 8 KiB | `socket/udp/virtual_socket.rs:34` |
| RPC 分片 | 有（peer RPC 层分片/重组） | `docs/core-architecture.md:295-297`、`rpc/packet.rs` |
| IP 分片 | 交给 TUN/内核；用户态栈受 smoltcp 重组段限制 | `easytier-go/KNOWN_LIMITATIONS.md:13-20`（最大 65,507B UDP 需约 52 片，smoltcp 仅跟踪 16 段） |
| FEC | 可选、默认关闭；自带设计文档承认吞吐回退 | `docs/udp-fec-design.md:9-17` |

FEC 的原文结论很重要，直接引用：

```text
# docs/udp-fec-design.md:11-16
FEC is disabled by default and does not guarantee higher TCP throughput.
Saturating a link can cause its queues to drop sources and repairs together,
leaving too little repair information to recover the missing data. The recorded
low-loss comparison against the earlier FEC implementation includes throughput
regressions and still fails its original acceptance threshold.
```

也就是说：**不要把 FEC 当作"弱网银弹"**；它只是可选项，且当前实现未达到自身的验收阈值。

### 4.6 多路径与链路质量探测

- **多连接**：一个 peer 可以有多条 `PeerConn`（直连/中继/KCP/QUIC 各算一条），`PeerInfo.conns` 是数组（`core_peer.proto:37-42`）；路由选下一跳时按 `NextHopPolicy` 选，`latency_first` 打开后优先低延迟链路（`peers/peer_manager.rs:184-190`）。
- **但没有多路径聚合**：没有 MPTCP/MP-QUIC 式的带宽叠加；同一时刻一个目的 peer 只用一条下一跳（`peer_ospf_route.rs:244-259`）。
- **质量探测**：`Ping/Pong` + 15 窗口的 `WindowLatency` + 丢包率（`peers/conn/peer_conn.rs:306-309,418-421`）；ping 间隔自适应，并用 RTT 最小值估计"排队延迟"（`peer_conn_ping.rs:28-70`）：

```rust
// peers/conn/peer_conn_ping.rs:66-70
self.baseline_us = Some(baseline_us);
baseline_us
    .saturating_mul(QUEUE_RTT_MULTIPLIER)   // 2x
    .max(MIN_QUEUE_DELAY_US)                // 下限 50 ms
```

- 这套指标会通过 peer-center / 路由广播影响选路，也是 `easytier-cli peer` 里 `lat_ms / loss_rate` 的来源（`README_CN.md:118-122`）。

---

## 5. 与业务集成

### 5.1 形态一：CLI / daemon（最稳）

```bash
# 单节点，静态 IP，连一个共享节点
sudo easytier-core -d \
  --network-name office --network-secret '<high-entropy>' \
  -i 10.144.0.10 -p tcp://<public-node>:11010

# 查询
easytier-cli peer
easytier-cli route
easytier-cli node
```

- `-d/--daemon` 后台化（`easytier/src/core.rs:157`）；`--config-server` 接配置服务器；`--rpc-portal` 默认 `127.0.0.1:15888`（`easytier-cli.rs:96`）。
- 多实例：进程内 `InstanceManager<F>` 以 UUID 索引（`docs/core-architecture.md:387-391`），CLI 用 `-m/--instance-name` 区分（`core.rs:304-310`）。
- 管理面是 protobuf RPC（`easytier-proto/proto/api_*.proto`），`easytier-cli` 只是它的一个客户端；第三方完全可以自己发 RPC。

### 5.2 形态二：C ABI（桌面/移动内嵌）

`easytier-contrib/easytier-ffi/src/lib.rs:1-36` 列出了全部导出函数，分三组：

| 组 | 函数 | 用途 |
| --- | --- | --- |
| 网络管理 | `parse_config`、`run_network_instance`、`retain_network_instance`、`delete_network_instance`、`list_instance`、`collect_network_infos`、`set_tun_fd`、`call_json_rpc` | 用 TOML 起停实例、注入 TUN fd、调管理 RPC |
| 配置服务器客户端 | `start_config_server_client`、`stop_config_server_client`、`is_config_server_client_connected` | 接 `easytier-web` 下发配置 |
| 数据面（`ffi-dataplane`） | `data_plane_session_open/close`、`data_plane_tcp_*`、`data_plane_udp_*`、`data_plane_completion_*`、`data_plane_*_result_take` | 用户态 TCP/UDP 流，不建 TUN |

其中 `set_tun_fd`（`lib.rs:194-222`）是移动端的关键：由 App 侧（Android VpnService / iOS NEPacketTunnel）创建 TUN，把 fd 交给 EasyTier。

data-plane ABI v3 的边界（`DATA_PLANE_ABI.md:1-30`）：

```text
# easytier-contrib/easytier-ffi/DATA_PLANE_ABI.md:9-27（节选）
- Every immediate call returns 0 on success or a negative DataPlaneErrorKind value on failure.
- Handle zero is invalid.
- timeout_ms == UINT64_MAX means no deadline.
...
Socket-address fields use native-endian integers. Address bytes are in
network order. ABI v3 accepts IPv4 only.
```

**IPv4 only** 是一个硬限制，做双栈产品要注意。

### 5.3 形态三：WASM（Go / 浏览器 / Cloudflare）

- Go：`easytier-go` 用 wazero 跑 `wasm32-wasip1` 的 core，对外提供 `host.CreateInstance(ctx, config)` / `instance.Dial` 之类 Go 原生网络接口（`easytier-go/README.md:1-45`）。
- JS：`@easytier/browser`（浏览器 TCP 客户端）与 `@easytier/cloudflare`（Durable Object 中继）（`easytier-js/README.md:1-8`）。
- 这条路线的价值是"零安装、跨语言"；代价是 data-plane 性能（见 6.1 的 Go 数据）与 IPv4 限制。

### 5.4 形态四：移动端

- Android：`easytier-android-jni` 包 FFI，配 `tauri-plugin-vpnservice` 提供 VpnService fd（`android-jni/README.md:3-11`）。
- iOS：`easytier-ios.h` 开头明确写"不依赖 TUN 或 NEPacketTunnel"，通过回环端口转发把流量导进虚拟网（`easytier-ios/easytier-ios.h:1-16`）：

```c
/* easytier-contrib/easytier-ios/easytier-ios.h:5-10 */
 * This library embeds EasyTier into an iOS app without a TUN device or
 * NEPacketTunnel: it manages EasyTier instances and bridges to the EasyTier
 * management RPC surface. Loopback port forwarding into the virtual network
 * is configured through easytier_ios_call_json_rpc() with
 * api.config.ConfigRpcService/PatchConfig port-forward patches; there is no
 * built-in forwarder.
```

这条限制对 EasyRemote 的 iOS 端很关键：**iOS 上要么自己做 NEPacketTunnel（EasyTier 只提供 FFI 层能力），要么只能用"端口转发"模式**，不能指望内核级全流量接管。

### 5.5 `no_tun` 模式到底关掉了什么

`no_tun = true` 时：

- 不创建 TUN 设备，虚拟网卡相关路由/地址不下发；
- 代理运行时强制走 smoltcp 用户态栈（`instance/config.rs:341-349`）：

  ```rust
  proxy: ProxyRuntimeConfig {
      enable_exit_node: flags.enable_exit_node || host.force_exit_node,
      no_tun: flags.no_tun,
      forward_by_system: flags.proxy_forward_by_system,
      force_smoltcp: host.smoltcp_available
          && (flags.use_smoltcp || flags.no_tun || host.requires_smoltcp),
      ...
  }
  ```

- 本机对"虚拟网内其他节点"的访问通过代理完成：TCP/UDP 端口转发、SOCKS5、ICMP proxy；本机虚拟 IP 自身作为目的地时也有专门处理（`gateway/proxy/tcp_proxy_engine.rs:556-557`）。
- 管理面里的 VPN 停止逻辑会识别 `no_tun` 并跳过 VPN 关闭（`management/full/application_client.rs:653-687`）。

这正是"把 EasyTier 当成一个网络库/SDK"时最常用的形态：**不开 TUN，只用端口转发/SOCKS5 把流量导进去**。

### 5.6 集成方案对比（面向 EasyRemote）

| 方案 | 集成边界 | 优点 | 代价 | 建议 |
| --- | --- | --- | --- | --- |
| A. 独立进程 sidecar | 进程 + TOML + RPC | 最稳定；崩溃隔离；升级只换二进制；语言无关 | 多一个进程；需自己做健康检查/端口分配 | **P0 推荐** |
| B. C ABI 内嵌（桌面） | `libeasytier` + `set_tun_fd` | 单进程；可注入自定义 TUN；少一次进程边界转发 | ABI 演进风险；Rust panic 跨界；需处理线程模型 | P1 可选 |
| C. data-plane ABI（无 TUN） | `data_plane_*` | 不用特权；细粒度流控；适合"只代理自己的 TCP/UDP 流" | **IPv4 only**；API 仍在演进（`data-plane-runtime-plan.md` 为 accepted plan） | P2 观察 |
| D. WASM（Go/JS） | `wasm32-wasip1` + host ABI | 跨语言、沙箱 | 性能损耗（见 6.1）；调试链路长 | 仅 Web/边缘场景 |
| E. Fork | 直接改 `easytier-core` | 完全可控 | 维护成本高；LGPL 下修改部分需开放；上游迭代快（2.7 仍在重构） | **不建议** |

**最优集成边界判断**：把 EasyTier 当作"**带管理面的 L3 overlay 守护进程**"，即 **方案 A**，边界落在：

1. **配置**：EasyRemote 生成 TOML（网络名/密钥、虚拟 IP、peers、proxy_network、port_forward、no_tun、日志级别）；
2. **控制**：通过 `easytier-cli` 或直接走 RPC portal（`127.0.0.1:15888`）做增删实例/端口转发/查询 peer；
3. **数据**：只暴露 `127.0.0.1` 上的 TCP/UDP 端口转发或 SOCKS5，EasyRemote 的会话/媒体通道连本机端口即可；
4. **可观测**：采集 `easytier-cli peer/route/stats` 的 JSON 输出与日志。

理由：

- `docs/core-architecture.md` 明确 core 是"可移植内核"、native 是"组合根"，**内部 Rust API 不是稳定契约**（文档第 25-27 行直接说"不要求兼容旧内部模块路径"）；
- 真正稳定的是 **wire protocol + TOML + 管理 RPC**（同文档第 25-27 行把这三者列为兼容性要求）；
- LGPL 下"独立进程"是最干净的边界（见 6.3）。

### 5.7 若要复用，需要哪些改造（按优先级）

| # | 改造项 | 说明 | 优先级 |
| --- | --- | --- | --- |
| 1 | 进程编排 | 启动/退出/崩溃重启、端口冲突检测、日志轮转、版本自检 | P0 |
| 2 | 配置模板与校验 | 固定 `no_tun=true`、`mtu`、`latency_first`、禁止 `p2p_only`；密钥强度校验（≥32 字节随机） | P0 |
| 3 | 数据通道 | 端口转发（TCP+UDP）或 SOCKS5；UDP 媒体流单独规划 QoS | P0 |
| 4 | 可观测性 | 解析 `easytier-cli -o json`（**待确认** CLI 是否提供 JSON 输出）/ RPC `GetStats` | P1 |
| 5 | 身份与 ACL | 用 Secure Mode 凭据替代共享密钥；按组下发 `allowed_proxy_cidrs` | P1 |
| 6 | 网络自愈 | 断线重连、relay 回退检测、NAT 类型变化处理 | P1 |
| 7 | 多平台打包 | Windows 服务/驱动签名、macOS 签名+公证、Android VpnService、iOS NE | P1 |
| 8 | 遥测与隐私 | 关闭不必要的 easytier-web 上报；日志脱敏（`toml.rs:530-576` 已对 secret 做 redact） | P2 |
| 9 | 版本锁定 | 固定到某个 release（如 v2.6.4 稳定版）+ 内部回归 | P0 |

---

## 6. 性能、资源、许可证与活跃度

### 6.1 仓库内可引用的性能数据

**(a) 内存（QUIC TCP proxy，2026-07-27 基准）**（`docs/quic-proxy-memory-benchmark-2026-07-27.md:5-17`）：

| 场景 | 2.6.4 | 当前分支 | 变化 |
| --- | ---: | ---: | ---: |
| 空闲（两端 USS 合计） | 15.95 MiB | 11.66 MiB | −26.9% |
| 66 条空闲 TCP proxy 连接 | 19.45 MiB | 13.85 MiB | −28.8% |
| 1 Gbit/s 单流传输（平均 USS） | 20.69 MiB | 14.75 MiB | −28.7% |
| 每条空闲连接增量 | 54.2 KiB | 33.9 KiB | −37.4% |

**(b) 吞吐（Go/WASM data-plane ABI，iperf，MTU 1380，加密开启）**（`easytier-go/PERFORMANCE.md` 末尾）：

| 路径 | 方向 | 结果 |
| --- | --- | ---: |
| Go `DialTCP` | Go → native | 1.31 Gbit/s |
| Go `DialTCP` | native → Go | 1.61 Gbit/s |
| Go `DialUDP` | Go → native | 684 Mbit/s（1 Gbit/s 投放） |
| Go `DialUDP` | native → Go | 494 Mbit/s（500 Mbit/s 投放） |
| Go host CPU | — | 约 1.24–1.41 核 |

**(c) 体积**：`easytier-mini` 目标是在 x86-64 musl 下静态链接 < 5,000,000 字节（`easytier-mini/README.md:37-40`）。

**(d) 没有的东西**：仓库内**没有**端到端串流场景的延迟/抖动/4K 码率基准，也没有 30 分钟以上稳定性数据。任何"能跑 4K60"的说法都是**待确认**（见第 8 节）。

### 6.2 已知性能问题（来自 issue，非我推测）

| issue | 标题 | 与 EasyRemote 的相关性 |
| --- | --- | --- |
| #1843 | [bug] 有延迟时的 UDP 连接带宽下降 | **高**：弱网/跨地域串流的核心风险 |
| #1928 | [bug] UDP 连接源地址选择问题 | 中：多网卡/多宿主环境 |
| #1276 | v2.4.2 在 FullCone 网络下 kcp 模式不通 | 中：KCP 代理兼容性 |

这三条说明：**UDP 路径在"高延迟 + 有丢包"时表现不稳定**，而串流恰恰最吃这个场景。

### 6.3 许可证

- 仓库 `LICENSE` 为 **GNU LGPL-3.0**（`LICENSE:1-12`），GitHub API 返回 `"license": {"spdx_id": "LGPL-3.0"}`（2026-11-28 查询）。
- 工程含义（事实层面）：
  - **独立进程**调用：通常不被视为"组合作品"（仍需法务确认），只需附许可证与源码获取方式；
  - **动态链接** `libeasytier`：需保留用户替换库的能力（可重链接）；
  - **静态链接**：需提供目标文件/可重链接材料；
  - **修改 EasyTier 源码**：修改部分需按 LGPL 开放。
- 以上为工程侧理解，**具体合规必须由法务确认**（不作为法律意见）。

### 6.4 活跃度（2026-11-28 查询 GitHub API）

| 指标 | 值 |
| --- | --- |
| Stars / Forks | 15,021 / 1,561 |
| Open issues | 411 |
| 最近 push | 2026-11-28T06:25:52Z |
| 默认分支 | `main` |
| 语言 | Rust |

Release 节奏（`/releases`）：

| tag | 发布时间 | prerelease |
| --- | --- | --- |
| nightly | 2026-10-14（滚动） | 是 |
| v2.7.1 | 2026-11-16 | **是** |
| v2.7.0 | 2026-10-06 | **是** |
| v2.6.4 | 2026-05-12 | 否 |
| v2.6.3 | 2026-05-02 | 是 |
| v2.6.0 | 2026-04-06 | 是 |

**注意**：最新的 2.7.x 全部标记为 prerelease，最近一个正式版是 **v2.6.4**（2026-05-12）。选版本时应优先 v2.6.4，或对 2.7 做完整回归（2.7 引入了大量重构：`docs/core-architecture.md` 的 portable-core 改造）。

### 6.5 issue 关注点（按评论数）

| # | 评论 | 标题 | 类型 |
| --- | ---: | --- | --- |
| #815 | 61 | 功能规划 | 路线图讨论 |
| #98 | 30 | Feature Proposal / 功能规划 | 路线图讨论 |
| #1843 | 27 | UDP 连接带宽下降 | 性能 bug |
| #1928 | 20 | UDP 连接源地址选择问题 | 网络正确性 |
| #1276 | 20 | FullCone 下 kcp 模式不通 | 兼容性 |

结论：社区最关心 **NAT/UDP 行为**与**功能路线**，而不是"媒体传输质量"——这印证了"EasyTier 不是为串流优化"的判断。

---
## 7. 结论与对 EasyRemote 的复用建议

### 7.1 决策矩阵

| 选项 | 结论 | 理由 |
| --- | --- | --- |
| **直接复用（独立进程）** | ✅ **推荐，P0** | 边界稳定（TOML/RPC/wire），LGPL 干净，升级可替换，崩溃隔离 |
| **FFI 内嵌（桌面）** | 🟡 可选，P1 | 单进程体验更好，但 ABI/线程/panic 需额外工程；仅在需要"无感启动"时采用 |
| **data-plane ABI** | 🟡 观察，P2 | 无 TUN 很香，但 IPv4-only + `data-plane-runtime-plan.md` 仍在演进 |
| **Fork 自维护** | ❌ 不建议 | 上游 2.7 大重构 + LGPL 修改义务 + 维护成本，收益不匹配 |
| **完全自研替换** | ❌ 现阶段不建议 | NAT 穿透（对称 NAT 端口扫描、TCP 打洞、STUN 分类）是硬骨头，重写成本 ≥ 6 人月且难达到同等覆盖率 |

### 7.2 推荐架构（P0）

```text
┌──────────────────────────── EasyRemote 客户端 ────────────────────────────┐
│  UI / 会话管理 / 媒体管线                                                  │
│        │  (本地 TCP/UDP: 127.0.0.1:PORT)                                   │
│        ▼                                                                   │
│  EasyRemote Net Agent（我们自己的薄封装，Rust/Go 均可）                     │
│    - 生成 TOML（no_tun=true, port_forward=[...], mtu=1380）                 │
│    - 拉起/守护 easytier-core 子进程                                         │
│    - 通过 RPC portal(127.0.0.1:15888) 做 peer/route/stats 查询              │
│    - 健康检查：clients 数、P2P/中继状态、延迟、丢包                          │
└───────────────────────────────┬───────────────────────────────────────────┘
                                │ 子进程 + 配置文件 + 本地 RPC
                                ▼
                    easytier-core（官方二进制，锁定版本）
                      ├─ UDP/TCP 打洞 → 直连
                      └─ 失败 → 路由中继（共享节点/自建节点）
```

关键配置建议（P0 默认值）：

```toml
instance_name = "easyremote"
ipv4 = "10.144.0.10/24"

[network_identity]
network_name = "easyremote-prod"
network_secret = "<32+ 字节随机>"     # 或改用 [secure_mode] + 凭据

[flags]
no_tun = true
mtu = 1380
latency_first = true
enable_encryption = true
encryption_algorithm = "aes-256-gcm"
disable_upnp = false
enable_udp_fec = false                # 先关，实测后再评估

[[peer]]
uri = "tcp://<relay-node>:11010"

[[port_forward]]
bind_addr = "127.0.0.1:33890"
dst_addr = "10.144.0.20:3389"
proto = "tcp"

[[port_forward]]
bind_addr = "127.0.0.1:50000"
dst_addr = "10.144.0.20:50000"
proto = "udp"
```

> `bind_addr`/`dst_addr`/`proto` 字段见 `config/gateway.rs:16-19`；`port_forward` 在 CLI 里是 `--port-forward`（`core.rs:369-376`）。

### 7.3 风险清单

| # | 风险 | 等级 | 影响 | 缓解/验证 |
| --- | --- | --- | --- | --- |
| R1 | LGPL-3.0 合规 | 高 | 分发方式受限（静态链接/修改） | 采用"独立进程"边界；附许可证；法务评审 |
| R2 | 网络密钥派生用 `DefaultHasher`（非 KDF） | 高 | 弱密钥可被离线破解 | 强制 ≥32 字节随机密钥；或改用 Secure Mode 凭据；渗透测试验证 |
| R3 | UDP 弱网带宽下降（issue #1843） | 高 | 跨地域串流卡顿 | 弱网基准（`tc netem`）；必要时改用 `enable_quic_proxy`/`enable_kcp_proxy` |
| R4 | UDP 数据面无重传/拥塞控制 | 高 | 丢包直接体现为花屏/卡顿 | 媒体层自带 FEC/ARQ/自适应码率；不要把可靠性寄托在 EasyTier |
| R5 | `peer_id` 每进程随机 | 中 | 监控/ACL/会话连续性依赖 peer_id 会失效 | 用 `hostname`/虚拟 IP 作为业务标识；不持久化 peer_id |
| R6 | 无 L2（TAP/以太网） | 中 | WoL、依赖广播的局域网发现不可用 | 用 UDP 广播中继/Magic DNS；WoL 需实测（**待确认**） |
| R7 | 2.7 系列仍 prerelease + 大重构 | 中 | 升级回归成本 | 锁定 v2.6.4；2.7 仅评估；建立升级回归清单 |
| R8 | data-plane ABI IPv4-only | 中 | 双栈产品需自己做 IPv6 | 只把它用于 IPv4 流；IPv6 走 TUN/sidecar |
| R9 | 中继节点带宽成本/瓶颈 | 中 | 自建共享节点成为单点 | 多共享节点 + `relay_network_whitelist` + 限速；监控中继占比 |
| R10 | 移动端权限/系统限制 | 中 | iOS 无法全流量接管 | iOS 用端口转发模式；Android 用 VpnService + `set_tun_fd` |
| R11 | loopback 打洞控制包（V4/V6HolePunch）可被本地进程滥用 | 低-中 | 本地任意进程可指挥打洞 | 仅本机可信环境；桌面端限制 127.0.0.1 访问权限 |
| R12 | 用户态栈分片重组上限（smoltcp 16 段） | 低 | 极端乱序大包被丢 | 控制 `mtu`；避免超大 UDP；实测 65,507B 场景 |
| R13 | 端口 11010 冲突/防火墙 | 低 | 起不来/连不上 | 启动前探测端口；文档化防火墙规则 |

### 7.4 验证计划

#### P0：连通性与基础性能（1–2 天）

环境：3 台机器（A 同 NAT、B 跨 NAT、C 公网中继）。

```bash
# A/B 两端（示例）
easytier-core --network-name et-test --network-secret "$(openssl rand -hex 32)" \
  -i 10.144.0.10 -p tcp://RELAY:11010 --no-tun \
  --port-forward "tcp://127.0.0.1:5201/10.144.0.20:5201"   # 格式见 core.rs:885-911

# 观测
easytier-cli peer          # 看 P2P / 中继、lat_ms、loss_rate、nat_type
easytier-cli route         # 看 next_hop 与 cost
easytier-cli stats
```

通过标准：

| 项 | 标准 |
| --- | --- |
| 建连时间 | 两端启动后 ≤ 5 s 出现 peer |
| P2P 判定 | 同 NAT 场景应显示 `p2p`；跨 NAT 记录实际 nat_type 与结果 |
| 中继回退 | `--disable-p2p` 下仍可通信，切换 ≤ 3 s |
| TCP 吞吐（LAN） | ≥ 500 Mbit/s（iperf3，单流） |
| UDP 端口转发 | 1 Gbit/s 投放 ≥ 600 Mbit/s，丢包 < 1% |
| 稳定性 | 24 h 无崩溃、内存增长 < 10% |

#### P1：弱网与传输选型（2–3 天）

```bash
# 在 A 端注入弱网（Linux）
sudo tc qdisc add dev eth0 root netem delay 80ms 20ms loss 1% duplicate 0.1%

# 三组对比
easytier-core ...                                  # 默认（udp 隧道）
easytier-core ... --enable-quic-proxy              # QUIC 代理（flag 名以 --help 为准）
easytier-core ... --enable-kcp-proxy               # KCP 代理
```

通过标准：延迟 p95 ≤ 150 ms；丢包 1% 下有效吞吐 ≥ 30 Mbit/s；三组中至少一组满足"4K60 = 25–35 Mbit/s"的持续传输。

#### P2：串流场景（1 周）

- 用 `ffmpeg` 或真实串流客户端，30–35 Mbit/s、60 fps、30 min；
- 记录：端到端延迟（p50/p95）、卡顿次数、CPU（单核占比）、RSS、重连次数；
- 判定：p95 延迟 ≤ 120 ms、卡顿 ≤ 1 次/10 min、RSS ≤ 80 MiB、CPU ≤ 25%。

#### P3：跨平台矩阵（持续）

Windows 10/11（服务/驱动签名）、macOS（签名+公证）、Ubuntu、Android（VpnService）、iOS（NE 或端口转发）。

---

## 8. 待确认清单

以下结论**未被源码或官方文档直接证实**，落地前必须实测/求证：

| # | 待确认项 | 为什么不确定 | 验证方式 |
| --- | --- | --- | --- |
| Q1 | TOML/CLI 的 `peer_id` 是否仍有任何生效路径 | 代码在 `peer_manager.rs:888-891` 无条件覆盖为随机值 | 起两个实例配同一 `peer_id`，看 `easytier-cli peer` |
| Q2 | `easytier-cli` 是否提供机器可读输出（JSON） | 源码只看到 `tabled` 表格渲染依赖 | `easytier-cli --help` / 试用 `-o json` |
| Q3 | >100 节点时的路由收敛与 CPU | 仓库无大规模基准 | 容器内起 100+ 实例压测 |
| Q4 | `enable_udp_fec` 在当前版本的真实增益 | 设计文档自述未达验收阈值 | `tc netem` 下 A/B |
| Q5 | 4K60 / 30 Mbit/s 串流 30 min 的稳定性 | 无公开数据 | 按 7.4 P2 执行 |
| Q6 | iOS 端口转发模式的吞吐上限 | 官方只说"no built-in forwarder" | 真机 iperf |
| Q7 | `DefaultHasher` 派生密钥是否为有意设计 | 无注释/设计文档说明 | 提 issue 或安全评审 |
| Q8 | UDP 广播中继能否覆盖 Wake-on-LAN | WoL 是以太网层魔法包 | 实测 `enable_udp_broadcast_relay` |
| Q9 | `easytier-web` 的商用/托管条款 | 仓库只给代码，无服务条款 | 联系官方 |
| Q10 | 2.7.1 何时转为正式版 | 当前 prerelease | 关注 releases |
| Q11 | Android 上 `set_tun_fd` 与内置 TUN 的推荐取舍 | 两条路径并存 | 真机对比功耗/兼容性 |
| Q12 | 中继节点的限速/计费实现细节 | 只有 `foreign_relay_bps_limit` 等粗粒度开关 | 读 `gateway/proxy` 与实测 |

---

## 9. 来源

### 代码（commit `177107e`，2026-11-28）

- 仓库根：https://github.com/EasyTier/EasyTier/tree/177107e
- workspace 清单：https://github.com/EasyTier/EasyTier/blob/177107e/Cargo.toml
- 架构文档：https://github.com/EasyTier/EasyTier/blob/177107e/docs/core-architecture.md
- 领域上下文：https://github.com/EasyTier/EasyTier/blob/177107e/CONTEXT.md
- 核心库入口：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/lib.rs
- 配置模型：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/config/toml.rs
- 加密算法枚举：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/config/encryption.rs
- 包格式与加密：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/packet/mod.rs
- 加密实现：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/tunnel/encrypt/mod.rs
- 安全数据报/防重放：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/tunnel/secure_datagram.rs
- OSPF 路由：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/peers/route/peer_ospf_route.rs
- 图算法：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/peers/route/graph_algo.rs
- peer 管理/转发：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/peers/peer_manager.rs
- 中继会话：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/peers/relay_peer_map.rs
- peer-center：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/peers/peer_center/instance.rs
- 对等握手：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/peers/conn/peer_conn.rs
- 链路探测：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/peers/conn/peer_conn_ping.rs
- STUN/NAT 分类：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/connectivity/stun/client.rs
- UDP 打洞客户端：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/connectivity/hole_punch/udp/client.rs
- UDP 打洞服务端：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/connectivity/hole_punch/udp/server.rs
- 打洞策略：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/connectivity/hole_punch/policy.rs
- TCP 打洞：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/connectivity/hole_punch/tcp.rs
- UDP 会话：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/socket/udp/session.rs
- UDP 常量：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/socket/udp/mod.rs
- 协议元数据：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/connectivity/protocol/mod.rs
- 实例配置归一化：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-core/src/instance/config.rs
- 原生 TUN（L3）：https://github.com/EasyTier/EasyTier/blob/177107e/easytier/src/instance/virtual_nic.rs
- QUIC 传输参数：https://github.com/EasyTier/EasyTier/blob/177107e/easytier/src/tunnel/quic.rs
- 协议枚举：https://github.com/EasyTier/EasyTier/blob/177107e/easytier/src/tunnel/mod.rs
- CLI 定义：https://github.com/EasyTier/EasyTier/blob/177107e/easytier/src/core.rs
- C ABI：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-contrib/easytier-ffi/src/lib.rs
- data-plane ABI 文档：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-contrib/easytier-ffi/DATA_PLANE_ABI.md
- iOS ABI 头文件：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-contrib/easytier-ios/easytier-ios.h
- Go host：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-go/README.md
- Go 性能日志：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-go/PERFORMANCE.md
- Go 限制：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-go/KNOWN_LIMITATIONS.md
- JS host：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-js/README.md
- mini 说明：https://github.com/EasyTier/EasyTier/blob/177107e/easytier-contrib/easytier-mini/README.md
- UDP FEC 设计：https://github.com/EasyTier/EasyTier/blob/177107e/docs/udp-fec-design.md
- 数据面重构计划：https://github.com/EasyTier/EasyTier/blob/177107e/docs/data-plane-runtime-plan.md
- QUIC 代理内存基准：https://github.com/EasyTier/EasyTier/blob/177107e/docs/quic-proxy-memory-benchmark-2026-07-27.md
- protobuf 定义：https://github.com/EasyTier/EasyTier/tree/177107e/easytier-proto/proto

### 官方文档 / README

- README（中文）：https://github.com/EasyTier/EasyTier/blob/177107e/README_CN.md
- 官网：https://easytier.cn
- 许可证：https://github.com/EasyTier/EasyTier/blob/177107e/LICENSE

### 元数据（GitHub REST API，2026-11-28 查询）

- 仓库信息：https://api.github.com/repos/EasyTier/EasyTier
- Releases：https://api.github.com/repos/EasyTier/EasyTier/releases
- Tags：https://api.github.com/repos/EasyTier/EasyTier/tags
- 最近提交：https://api.github.com/repos/EasyTier/EasyTier/commits?per_page=1

### Issue

- #815 功能规划：https://github.com/EasyTier/EasyTier/issues/815
- #98 Feature Proposal：https://github.com/EasyTier/EasyTier/issues/98
- #1843 UDP 连接带宽下降：https://github.com/EasyTier/EasyTier/issues/1843
- #1928 UDP 连接源地址选择：https://github.com/EasyTier/EasyTier/issues/1928
- #1276 FullCone 下 kcp 不通：https://github.com/EasyTier/EasyTier/issues/1276

---

## 附录 A：关键常量速查

| 常量/参数 | 值 | 位置 |
| --- | --- | --- |
| PeerManagerHeader 长度 | 16 B | `packet/mod.rs:146-157` |
| 最大转发跳数 | 7（>7 丢弃） | `peer_manager.rs:3120` |
| latency_first 失效阈值 | >2 跳 | `peer_manager.rs:3136-3138` |
| UDP 会话建连重发 | 200 ms | `socket/udp/mod.rs:10` |
| UDP 会话建连超时 | 3 s | `socket/udp/mod.rs:11` |
| UDP 会话队列 | 128 | `socket/udp/mod.rs:12` |
| 单 datagram 上限 | 8 KiB | `socket/udp/virtual_socket.rs:34` |
| 硬对称 NAT socket 数 | 84 | `hole_punch/udp/client.rs:38` |
| 易对称 NAT socket 数 | 25 | `hole_punch/udp/client.rs:39` |
| 打洞端口偏移 | ±20 | `hole_punch/udp/client.rs:40` |
| 中继握手超时/重试 | 5 s / 3 次 / 200 ms | `relay_peer_map.rs:31-33` |
| 中继待发缓存 | 32 包/peer | `relay_peer_map.rs:34` |
| 重放窗口 | 256 位 | `secure_datagram.rs:67-72` |
| 密钥轮换 | 1e6 包 / 10 min | `secure_datagram.rs:253-254` |
| QUIC keep-alive | 5 s | `easytier/src/tunnel/quic.rs:372` |
| QUIC 初始 MTU | 1200 | `easytier/src/tunnel/quic.rs:373` |
| 默认 MTU | 1380 | `common.proto:13` |
| RPC portal 默认 | 127.0.0.1:15888 | `easytier-cli.rs:96` |

## 附录 B：阅读指引（给后续接手的人）

1. 先读 `docs/core-architecture.md`（679 行，架构权威）与 `CONTEXT.md`（157 行，领域语义）。
2. 再读 `peers/route/peer_ospf_route.rs` 的 204-510 行（路由核心）。
3. 打洞读 `connectivity/hole_punch/udp/{client,server}.rs` 与 `stun/client.rs`。
4. 加密读 `tunnel/encrypt/mod.rs` + `tunnel/secure_datagram.rs` + `peers/relay_peer_map.rs`。
5. 集成读 `easytier-contrib/easytier-ffi/{src/lib.rs,DATA_PLANE_ABI.md}` 与 `easytier-go/README.md`。
6. 任何"性能"结论都先看 `docs/quic-proxy-memory-benchmark-*.md` 与 `easytier-go/PERFORMANCE.md` 的测量条件，不要跨条件外推。



