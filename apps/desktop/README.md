# EasyRemote 桌面外壳

一个薄的原生窗口（WKWebView）套住 Web 控制台，外加菜单栏里的主机服务开关。
外壳本身不含产品逻辑：设备、会话、诊断全在控制台里，所以每个功能只有一份实现。

## 为什么不用 Electron / Tauri

- 不需要 Node 运行时、不需要打包器、不需要额外下载；
- 用系统 SDK 编译，几秒出包；
- 没有 WebView 之外的攻击面。

代价：只支持 macOS；Windows/Linux 外壳后续用同样的思路（WebView2 / GTK WebKit）补。

## 构建

```bash
./scripts/fetch_easytier.sh      # 可选：打包虚拟网络 core（20 MB）
./apps/desktop/build.sh          # 产出 apps/desktop/dist/EasyRemote.app
open apps/desktop/dist/EasyRemote.app
```

`build.sh` 会一起打包：

| 位置 | 内容 |
|---|---|
| `Contents/MacOS/EasyRemote` | 外壳（菜单、窗口、状态栏） |
| `Contents/Resources/bin/er-hostd` | 主机守护进程 |
| `Contents/Resources/bin/er-server` | 控制面（本机自建时用） |
| `Contents/Resources/bin/easytier-core` | 虚拟网络 core（若已 fetch） |
| `Contents/Resources/web/` | 构建好的控制台静态资源 |

需要 macOS 13+ 与命令行工具（`swiftc`）。`--debug` 参数可改用 debug 构建的二进制。

## 菜单栏

状态栏图标：

- `○` 主机服务未运行
- `●` 主机服务运行中

菜单项：

- 启动/停止主机服务
- 登录时启动（写入 `~/Library/LaunchAgents/com.easyremote.desktop.plist`）
- 显示窗口 / 退出

第一次点「启动主机服务」时会询问账号密码，写入
`~/Library/Application Support/EasyRemote/host.json`（0600）。守护进程退出时，
菜单栏图标会变回 `○`，并弹出它自己的日志末尾几行——不会静默失败。

## 它连到哪里

默认连 `http://127.0.0.1:8787`（本机控制面）。菜单 → 设置服务器地址…（⌘,）可改。

控制面必须把 `web_dir` 指向控制台目录，这样页面与 API 同源，WebSocket 直接连
`/api/v1/ws`，不需要 CORS 也不需要第二个端口。

## 实测（本机）

- 打开 App → 控制面日志出现 `GET /`、JS、CSS 请求；
- 菜单栏自动启动主机服务 → `er-hostd` 以 bundle 内二进制运行，
  账号下出现设备 `app-host`。

## 未做

- 代码签名与公证（需开发者证书，见 `docs/operations/deployment.md`）；
- 打包成 .dmg 安装器；
- 权限引导页（屏幕录制/辅助功能目前由 `easyremote doctor` 报告）；
- Windows/Linux 外壳。

## 权限引导

macOS 的两项授权是按**应用**授予的，终端里有权限不代表这个 .app 有。首次启动时，
如果缺少授权，会自动弹出「权限检查」窗口：

```
缺少「屏幕录制」与「辅助功能」：画面和操作都不可用
  屏幕录制  ⚠️        [打开设置]
  辅助功能  ⚠️        [打开设置]
  授权后无需重启应用，回到这里即可看到变化。   [重新检查]
```

- 「打开设置」会调用系统 API 触发一次系统提示，并直接跳到对应的隐私面板；
- 窗口开着时每 1.5 秒复查一次，用户在系统设置里打开开关后回来就能看到 ✅；
- 菜单栏与 App 菜单里都有「检查权限…」，随时可以再打开。

没有权限时应用仍能运行：看不到画面（屏幕录制）或不能操作（辅助功能）会在会话里
表现为具体的 ER 错误码，而不是无声失败。

实测（本机）：窗口标题为「权限检查」，两项均正确显示 ⚠️——因为 TCC 授权是
按 bundle 授予的，终端/独立小程序的授权不会传递给这个未签名的 .app。


## 安装（macOS，未签名版本）

```bash
./scripts/fetch_easytier.sh      # 可选：虚拟网络 core
./scripts/make_dmg.sh            # 产出 dist/EasyRemote-0.1.0.dmg（15 MB）
```

dmg 里包含 App、Applications 快捷方式和《安装说明.txt》。安装步骤：

1. 把 `EasyRemote.app` 拖进「应用程序」；
2. 首次打开若提示「无法验证开发者」（当前未签名），右键点 App → 打开 → 再点「打开」，
   或执行 `xattr -dr com.apple.quarantine /Applications/EasyRemote.app`；
3. 首次启动会弹「权限检查」，按提示打开屏幕录制与辅助功能；
4. 菜单栏 `○` → 启动主机服务，输入账号，这台机器就上线了。

实测：从 dmg 复制出的 App 在写入 quarantine 属性后，用上面的命令清除即可正常启动。

> 未签名版本只适合内部试用。对外分发必须用开发者证书签名并公证，
> 否则用户每次安装都要手工绕过 Gatekeeper。

