# EasyTier relay 部署（P5-T6）

两个地域各一个节点，承担**对称 NAT 下的转发**与打洞协调。自研 UDP 中继（`er-net::relay`）
是 legacy，默认关闭（P5-T7）。

## 部署步骤

1. 两个地域各准备一台有公网 UDP 的小机器（1 vCPU / 1 GB 足够，带宽按并发会话估）；
2. 从控制面 bootstrap 拿到该账号的 `network_name` / `network_secret`；
   **多账号不要混在同一个 relay 上**，按租户拆分部署；
3. 设置环境变量并启动：

   ```bash
   export ER_NETWORK_NAME=er-xxxx
   export ER_NETWORK_SECRET=xxxx
   export ER_PEER_RELAY=udp://relay-b.example.com:11010
   docker compose up -d
   ```

4. 验证：`ss -lun | grep 11010` 有监听；两台客户端互 ping 虚拟 IP。

## 监控

| 指标 | 采集方式 |
|---|---|
| 并发会话数 | EasyTier 日志 + 控制面 `er_ws_connections` 交叉验证 |
| 转发字节 / 丢包 | 宿主机 node-exporter 网络计数（每节点） |
| 直连率 | 控制面 `/metrics` 的 `er_sessions_path_total{kind}` |

## 容量与故障

- 单 relay 建议 ≤ 200 并发会话；超过就加节点并更新 `peers`；
- relay 挂掉时客户端回落直连（若 NAT 允许）或重连另一节点；
- **不要**在没有 ACL 的情况下把 relay 暴露给非本产品客户端。
