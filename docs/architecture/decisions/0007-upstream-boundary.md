# ADR-0007：三个上游的源码集成方式

* 状态：已接受，由 [ADR-0009](0009-fork-upstream-stack.md) 补充与收紧（2026-11-29）——
  本文写的"不修改上游源码"与"禁止成品接入"冲突，以 0009 为准
* 日期：2026-11-28

## 决策

三个上游都以**源码 vendored 进仓库**的方式集成，编译进同一个构建，
EasyRemote 只额外提供编排层（账号、设备、会话、文件、剪贴板、UI、诊断）。

| 层 | 上游 | 集成方式 | 状态 |
|---|---|---|---|
| 网络（P2P / NAT 穿透 / 中继 / 虚拟组网） | EasyTier `6ddcb67` | vendor 到 `third_party/EasyTier`，`er-mesh` 链接 `easytier-ffi`，调 `run_network_instance` | 已完成，6 项测试 |
| 客户端串流协议 | moonlight-common-c `b618ef2` | vendor 到 `third_party/moonlight-common-c`，`build.rs` 用 `cc` 编译其 C 源码，Rust FFI 调用 | 进行中 |
| 主机端采集 / 编码 / 串流 | Sunshine `738edb6` | vendor 到 `third_party/Sunshine`，CMake 子工程编进构建，薄 C ABI 暴露给 Rust | 待接 |

**用户视角**：装一个 EasyRemote，登录，设备列表点一下就连接——不需要知道 Sunshine、
Moonlight 或 EasyTier 的存在，也不需要配端口、IP、NAT。

## 已核实的事实

- EasyTier：`easytier-ffi` 提供 `parse_config` / `run_network_instance` /
  `delete_network_instance` / `list_instance`，可直接在进程内启动实例；
  我们生成的 TOML 已通过它自己的解析器校验。
- Sunshine：源码为 CMake 工程（`src/` 下 capture/encode/stream/input），
  `port = 57989` 时实际监听 57984/57989/57990/58010；默认端口与已安装实例冲突，
  因此端口必须可偏移。
- moonlight-common-c：C 语言，`src/*.c` 可直接编译；对外是
  `LiStartConnection` / `LiSendMouseMoveEvent` 这类 C 接口。

## 工程约束

- `third_party/` 从 workspace 排除，三个上游保留各自的构建配置；
- 我们的代码不修改上游源码，集成点写成独立 crate（`er-mesh`、`er-stream`），
  以便上游升级时只改适配层；
- 未来若要替换某个上游，替换的是适配层背后的实现，产品代码不动。
