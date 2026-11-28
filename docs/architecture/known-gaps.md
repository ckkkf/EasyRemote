# 已知差距与不一致（审计记录）

日期：2026-11-28。来源：架构文档自检 + 交叉审计。以下每一项都已在代码或文档中
标注，不允许在对外材料里当作已完成能力。

## 1. 必须先修的功能缺口

| 编号 | 问题 | 影响 | 处理 |
|---|---|---|---|
| G1 | 客户端没有应用入口：只有 er-server 与 er-cli（仅 version/diagnose/selftest）可运行，er-agent 没有守护进程 | 无法用两台真机走完“登录→设备→连接→画面” | 下一阶段：er-agent 守护进程 + WS 信令接入 |
| G2 | 会话状态机缺少 Active 写入路径，控制面停留在 approved | 诊断页无法显示“已连接”状态 | 握手成功后由 agent 上报 /sessions/{id}/active（待加路由） |
| G3 | 选路与中继已在会话层实现（establish_controller 按优先级试候选→中继降级，establish_host 学习对端地址），但**尚未接入守护进程**；HealthMonitor 与 BitrateController 仍无调用方 | 双端 daemon 未跑通前，降级只被子进程测试覆盖 | 下一步：daemon 组装并用真实双机验证 |
| G4 | Web 端文件传输调用 /sessions/:id/files，服务端无此路由 | 文件面板显示“未接入” | 需要设计会话内文件端点或走 peer 帧 |
| G5 | 票据双实现：er-server 为三段式 st1.…，er-crypto::ticket 为两段式 | 客户端只能用 ticket_digest，不能自行验签 | 统一到 er-server 格式并把签名逻辑下沉到 er-crypto |
| G6 | devices.revoked 无 API 置位；relay token 未被中继校验；trusted 未参与建会话决策 | 撤销/信任语义不完整 | 下阶段补设备撤销路由与中继 token 校验 |
| G7 | 音频默认编解码不一致（er-core 默认 "opus"，er-media 默认 AAC） | 配置与实现可能分叉 | 以 er-media 探测结果为准，修正 config 默认值 |

## 2. 平台能力缺口（与 docs/research/platform-capability.md 一致）

* Windows / Linux：采集与输入注入代码路径已写，未在真机验证；
* Android：仅可作观看端（系统不向普通应用开放输入注入）；
* iOS：V1 不做被控端；ReplayKit 方案受系统版本策略影响；
* Web：只能管理与观看，不能注入输入，不能采集屏幕；
* 桌面原生外壳（托盘/开机自启/安装包）与移动端外壳尚未开始。

## 3. 已修复项（本轮）

* CORS：控制面已允许配置的浏览器来源（默认 Vite 5173），并暴露 X-Request-Id；
* 中继槽位语义：统一为 host=0 / controller=1（er-net 增加 slot 常量）；
* 媒体分片上限：超过 4096 片返回 ER-3009，不再 panic；
* 候选地址：过滤 link-local 与 /64 内重复的隐私地址，最多 8 个；
* Web 设备令牌：/sessions 系列请求改用浏览器设备令牌，401 不触发账号刷新；
* 公钥编码：统一 base64url 无填充（服务端校验格式），解码兼容旧填充格式；
* 中继分配：RelayAllocation 增加 tag，令牌改为 rly1.tag.expires.sig 并校验内嵌 tag；
* 会话选路：候选优先级 + 中继降级 + 中继帧解封装，新增 4 项路径测试；
* 媒体垂直切片：er-daemon 提供 capture→encode→session→decode 阻塞循环与端到端测试。

## 4. 文档级不一致（已在下轮修正计划内）

* ADR-0003 曾引用不存在的 compose 文件（现 deploy/docker-compose.yml 已补齐）；
* er-proto 注释提到不存在的 er-transport crate（实际为 er-net::media_transport）；
* CI 工具链 1.95 / rust-version 1.82 / rust-toolchain stable 三处口径需统一。
