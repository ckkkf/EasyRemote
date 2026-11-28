# EasyRemote for Android

一个 WebView 外壳，套住和其他平台完全相同的 Web 控制台。设备、会话、文件、诊断都在控制台里，
所以每个功能只有一份实现；外壳只负责 Android 才能提供的东西。

## 构建（不需要 Gradle）

```bash
./apps/android/build.sh            # 产出 apps/android/dist/EasyRemote.apk
```

流水线是 `aapt2 → javac → d8 → zipalign → apksigner`，只需要 Android SDK 与 JDK，
几秒钟出包（APK 约 12 KB）。首次构建会自动生成一个 debug keystore。

环境变量可覆盖：`ANDROID_SDK_ROOT`、`BUILD_TOOLS`、`ANDROID_PLATFORM`。

## 安装与指定服务器

```bash
adb install -r apps/android/dist/EasyRemote.apk
adb shell am start -n com.easyremote.app/.MainActivity -e server http://10.0.2.2:8787
```

- `-e server <url>` 会把地址写进 SharedPreferences，下次冷启动继续用；
- 不带参数时默认 `http://127.0.0.1:8787`，首次启动会弹框让你填；
- 菜单键随时可改地址；返回键两秒内按两次才退出，避免误关正在进行的会话。

## 控制功能

| 功能 | 说明 |
|---|---|
| 画面 | WebCodecs 解码到 canvas（需要 WebView 94+） |
| 触控板模式 | 默认在触屏上开启：拖动移动光标、轻点左键、长按右键 |
| 绝对模式 | 点哪指哪，适合看文档/点按钮 |
| 双指滚动 | 两指上下拖动 = 滚轮 |
| 软键盘 | 工具条「键盘」按钮唤起，输入以 Text 事件发往主机，退格/回车映射为 HID |
| 全屏 | 沉浸式，状态栏与导航栏自动隐藏，屏幕常亮 |

## 已验证 / 未验证

- **已验证**（Android 11 模拟器，WebView 91）：APK 安装、启动、从控制面加载控制台
  （`GET /` + JS + CSS 均命中服务端），进程稳定无崩溃。
- **未验证**：真机上的画面解码与触控注入。
  该模拟器镜像的 WebView 是 91，**不支持 WebCodecs**，因此画布会显示"此浏览器不支持 WebCodecs"，
  而不会假装有画面。真机请确认 WebView ≥ 94（Chrome 94 起提供 WebCodecs）。
- 未做：文件选择器上传、后台保活、前台服务通知、Play 商店打包与签名。

## 为什么是 WebView 而不是原生解码

原生 MediaCodec 解码 + SurfaceView 渲染能拿到更低延迟，但需要重写整条媒体链路
（协议、密钥、抖动缓冲），而控制台已经有完整实现。先用 WebView 打通端到端，
把原生解码作为后续性能优化项——这也是 ADR-0005 里"先适配、后替换"的同一思路。
