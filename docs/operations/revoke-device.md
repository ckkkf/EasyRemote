# 撤销一台设备：到底发生了什么，以及没发生什么

> 这篇是**操作手册 + 真相说明**。撤销是一个安全动作，所以必须说清每一步在代码里做了什么、
> 以及**哪些你以为会发生的事其实不会发生**。后者写在 §3，先看那一节再决定怎么处置。

## 1. 怎么撤

```bash
# 用户域（只能撤自己的设备）
curl -X POST https://<server>/api/v1/devices/<device_id>/revoke \
  -H "authorization: Bearer <user token>"

# 运营域（止血用，可撤任意设备）
curl -X POST https://<server>/api/v1/admin/devices/<device_id>/revoke \
  -H "authorization: Bearer <ad1. token>"
```

两个入口都会写一条审计：`device.revoke`（用户域）或 `admin.device.revoke`（运营域）。
运营域那条还要求 `admin.login` 先行——审计里能串出「谁在什么时候撤的」。

## 2. 撤销**确实**做了这些

按 `crates/er-server/src/routes/devices.rs::revoke` 的执行顺序：

| # | 动作 | 代码位置 |
|---|---|---|
| 1 | `devices.revoked = true` | `db::revoke_device` |
| 2 | 如果在线，推 `Kicked` 信令（对方立刻断开 WS） | `state.hub.send(...)` |
| 3 | 从本副本的连接表里摘掉 | `state.hub.unregister` |
| 4 | presence 置为离线 | `state.mark_presence(..., false)` |
| 5 | 删掉该设备所有连接 PIN | `db::delete_device_pins` |
| 6 | 删掉该设备名下未过期的配对码 | `db::delete_pairings_for_device` |
| 7 | 往「待移出虚拟网」队列里记一笔 | `redis_keys::network_pending_removal` |

**第 2 步很重要**：在线设备会在几秒内收到 `Kicked`，它的 WS 断开，后续所有请求都因为
`devices.revoked = true` 被拒。**这是唯一「立即生效」的一环。**

## 3. 撤销**没有**做这些（务必看）

### 3.1 没有把它踢出虚拟网（G37）

第 7 步只是**标记**。vendored 的 EasyTier 没有「按 peer 移除」的能力
（`NetworkConfig` 里没有 ACL 字段，FFI 只导出 start/stop/retain/delete/list/call_json_rpc）。

**后果**：被撤销的设备**仍然在这个账号的虚拟网里**，仍然能直连其它设备的虚拟 IP。
它进不了我们的服务端（令牌被拒），但**网络层是通的**。

**补偿动作**（二选一）：

1. **轮换网络密钥**——`POST /api/v1/networks/rotate`。被撤销的设备拿不到新密钥就回不来，
   代价是**其它设备全部要重新入网**。设备少的时候推荐。
2. 给 EasyTier 打补丁加 ACL（见 G37 的两条路）。

### 3.2 没有吊销 Sunshine 的客户端证书（G41）

配对成功后，Sunshine 把客户端证书存在**被控机本地**。撤销时我们删的是 `pairings` 表里的配对码，
**不是那张证书**——全仓没有任何 `unpair` / `revoke_cert` 路径。

**后果**：被撤销的主控端**仍能直连该主机的 Sunshine 端口**（默认 47989/48010），
完全不经过我们的服务端。如果它还拿着 Sunshine 的配对证书，画面和输入都是通的。

**补偿动作**：让被控端的用户打开 Sunshine Web UI（`https://127.0.0.1:47990`）→ PIN →
在客户端列表里删掉那一项。**这是目前唯一的办法。**

### 3.3 没有断开已经建立的串流

撤销影响的是「我们的控制面」与「下一次连接」。**一条已经在跑的 GameStream 会话**
走的是主控端与被控端之间的直连/中继，控制面撤销不会打断它。

**补偿动作**：被控端用「一键暂停被控」或直接关掉 Sunshine 进程。

## 4. 处置清单

设备丢了 / 怀疑被冒用，按这个顺序做：

1. **撤销**（§1）——挡住控制面，踢掉 WS。
2. **轮换网络密钥**——把它挡在虚拟网外（§3.1）。
3. **让被控端用户在 Sunshine 里删掉那个客户端**（§3.2）。
4. **查审计**：`GET /api/v1/audit`（用户域）或 `/api/v1/admin/audit`（运营域），
   过滤 `action=device.revoke` 看是谁撤的；过滤 `session.create` 的 `detail` 里的 `policy=` 看有没有异常连接。

四步都做完，才算「这台设备进不来了」。**只做第 1 步是不够的。**

## 5. 缺口编号

| 编号 | 内容 |
|---|---|
| G37 | 没有组件消费「待移出虚拟网」队列；vendored EasyTier 无按 peer 移除能力 |
| G41 | 撤销不会吊销 Sunshine 客户端证书 |
