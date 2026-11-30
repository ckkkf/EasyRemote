# 自检工具 `er-cli doctor`

> 核实基准：2026-11-30 工作树（`er-cli doctor --json` 的真实输出）。

## 用法

```bash
cargo run -p er-cli -- doctor            # 人类可读
cargo run -p er-cli -- doctor --json     # 机器可读（CI / 排障存档用）
```

退出码：`0` = 没有 `error` 级检查项；`1` = 至少一项 `error`。
`warn` 不影响退出码——它表示「能用但值得看一眼」（例如没有硬件编码器时会回落到软件编码）。

## 检查项

| `name` | 检查什么 | 失败意味着 |
|---|---|---|
| `screen_recording` | macOS 屏幕录制权限（`CGPreflightScreenCaptureAccess`） | 采集不到画面 |
| `accessibility` | macOS 辅助功能权限（`CGPreflightPostEventAccess`） | 键鼠注入不生效 |
| `ffmpeg` | `ffmpeg` 可执行文件与编解码器数量 | 没有可用的编码/解码路径 |
| `h264_encoder` | H.264 编码器（优先硬件 `h264_videotoolbox`） | 串流起不来 |
| `capture_devices` | 可采集的显示器 | 不知道往哪块屏投 |
| `stun` | STUN 服务器可达性 | 打洞拿不到公网映射 |
| `control_plane` | 控制面 `/api/v1/healthz` | 连不上服务端 |
| `relay_udp` | 中继 UDP 端口可达性（未配置中继时跳过） | 只能直连，对称 NAT 下会连不上 |

**这张表与代码同步**：`crates/er-cli/src/doctor/tests.rs` 里有一条用例断言
「本页列出的 8 个名字 == 代码里注册的 8 个名字」，改一边不改另一边会红。

## 什么时候跑

- **被控端首次启动之前**：权限与编码器问题在这一步暴露最省事；
- **连不上时**：先看 `stun` / `control_plane` / `relay_udp` 三项，能直接区分「服务端挂了」和「网络打不通」；
- **提 issue 时**：附 `doctor --json` 的输出（里面不含令牌与口令）。
