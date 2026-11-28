# ADR-0007：EasyTier / Sunshine / Moonlight 的复用边界

* 状态：已接受
* 日期：2026-11-28

## 上游结论（详见 docs/research）

* EasyTier（LGPL-3.0，Rust）：L3 虚拟网络 + OSPF 式路由 + UDP/TCP 打洞 + 路由中继；
  提供 FFI 与 no_tun 模式；其包加密密钥派生方式（DefaultHasher）不适合作为端到端信任根。
* Sunshine（GPLv3，C++）：采集与硬件编码覆盖广，协议直接绑定 moonlight-common-c；
  无码率自适应与 A/V 同步；GPLv3 使其无法作为闭源产品内核。
* Moonlight（GPLv3）：成熟的低延迟客户端，解码/渲染/FEC 实现完整，
  但同样受 GPLv3 约束，且输入模型与统一协议不一致。

## 决策

1. V1 不嵌入、不 Fork 三个上游；网络、会话、密钥、文件与剪贴板由本仓库实现。
2. 允许的集成形态（按优先级）：
   * 独立进程 sidecar：把 EasyTier 作为可选组网后端（no_tun + 端口转发），
     仅在用户显式启用时运行，不参与我们的密钥体系；
   * 协议兼容层：仅当需要接入既有 Moonlight 客户端时，另起适配器进程；
   * 编解码：使用 ffmpeg（LGPL）而非 Sunshine 的编码代码。
3. 任何上游代码进入仓库必须先过许可评审，并隔离在独立 crate 中。

## 后果

* 我们承担网络与会话实现的维护成本（当前约 4k 行核心代码 + 测试）；
* 换来端到端加密自持、控制面与数据面解耦、可替换媒体后端，以及不受 GPLv3 传染的分发方式。

## 何时改变

* 若打洞成功率长期低于目标（见需求基线），优先评估 EasyTier sidecar 而非重写；
* 若需要 4:4:4 / HDR / 10bit 等 Sunshine 已覆盖的编码特性，评估独立编码服务，
  仍不引入其 GPL 代码。
