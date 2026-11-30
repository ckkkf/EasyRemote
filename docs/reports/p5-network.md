# P5 网络实测记录

> 状态：**待实测**（需要三台真机 / 两种网络环境）。
> 脚本：`scripts/net-probe.sh <virtual-ip> <次数> <会话 id>`，输出 JSON Lines。
> 直连率：控制面 `/metrics` 的 `er_sessions_path_total{kind="direct|relay"}`。

## 场景 1：同城 P2P（期望直连）

| 项 | 值 |
|---|---|
| 两台机器 | 待填（城市 / 运营商 / NAT 类型） |
| 虚拟 IP | 待填 |
| 首包耗时 | 待填（ms，10 次 P95） |
| RTT 中位数 / P95 | 待填 / 待填 |
| 选路 | 期望 `direct` |
| 采样 | 待贴 `net-probe.sh` 输出 |

## 场景 2：对称 NAT（期望强制 relay）

| 项 | 值 |
|---|---|
| 两台机器 | 待填 |
| relay 节点 | 待填（地域） |
| 首包耗时 | 待填 |
| RTT 中位数 / P95 | 待填 / 待填 |
| 选路 | 期望 `relay` |
| 采样 | 待贴 |

## 场景 3：跨运营商

| 项 | 值 |
|---|---|
| 两台机器 | 待填（运营商 A / B） |
| 首包耗时 | 待填 |
| RTT 中位数 / P95 | 待填 / 待填 |
| 选路 | 待填（direct 或 relay，按实际） |
| 采样 | 待贴 |

## 结论（实测后填）

- 直连率：待填（direct / 总会话）
- 是否满足需求 §9（局域网首帧 ≤1.5s、跨城 P2P ≤3s、relay ≤5s）：待填
- 已知问题与后续动作：待填

## 复现步骤

1. 两台机器安装客户端并登录同一账号（自动入网，无需任何网络设置）；
2. 在被控端开启串流，主控端连接；
3. 连接成功后两端各上报一次选路：`POST /api/v1/sessions/:id/path {kind}`；
4. 在任一机器上跑 `scripts/net-probe.sh <对端虚拟 IP> 10 <会话 id>`；
5. 把 JSON Lines 与 `/metrics` 的 `er_sessions_path_total` 一起贴进本文档。
