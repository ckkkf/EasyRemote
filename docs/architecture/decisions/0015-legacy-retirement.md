# ADR-0015：legacy 三件套（er-net / er-agent / er-media）的处置

- 状态：已接受（2026-11-29）
- 相关：ADR-0009（上游二开）、ADR-0011（多实例）、G28/N22

## 背景

产品主路径已经是 **EasyTier（组网）+ Sunshine（被控宿主）+ moonlight-common-c（串流）**。
在此之前我们自己写过一套：`er-net`（STUN/打洞/可靠流/relay 客户端）、`er-agent`（会话编排 + WS 媒体桥）、
`er-media`（ffmpeg 采集编码）。这三件套现在**不再是产品路径**，但仍被 `er-cli`、`er-control`、
`er-daemon`、`er-hostd` 引用（排障与无 GUI 场景）。

## 决策

**不删除，但把边界做成可执行的。**

1. 三个 crate 标记为 **legacy**：不再新增功能，只做编译与测试维护；
2. **产品 crate 不得依赖 legacy crate**，由 `scripts/check-legacy.sh` 强制（CI 里跑）；
3. 把**属于产品路径的部分**从 legacy 里抽出来：本轮抽出了 `er-control-client`
   （控制面 HTTP/WS 客户端，原本在 `er-agent::control`）；
4. 不引入 `--features legacy` 开关：feature 默认关掉时**代码和依赖图都还在**，
   任何人仍能写一句 `er_agent::...` 把耦合加回来；依赖检查才是真边界。

## 为什么不直接删

| 想删的理由 | 为什么现在不能删 |
|---|---|
| 少一份维护成本 | `er-cli doctor` 用 `er-media` 探测 ffmpeg、用 `er-net::stun` 做连通性检查；删了排障工具就瞎了 |
| 避免误用 | 边界脚本已经解决误用问题（产品 crate 一依赖就红） |
| 代码量 | 删除会让 `er-hostd`/`er-control` 这两个「无 GUI 环境唯一可用形态」无法编译 |

## 后续（有编号，不是裸 TODO）

- **G33**：`er-cli`/`er-hostd`/`er-control`/`er-daemon` 仍在用 `er-agent::session`（legacy 会话编排）。
  要让它们走主路径，需要把「无 GUI 的 host/control 也能用 EasyTier + Sunshine」这条路打通——
  属于 P8 客户端完成之后的事。
- **N22（已决）**：relay 保留 `er-server/src/relay.rs`（产品中继，控制面下发分配）；
  `er-net/src/relay.rs` 只被 `er-agent` 使用，随 legacy 一起保留、不再扩展。

## 后果

- 产品 crate 的依赖图不再包含 legacy，构建更快、误用被 CI 拦住；
- `er-agent` 现在依赖 `er-control-client`（legacy 依赖新 crate，方向正确）；
- 排障工具保持可用。
