# 用 Windows 远控这台 Mac

本文是**已实测通过**的完整步骤：Windows 作为控制端，Mac 作为被控端。
测试环境：Mac 与 Windows 在同一 EasyTier 虚拟网（`10.126.126.2` ↔ `10.126.126.3`，RTT ~24ms）。

## 0. 三个角色先分清

| 角色 | 跑什么 | 说明 |
|---|---|---|
| 控制面 | `er-server` | 只做登录、设备、会话协商；**放一台双方都能访问的机器上** |
| 被控端 | `er-hostd` | 跑在 Mac 上，采集屏幕、注入输入 |
| 控制端 | `er-control`（或浏览器控制台） | 跑在 Windows 上 |

控制面放哪台都行，只要双方能访问。本文放在 Mac 上（`0.0.0.0:8787`），Windows 通过虚拟网 IP 访问。

## 1. Mac 上启动控制面

```bash
# server.json 关键字段
{
  "bind": "0.0.0.0:8787",              # 必须 0.0.0.0，否则 Windows 连不上
  "db_path": "~/Library/Application Support/EasyRemote/easyremote.db",
  "relay_bind": "0.0.0.0:3479",
  "relay_endpoint": "10.126.126.2:3479",   # 你的 Mac 在虚拟网里的地址
  "web_dir": "apps/web/dist"           # 让浏览器控制台同源可用
}

cargo run -p er-server -- --config server.json
curl -s http://127.0.0.1:8787/api/v1/healthz
```

## 2. 注册账号

```bash
curl -X POST http://127.0.0.1:8787/api/v1/auth/register \
  -H 'content-type: application/json' \
  -d '{"email":"me@example.com","password":"换成你的密码","display_name":"Me"}'
```

## 3. Mac 上启动被控端

```json
// host.json
{
  "server_url": "http://127.0.0.1:8787",
  "email": "me@example.com",
  "password": "换成你的密码",
  "device_name": "ckkk-mac",
  "data_dir": "~/Library/Application Support/EasyRemote/host-data",
  "receive_dir": "~/Downloads/EasyRemote",
  "auto_approve": true,
  "capture_width": 1280, "capture_height": 720, "capture_fps": 20,
  "capture_source": "platform",
  "sidecar_enabled": true,
  "sidecar": { "network_secret": "至少8位且两台一致", "reuse_existing": true }
}
```

```bash
cargo run -p er-hostd -- --config host.json
# 期望日志：
#   host daemon ready device=dev_... name=ckkk-mac
#   media configuration capture=Platform size=1280x720@20
#   signalling connected
```

> **macOS 权限**：平台采集需要「屏幕录制」，输入注入需要「辅助功能」。
> 给终端（或 `er-hostd` 二进制）授权后重试；缺权限会看到 ER-5001 / ER-8001，
> 采集失败会自动降级到 synthetic 源并在日志里写明原因。

## 4. Windows 上连接

```json
// ctl.json
{
  "server_url": "http://10.126.126.2:8787",   // Mac 的虚拟网地址
  "email": "me@example.com",
  "password": "换成你的密码",
  "device_name": "win-ctl",
  "data_dir": "C:/EasyRemote/data",
  "receive_dir": "C:/EasyRemote/inbox",
  "session_secs": 20
}
```

```cmd
er-control.exe --config ctl.json connect --device ckkk-mac --expect-frames 10 --pointer 0.4,0.6
```

实测输出：

```
session ... established over direct P2P
video: 22 frames decoded at 1280x720 (97 received, 279883 bytes)
input: pointer moved to 0.400,0.600 (normalised, display 0)
stats: decoded=150 fps=10.7 kbps=191 rtt=32.34ms dropped=0 clipboard=1
```

也可以用浏览器：Windows 打开 `http://10.126.126.2:8787`，登录后点设备连接即可
（需要 Edge/Chrome 94+）。

## 5. 没有虚拟网怎么办

三种选择，按可靠性排序：

1. **EasyTier**（本文用的）：两台都装，用同一个 `network_name` / `network_secret`，
   打洞失败时自动走中继；
2. **同一局域网**：控制面 bind `0.0.0.0`，Windows 填 Mac 的局域网 IP；
3. **公网**：控制面部署在有公网 IP 的机器上（`deploy/docker-compose.yml`），
   两端都指向它；中继用同一台机器的 3479/udp。

## 6. 账号数据存在哪里

**账号、设备、会话全部存在控制面所在的机器上**，也就是上面 `db_path` 指向的 SQLite 文件。

```
users            账号：id / email / display_name / password_hash / created_at
devices          设备：id / user_id / 公钥 / 指纹 / token_hash / trusted / revoked
sessions         会话：发起方 / 目标方 / 状态 / 权限位 / 票据
refresh_tokens   刷新令牌（只存哈希，支持轮换与重放检测）
pairings         配对码（只存哈希）
candidates       候选地址（会话级，过期清理）
audit_log        审计：登录、设备变更、会话生命周期、中继分配
```

实测确认：

- 密码用 **Argon2id** 哈希存储（`$argon2id$v=19$m=19456,t=2,p=1$...`），
  库里搜不到明文密码；
- 设备令牌与刷新令牌只存 SHA-256 哈希，明文只在签发那一刻返回给设备；
- 设备本地保存的凭据（`identity.json`、`device.json`）权限是 `0600`，
  内容是本机私钥与设备令牌，不含密码。

所以：

- **自己跑控制面** → 账号数据完全在你自己机器上，不经过任何第三方；
- 用别人的控制面 → 账号数据在那个人的服务器上（密码仍是哈希，但邮箱等元数据可见）。

## 7. 收尾

测试完记得停掉进程，避免长期占用端口：

```bash
pkill -f 'er-hostd --config'   # 停被控端
pkill -f 'er-server --config'  # 停控制面
```
