# Ralph 任务书：EasyRemote 双端可用（离用户可用最近的一步）

## 不可变目标

把仓库从“库 + 测试齐全、缺可执行双端”推进到用户可用：
一台机器作为主机运行守护进程，另一台（或同机第二进程）通过控制面登录、请求连接、批准后
建立 P2P（失败降级中继）会话，看到真实屏幕画面、能远程输入、能传文件、能同步剪贴板。
必须用真实组件验证，不允许 UI/日志假数据。

## 当前状态（读代码确认，不要凭记忆）

- 已完成并有测试：er-core / er-proto / er-crypto / er-net（STUN、候选、可靠流、媒体分片、中继客户端）/ er-media（ffmpeg 编译码、macOS 采集）/ er-input（HID 映射、macOS 注入）/ er-files / er-clipboard / er-server（控制面+中继）/ er-agent::session（Noise 握手、可靠控制流、路径选择与中继降级）/ er-agent::control（REST+WS 客户端）/ er-daemon（采集→编码、会话→解码循环）。
- 缺：可执行双端（主机守护进程 + 控制端），把上面这些接起来；缺 daemon 级端到端测试。
- 已知限制见 docs/architecture/known-gaps.md；平台能力见 docs/research/platform-capability.md。

## 验收标准（每轮结束必须逐条自检，并在 RALPH.md 末尾追加一行进度）

1. crates/er-hostd：er-hostd --config <path> 可启动；首次运行生成/加载设备身份，注册设备（device_token 保存到 0600 文件），连接 WS，收到 IncomingSession 后按配置批准，启动采集→编码→会话推流，接收 Input 事件并经 er-input 注入，接收 Clipboard 更新（权限默认关，配置可开），接收文件（写入 receive_dir 并做哈希校验）。
2. crates/er-control（或 er-cli 的 connect 子命令）：登录、列设备、创建会话、等待批准、交换候选、选路建连、接收视频并解码（统计真实 fps/码率/延迟）、发送键鼠事件、收/发剪贴板、发送文件并校验 sha256。
3. cargo test --workspace 全绿；新增 crates/er-daemon/tests/e2e_duplex.rs（或等价）用真实 er-server + 双端真实任务跑通：握手→≥10 帧解码→输入事件到达→文件传输完成校验→剪贴板文本同步；不得用 mock 传输。
4. cargo run -p er-cli -- selftest 仍通过。
5. 文档更新：README 状态表、docs/architecture/known-gaps.md、docs/product/requirements.md 的平台承诺（不夸大）。
6. git commit：每个可验证增量一个有意义提交（本地仓库，不要 push）。

## 工程规则

- 只改本仓库；磁盘仅约 350MB 空闲，禁止 release 构建、禁止 npm install（apps/web 已有依赖）、避免并行多个 cargo。
- 不改已通过测试的行为除非有失败证据；删除功能或弱化测试不是选项。
- 一切平台限制如实标注（Windows/Linux 采集与注入未在真机验证；Android 只能观看；iOS/Web 不作被控）。
- 遇到无法在本机验证的能力，写清“未验证 + 原因 + 替代验证方式”，不要伪造通过。
- 每轮先跑 git status 与 cargo test -p er-agent -p er-daemon 确认起点。

## 建议实施顺序

1. er-daemon 增加会话编排辅助：候选收集（er-net::candidate::gather）、创建/批准会话、交换候选、establish_host / establish_controller、把 SessionEvent 分派到 input/clipboard/files。
2. 写 er-hostd（配置：server_url、device_name、receive_dir、approve 策略、clipboard 权限、capture 参数）。
3. 写 er-control（登录凭据从 0600 secrets 读；参数 --device <id>）。
4. 双端集成测试（同机两个任务，候选用 127.0.0.1，验证直连路径；中继降级用例可选）。
5. 文档 + 提交。

## 完成定义（Ralph 可报告完成的条件）

验收 1-6 全部满足，且 cargo test --workspace 与 cargo run -p er-cli -- selftest 在最后一轮实测通过。


## 进度记录

- 轮次 1（2026-11-28）：搭出 crates/er-hostd、crates/er-control、er-daemon 的 node/duplex 模块与 tests/e2e_duplex.rs；
  编译通过（仅警告），但双端测试在 host 任务 25s 处超时（e2e_duplex.rs:482），未达验收 3。
  下一轮起点：定位 host 任务阻塞点（会话批准→候选交换→establish_host 哪一步未推进），再跑 e2e。

