# 两机跨网联调手册（P11-T1）

> 目标：两台机器（主控 + 被控，不同网络）把链路跑通，并把每一步的证据归档。
> 脚本：`scripts/e2e-two-hosts.sh`（自动跑接口部分，人工判定项写进 `summary.txt`）。

## 一、准备

| 项 | 主控端 | 被控端 |
|---|---|---|
| 账号 | 同一个 | 同一个 |
| 客户端 | EasyRemote 客户端 | EasyRemote 客户端（被控模式） |
| 权限 | — | macOS：屏幕录制 + 辅助功能；Windows：允许远程 |
| 网络 | 任意（含 NAT 后） | 任意（含 NAT 后） |

两端都要能访问控制面（`BASE`），且都能出网做 STUN。

## 二、跑法

```bash
# 在主控端
BASE=https://api.example.com \
TOKEN=<登录后拿到的 access token> \
TARGET=<被控端设备 id> \
./scripts/e2e-two-hosts.sh
```

脚本会依次：bootstrap → 建会话 → 等放行 → 取建连参数 → 取数据通道令牌 → 归档。

## 三、人工判定项（脚本填不了）

跑完后编辑 `$OUT/summary.txt`：

| 项 | 怎么判定 | 记录 |
|---|---|---|
| 虚拟网 IP | 两端 `ifconfig`/`ipconfig` 看 EasyTier 网卡 | 例：10.144.37.2 / 10.144.37.9 |
| 直连还是 relay | 看会话的 `path_kind`（`/api/v1/sessions/:id` 返回） | `direct` / `relay` |
| 出画面 | 客户端首帧出现，不是黑屏 | 秒数 |
| 输入生效 | 远端点一下鼠标，看光标/点击是否响应 | 是/否 |
| 文件传输 | 传一个 100 MB 文件，校验 SHA-256 | 秒数 + 校验结果 |
| 剪贴板 | 一端复制文本，另一端粘贴 | 双向是否都通 |

## 四、失败时按这个顺序查

1. **会话建不起来** → `/api/v1/sessions` 的错误码；403 多是策略或版本门禁。
2. **建连参数取不到** → 是不是已经被取过（一次性）。
3. **两端入网但 ping 不通** → 虚拟网 IP 是否同网段、EasyTier 是否都拿到配置。
4. **能 ping 通但没画面** → 被控端权限（`er-sunshine::permissions`）、Sunshine 进程是否活着。
5. **有画面但输入不动** → 辅助功能权限；Windows 上还要看 UIPI（管理员窗口收不到普通进程的输入）。

## 五、归档要求

`$OUT/` 里应有：`run.log`、`01-bootstrap.json`、`02-session.json`、`04-connect.json`、`05-data-token.json`、`summary.txt`。
**令牌与密钥字段在归档前要打码**（`jq 'del(.token, .signing_key, .secret)'`）。

## 六、状态

脚本与手册已就绪；**实测记录待两台真机**——本仓库当前没有可用的第二台机器，所以这里没有数据，也不编数据。
