# EasyRemote on Windows

Windows 侧的交付分两步，目前都还没有签名安装包：

## 1. 控制台（现在可用）

双击 `EasyRemote.cmd`：用 Edge 的应用模式打开控制台，得到一个无地址栏的窗口。
Edge 不存在时退回默认浏览器。

```cmd
set EASYREMOTE_SERVER=http://192.168.1.10:8787
EasyRemote.cmd
```

## 2. 主机服务（现在可用）

1. 把 `er-hostd.exe` 放到本目录的 `bin\` 下（`cargo build --release -p er-hostd`）；
2. 双击 `start-host.cmd`：首次运行会生成 `%APPDATA%\EasyRemote\host.json` 并用记事本打开，
   填好 email / password / network_secret 后再次运行；
3. 守护进程注册设备并等待会话。

## 为什么是 .cmd 而不是原生窗口

真正的 WinUI/WPF 窗口需要 .NET 桌面工作负载，或者一层 WebView2 包装。
当前方案用 Edge 的应用模式达到同样的观感，代码量几乎为零，且和 macOS 共用同一份控制台。
后续要补的是：托盘图标、开机自启、签名安装包（MSIX 或 Inno Setup）。

## 已验证 / 未验证

- 已验证（跨机器，macOS 控制 Windows）：真实屏幕采集、键鼠注入、1 MB 文件 sha256 一致、
  主机→控制端剪贴板文本同步；
- 未验证：托盘常驻、开机自启、安装包、多显示器与锁屏场景；
- 剪贴板控制端→主机方向此前只到引擎层，未拿到稳定的 OS 级回读。
