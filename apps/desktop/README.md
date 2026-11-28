# EasyRemote 桌面外壳

一个薄的原生窗口（WKWebView）套住 Web 控制台。外壳本身不含产品逻辑：
设备、会话、诊断全在控制台里，所以每个功能只有一份实现。

## 为什么不用 Electron / Tauri

- 不需要 Node 运行时、不需要打包器、不需要额外下载；
- 用系统 SDK 编译，2 秒出包，产物 96 KB；
- 没有 WebView 之外的攻击面。

代价：只支持 macOS；Windows/Linux 外壳后续用同样的思路（WebView2 / GTK WebKit）补。

## 构建

```bash
./apps/desktop/build.sh            # 产出 apps/desktop/dist/EasyRemote.app
open apps/desktop/dist/EasyRemote.app
```

需要 macOS 13+ 与命令行工具（`swiftc`）。

## 它连到哪里

默认连 `http://127.0.0.1:8787`（本机控制面）。菜单里可以改地址：

- 菜单 → 设置服务器地址…（⌘,）
- 视图 → 重新加载（⌘R）／在浏览器中打开（⌘B）

控制面必须把 `web_dir` 指向 `apps/web/dist`，这样页面与 API 同源，
WebSocket 直接连 `/api/v1/ws`，不需要 CORS 也不需要第二个端口。

```json
{ "bind": "127.0.0.1:8787", "web_dir": "apps/web/dist" }
```

## 连不上时

窗口会显示一个原生错误页，写明目标地址与错误原因，并提示启动命令，
而不是留一个白屏。

## 未做（后续）

- 托盘常驻与开机自启（`deploy/launchd` 模板已就绪，尚未接进外壳）；
- 代码签名与公证（需开发者证书，见 `docs/operations/deployment.md`）；
- 权限引导（屏幕录制/辅助功能）目前由 `easyremote doctor` 报告，未做成引导页。
