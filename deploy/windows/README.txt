EasyRemote for Windows 0.1.0
============================

安装
----
1. 解压本压缩包到任意目录；
2. 右键 install.ps1 → 使用 PowerShell 运行（或在 PowerShell 中执行
   powershell -ExecutionPolicy Bypass -File install.ps1）；
3. 安装到 %LOCALAPPDATA%\Programs\EasyRemote，并创建开始菜单与桌面快捷方式。

卸载：设置 → 应用 → EasyRemote → 卸载，或运行安装目录下的 uninstall.ps1。
配置与设备身份保存在 %APPDATA%\EasyRemote，卸载不会删除。

使用
----
双击桌面上的 EasyRemote，会看到一个菜单：

  1. 打开控制台        —— 用 Edge 应用模式打开 Web 控制台（无地址栏窗口）
  2. 启动主机服务      —— 让这台机器可以被别的设备控制；首次会生成配置模板
  3. 启动本地控制面    —— 在本机跑一个控制面（127.0.0.1:8787）
  4. 退出

主机服务第一次启动时会生成 %APPDATA%\EasyRemote\host.json 并用记事本打开，
请填写：
  email / password       —— EasyRemote 账号
  network_secret         —— 至少 8 位，同一账号下所有设备必须一致

控制台地址默认 http://127.0.0.1:8787；要连别的服务器，设置环境变量：
  set EASYREMOTE_SERVER=http://192.168.1.10:8787
或在控制台的「设置服务器地址」里修改。

包含内容
--------
  bin\er-hostd.exe     主机守护进程（被控端）
  bin\er-server.exe    控制面（可选，自建服务时用）
  bin\er-control.exe   命令行控制端（诊断与自动化用）
  bin\ffmpeg.exe       屏幕采集与编解码依赖
  web\                 控制台静态资源
  server.json          本地控制面的示例配置

注意
----
- 控制台需要 Edge 或 Chrome（WebCodecs 要求 Chrome/Edge 94 以上）；
- 屏幕采集依赖 ffmpeg 的 gdigrab，必须在已登录的交互式桌面会话中运行，
  RDP 断开或无人登录时采集会失败并记录 ER-5002；
- 本版本未签名，Windows SmartScreen 可能提示"未知发布者"，选择"仍要运行"。
- 中继/控制面端口：8787/tcp（API 与 WebSocket）、3479/udp（中继）。

命令行用法（可选）
------------------
  bin\er-server.exe --config server.json
  bin\er-hostd.exe  --config %APPDATA%\EasyRemote\host.json
  bin\er-control.exe --config controller.json connect --device <名称>
