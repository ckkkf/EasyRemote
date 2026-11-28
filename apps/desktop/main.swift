// EasyRemote desktop shell.
//
// A thin native window around the same web console the browser uses, plus a
// menu-bar item that starts and stops the host daemon. The shell deliberately
// contains no product logic: devices, sessions and diagnostics live in the
// console, so each feature has exactly one implementation.
//
// Why not Electron/Tauri: no bundler, no Node runtime, no extra download; it
// compiles against the system SDK and the whole app stays small.

import Cocoa
import WebKit
import ApplicationServices
import CoreGraphics

let defaultServer = "http://127.0.0.1:8787"
let serverDefaultsKey = "EasyRemoteServerURL"
let autoStartKey = "EasyRemoteAutoStartHost"

final class AppDelegate: NSObject, NSApplicationDelegate, WKNavigationDelegate {
    private var window: NSWindow!
    private var webView: WKWebView!
    private var statusItem: NSStatusItem!
    private var hostProcess: Process?
    private var hostLog = ""
    private var startItem: NSMenuItem!
    private var autoStartItem: NSMenuItem!
    private var permissionsWindow: PermissionsWindowController?

    private var serverURL: String {
        get { UserDefaults.standard.string(forKey: serverDefaultsKey) ?? defaultServer }
        set { UserDefaults.standard.set(newValue, forKey: serverDefaultsKey) }
    }

    private var hostConfigPath: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("EasyRemote", isDirectory: true)
        try? FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        return base.appendingPathComponent("host.json")
    }

    private var bundledBinaries: URL {
        Bundle.main.bundleURL.appendingPathComponent("Contents/Resources/bin", isDirectory: true)
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        buildMenu()
        buildStatusItem()
        buildWindow()
        loadConsole()
        // First launch: tell the user what macOS still has to grant, instead of
        // letting them discover a black screen later.
        if !currentPermissions().allGranted
            && !UserDefaults.standard.bool(forKey: "EasyRemotePermissionPrompted") {
            UserDefaults.standard.set(true, forKey: "EasyRemotePermissionPrompted")
            showPermissions()
        }
        if UserDefaults.standard.bool(forKey: autoStartKey) {
            startHost()
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationWillTerminate(_ notification: Notification) {
        stopHost()
    }

    // MARK: - Window

    private func buildWindow() {
        let frame = NSRect(x: 0, y: 0, width: 1180, height: 780)
        window = NSWindow(
            contentRect: frame,
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        window.title = "EasyRemote"
        window.titlebarAppearsTransparent = true
        window.minSize = NSSize(width: 900, height: 600)
        window.center()
        window.isReleasedWhenClosed = false

        let configuration = WKWebViewConfiguration()
        configuration.preferences.setValue(true, forKey: "developerExtrasEnabled")
        webView = WKWebView(frame: frame, configuration: configuration)
        webView.navigationDelegate = self
        webView.setValue(false, forKey: "drawsBackground")
        webView.allowsBackForwardNavigationGestures = false

        window.contentView = webView
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    // MARK: - Status item

    private func buildStatusItem() {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        statusItem.button?.title = "○"
        statusItem.button?.toolTip = "EasyRemote 主机服务未运行"

        let menu = NSMenu()
        startItem = NSMenuItem(title: "启动主机服务", action: #selector(toggleHost), keyEquivalent: "")
        startItem.target = self
        menu.addItem(startItem)

        autoStartItem = NSMenuItem(title: "登录时启动", action: #selector(toggleAutoStart), keyEquivalent: "")
        autoStartItem.target = self
        autoStartItem.state = UserDefaults.standard.bool(forKey: autoStartKey) ? .on : .off
        menu.addItem(autoStartItem)

        menu.addItem(.separator())
        let permsItem = NSMenuItem(title: "检查权限…", action: #selector(showPermissions), keyEquivalent: "")
        permsItem.target = self
        menu.addItem(permsItem)

        let showItem = NSMenuItem(title: "显示窗口", action: #selector(showWindow), keyEquivalent: "")
        showItem.target = self
        menu.addItem(showItem)

        let quitItem = NSMenuItem(title: "退出", action: #selector(quit), keyEquivalent: "q")
        quitItem.target = self
        menu.addItem(quitItem)

        statusItem.menu = menu
    }

    private func updateStatus() {
        let running = hostProcess?.isRunning ?? false
        statusItem.button?.title = running ? "●" : "○"
        statusItem.button?.toolTip = running ? "EasyRemote 主机服务运行中" : "EasyRemote 主机服务未运行"
        startItem?.title = running ? "停止主机服务" : "启动主机服务"
    }

    // MARK: - Host daemon

    @objc private func toggleHost() {
        if hostProcess?.isRunning == true {
            stopHost()
        } else {
            startHost()
        }
    }

    private func startHost() {
        guard hostProcess?.isRunning != true else { return }
        let binary = bundledBinaries.appendingPathComponent("er-hostd")
        guard FileManager.default.isExecutableFile(atPath: binary.path) else {
            presentError("应用包内缺少 er-hostd", detail: "请用 apps/desktop/build.sh 重新打包。")
            return
        }
        ensureHostConfig()
        if !hasCredentials() {
            guard promptCredentials() else { return }
        }

        let process = Process()
        process.executableURL = binary
        process.arguments = ["--config", hostConfigPath.path]
        var environment = ProcessInfo.processInfo.environment
        environment["RUST_LOG"] = environment["RUST_LOG"] ?? "info"
        // The bundled sidecar sits next to the daemon; tell the daemon where to
        // look so it works no matter what the current directory is.
        environment["EASYREMOTE_EASYTIER_CORE"] = bundledBinaries
            .appendingPathComponent("easytier-core").path
        process.environment = environment

        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = pipe
        pipe.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            guard !data.isEmpty, let text = String(data: data, encoding: .utf8) else { return }
            DispatchQueue.main.async {
                self?.hostLog.append(text)
                if let log = self?.hostLog, log.count > 20_000 {
                    self?.hostLog = String(log.suffix(10_000))
                }
            }
        }
        process.terminationHandler = { [weak self] finished in
            DispatchQueue.main.async {
                guard let self else { return }
                self.hostProcess = nil
                self.updateStatus()
                // A daemon that dies immediately is almost always a configuration
                // problem (no credentials, unreachable control plane). Say so with
                // its own log tail instead of silently flipping the dot back to ○.
                if finished.terminationStatus != 0 {
                    let tail = self.hostLog
                        .split(separator: "\n")
                        .suffix(6)
                        .joined(separator: "\n")
                    self.presentError(
                        "主机服务已退出（状态 \(finished.terminationStatus)）",
                        detail: tail.isEmpty ? "没有输出；检查控制面地址与账号。" : tail
                    )
                }
            }
        }

        do {
            try process.run()
            hostProcess = process
            updateStatus()
        } catch {
            presentError("无法启动主机服务", detail: error.localizedDescription)
        }
    }

    private func stopHost() {
        guard let process = hostProcess, process.isRunning else { return }
        process.terminate()
        hostProcess = nil
        updateStatus()
    }

    /// Whether the host configuration already carries an account.
    private func hasCredentials() -> Bool {
        guard let data = try? Data(contentsOf: hostConfigPath),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return false }
        let email = (object["email"] as? String) ?? ""
        let password = (object["password"] as? String) ?? ""
        return !email.isEmpty && !password.isEmpty
    }

    /// Ask for the account the host daemon should enrol with, and persist it.
    ///
    /// The file is written 0600 because it holds the password; a signed release
    /// should move this into the Keychain (see ADR-0006).
    private func promptCredentials() -> Bool {
        let alert = NSAlert()
        alert.messageText = "主机服务需要账号"
        alert.informativeText = "用 EasyRemote 账号登录后，这台机器才能被你的其他设备连接。"
        alert.addButton(withTitle: "保存并启动")
        alert.addButton(withTitle: "取消")

        let container = NSView(frame: NSRect(x: 0, y: 0, width: 360, height: 56))
        let emailField = NSTextField(frame: NSRect(x: 0, y: 30, width: 360, height: 24))
        emailField.placeholderString = "邮箱"
        let passwordField = NSSecureTextField(frame: NSRect(x: 0, y: 0, width: 360, height: 24))
        passwordField.placeholderString = "密码"
        container.addSubview(emailField)
        container.addSubview(passwordField)
        alert.accessoryView = container
        alert.window.initialFirstResponder = emailField

        guard alert.runModal() == .alertFirstButtonReturn else { return false }
        let email = emailField.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        let password = passwordField.stringValue
        guard !email.isEmpty, !password.isEmpty else { return false }

        var object: [String: Any] = [:]
        if let data = try? Data(contentsOf: hostConfigPath),
           let existing = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            object = existing
        }
        object["email"] = email
        object["password"] = password
        if let data = try? JSONSerialization.data(withJSONObject: object, options: [.prettyPrinted]) {
            try? data.write(to: hostConfigPath)
            try? FileManager.default.setAttributes(
                [.posixPermissions: 0o600], ofItemAtPath: hostConfigPath.path)
        }
        return true
    }

    /// Write a default host configuration on first run.
    private func ensureHostConfig() {
        let path = hostConfigPath
        if FileManager.default.fileExists(atPath: path.path) { return }
        let secret = UUID().uuidString.replacingOccurrences(of: "-", with: "")
        let config: [String: Any] = [
            "server_url": serverURL,
            "email": "",
            "password": "",
            "device_name": Host.current().localizedName ?? "EasyRemote Host",
            "data_dir": path.deletingLastPathComponent().appendingPathComponent("host-data").path,
            "receive_dir": FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask)[0]
                .appendingPathComponent("EasyRemote").path,
            "sidecar_enabled": true,
            "sidecar": [
                "network_name": "easyremote",
                "network_secret": String(secret.prefix(24)),
                "reuse_existing": true,
            ],
        ]
        if let data = try? JSONSerialization.data(withJSONObject: config, options: [.prettyPrinted]) {
            try? data.write(to: path)
        }
    }

    @objc private func toggleAutoStart() {
        let enabled = !UserDefaults.standard.bool(forKey: autoStartKey)
        UserDefaults.standard.set(enabled, forKey: autoStartKey)
        autoStartItem.state = enabled ? .on : .off
        updateLaunchAgent(enabled: enabled)
    }

    /// A LaunchAgent is used instead of SMAppService because it works for an
    /// unsigned development build; a signed release can switch to SMAppService.
    private func updateLaunchAgent(enabled: Bool) {
        let dir = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/LaunchAgents")
        let plist = dir.appendingPathComponent("com.easyremote.desktop.plist")
        if !enabled {
            try? FileManager.default.removeItem(at: plist)
            return
        }
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let content: [String: Any] = [
            "Label": "com.easyremote.desktop",
            "ProgramArguments": ["/usr/bin/open", "-a", Bundle.main.bundlePath],
            "RunAtLoad": true,
        ]
        if let data = try? PropertyListSerialization.data(fromPropertyList: content, format: .xml, options: 0) {
            try? data.write(to: plist)
        }
    }

    @objc private func showPermissions() {
        if permissionsWindow == nil {
            permissionsWindow = PermissionsWindowController()
        }
        permissionsWindow?.showWindow(nil)
        permissionsWindow?.window?.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    @objc private func showWindow() {
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    // MARK: - Loading

    private func loadConsole() {
        guard let url = URL(string: serverURL) else {
            showError("服务器地址无效：\(serverURL)", detail: "请在菜单中重新设置地址，例如 \(defaultServer)")
            return
        }
        window.title = "EasyRemote — \(url.host ?? serverURL)"
        webView.load(URLRequest(url: url))
    }

    private func showError(_ message: String, detail: String) {
        let html = """
        <!doctype html><html><head><meta charset="utf-8"><style>
        :root { color-scheme: dark; }
        body { margin:0; height:100vh; display:flex; align-items:center; justify-content:center;
               background:#0b0d12; color:#e6e8ee;
               font: 15px/1.6 -apple-system, "PingFang SC", sans-serif; }
        .card { max-width: 560px; padding: 32px 36px; border-radius: 16px;
                background: #141821; border: 1px solid #232838; }
        h1 { font-size: 18px; margin: 0 0 12px; font-weight: 600; }
        p { margin: 0 0 10px; color: #9aa3b2; }
        code { background:#1c2130; padding:2px 6px; border-radius:6px; color:#8ab4ff; }
        </style></head><body><div class="card">
        <h1>无法连接控制面</h1>
        <p>\(message)</p>
        <p>\(detail)</p>
        <p>菜单栏的 ○ 图标可以启动本机主机服务；也可以指向一台已部署的控制面。</p>
        <p>命令行：<code>easyremote-server --config server.json</code></p>
        </div></body></html>
        """
        webView.loadHTMLString(html, baseURL: nil)
    }

    private func presentError(_ message: String, detail: String) {
        let alert = NSAlert()
        alert.messageText = message
        alert.informativeText = detail
        alert.alertStyle = .warning
        alert.runModal()
    }

    // MARK: - Navigation delegate

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        let nsError = error as NSError
        if [-1009, -1004, -1001].contains(nsError.code) {
            showError("目标：\(serverURL)", detail: "错误：\(nsError.localizedDescription)")
        }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        if let title = webView.title, !title.isEmpty, title != "EasyRemote" {
            window.title = title
        }
    }

    // MARK: - Menu

    private func buildMenu() {
        let mainMenu = NSMenu()

        let appMenuItem = NSMenuItem()
        let appMenu = NSMenu()
        appMenu.addItem(withTitle: "关于 EasyRemote", action: #selector(showAbout), keyEquivalent: "")
        appMenu.addItem(.separator())
        appMenu.addItem(withTitle: "设置服务器地址…", action: #selector(showSettings), keyEquivalent: ",")
        appMenu.addItem(withTitle: "检查权限…", action: #selector(showPermissions), keyEquivalent: "")
        appMenu.addItem(.separator())
        appMenu.addItem(withTitle: "退出 EasyRemote", action: #selector(quit), keyEquivalent: "q")
        for item in appMenu.items where item.action != nil {
            item.target = self
        }
        appMenuItem.submenu = appMenu
        mainMenu.addItem(appMenuItem)

        let viewMenuItem = NSMenuItem()
        let viewMenu = NSMenu(title: "视图")
        viewMenu.addItem(withTitle: "重新加载", action: #selector(reload), keyEquivalent: "r")
        viewMenu.addItem(withTitle: "在浏览器中打开", action: #selector(openInBrowser), keyEquivalent: "b")
        viewMenu.addItem(.separator())
        viewMenu.addItem(withTitle: "实际大小", action: #selector(zoomReset), keyEquivalent: "0")
        viewMenu.addItem(withTitle: "放大", action: #selector(zoomIn), keyEquivalent: "+")
        viewMenu.addItem(withTitle: "缩小", action: #selector(zoomOut), keyEquivalent: "-")
        for item in viewMenu.items where item.action != nil {
            item.target = self
        }
        viewMenuItem.submenu = viewMenu
        mainMenu.addItem(viewMenuItem)

        NSApp.mainMenu = mainMenu
    }

    @objc private func showAbout() {
        NSApp.orderFrontStandardAboutPanel(options: [
            .applicationName: "EasyRemote",
            .applicationVersion: "0.1.0",
            .credits: NSAttributedString(string: "远程桌面与游戏串流"),
        ])
    }

    @objc private func showSettings() {
        let alert = NSAlert()
        alert.messageText = "控制面地址"
        alert.informativeText = "输入 EasyRemote 控制面的地址。默认是本机：\(defaultServer)"
        alert.addButton(withTitle: "保存并连接")
        alert.addButton(withTitle: "取消")

        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 360, height: 24))
        field.stringValue = serverURL
        field.placeholderString = defaultServer
        alert.accessoryView = field
        alert.window.initialFirstResponder = field

        if alert.runModal() == .alertFirstButtonReturn {
            let value = field.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
            if !value.isEmpty {
                serverURL = value
                loadConsole()
            }
        }
    }

    @objc private func reload() {
        if webView.url == nil {
            loadConsole()
        } else {
            webView.reload()
        }
    }

    @objc private func openInBrowser() {
        if let url = URL(string: serverURL) {
            NSWorkspace.shared.open(url)
        }
    }

    @objc private func zoomReset() { webView.pageZoom = 1.0 }
    @objc private func zoomIn() { webView.pageZoom = min(2.0, webView.pageZoom + 0.1) }
    @objc private func zoomOut() { webView.pageZoom = max(0.5, webView.pageZoom - 0.1) }
    @objc private func quit() { NSApp.terminate(nil) }
}


// MARK: - Permissions onboarding

/// The two macOS grants EasyRemote cannot work without.
///
/// Screen Recording is required to capture the display; Accessibility is
/// required to inject input. Neither can be granted programmatically: the user
/// has to flip a switch in System Settings, so the job here is to say exactly
/// what is missing and take them straight to the right pane.
struct PermissionStatus {
    var screenRecording: Bool
    var accessibility: Bool

    var allGranted: Bool { screenRecording && accessibility }

    var summary: String {
        switch (screenRecording, accessibility) {
        case (true, true): return "屏幕录制与辅助功能均已授权"
        case (true, false): return "缺少「辅助功能」：可以看画面，但不能操作被控端"
        case (false, true): return "缺少「屏幕录制」：可以操作，但看不到画面"
        case (false, false): return "缺少「屏幕录制」与「辅助功能」：画面和操作都不可用"
        }
    }
}

func currentPermissions() -> PermissionStatus {
    PermissionStatus(
        screenRecording: CGPreflightScreenCaptureAccess(),
        accessibility: AXIsProcessTrusted()
    )
}

/// Ask the system to show its own prompt (it only appears once per app run).
func requestScreenRecording() {
    _ = CGRequestScreenCaptureAccess()
}

func requestAccessibility() {
    let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true]
    _ = AXIsProcessTrustedWithOptions(options as CFDictionary)
}

func openPrivacyPane(_ anchor: String) {
    if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(anchor)") {
        NSWorkspace.shared.open(url)
    }
}

final class PermissionsWindowController: NSWindowController {
    private let statusLabel = NSTextField(labelWithString: "")
    private let screenLabel = NSTextField(labelWithString: "")
    private let accessibilityLabel = NSTextField(labelWithString: "")
    private let screenButton = NSButton(title: "打开设置", target: nil, action: nil)
    private let accessibilityButton = NSButton(title: "打开设置", target: nil, action: nil)
    private var refreshTimer: Timer?

    convenience init() {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 480, height: 260),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        window.title = "权限检查"
        window.center()
        self.init(window: window)
        buildUI()
        refresh()
        // Re-check while the window is open: the user is flipping switches in
        // System Settings right now and should see the tick appear.
        refreshTimer = Timer.scheduledTimer(withTimeInterval: 1.5, repeats: true) { [weak self] _ in
            self?.refresh()
        }
    }

    deinit { refreshTimer?.invalidate() }

    private func buildUI() {
        guard let content = window?.contentView else { return }
        statusLabel.frame = NSRect(x: 24, y: 200, width: 432, height: 40)
        statusLabel.font = NSFont.systemFont(ofSize: 13)
        statusLabel.textColor = .secondaryLabelColor
        statusLabel.lineBreakMode = .byWordWrapping
        statusLabel.maximumNumberOfLines = 2
        content.addSubview(statusLabel)

        for (index, pair) in [
            (screenLabel, screenButton), (accessibilityLabel, accessibilityButton),
        ].enumerated() {
            let y = 140 - index * 56
            pair.0.frame = NSRect(x: 24, y: y + 8, width: 300, height: 22)
            pair.0.font = NSFont.systemFont(ofSize: 14)
            pair.1.frame = NSRect(x: 340, y: y, width: 116, height: 30)
            pair.1.bezelStyle = .rounded
            content.addSubview(pair.0)
            content.addSubview(pair.1)
        }
        screenButton.target = self
        screenButton.action = #selector(openScreenSettings)
        accessibilityButton.target = self
        accessibilityButton.action = #selector(openAccessibilitySettings)

        let refreshButton = NSButton(title: "重新检查", target: self, action: #selector(refreshNow))
        refreshButton.frame = NSRect(x: 340, y: 20, width: 116, height: 32)
        refreshButton.bezelStyle = .rounded
        content.addSubview(refreshButton)

        let hint = NSTextField(labelWithString: "授权后无需重启应用，回到这里即可看到变化。")
        hint.frame = NSRect(x: 24, y: 24, width: 300, height: 20)
        hint.font = NSFont.systemFont(ofSize: 11)
        hint.textColor = .tertiaryLabelColor
        content.addSubview(hint)
    }

    func refresh() {
        let status = currentPermissions()
        statusLabel.stringValue = status.summary
        screenLabel.stringValue = status.screenRecording ? "屏幕录制  ✅" : "屏幕录制  ⚠️"
        accessibilityLabel.stringValue = status.accessibility ? "辅助功能  ✅" : "辅助功能  ⚠️"
        screenButton.isEnabled = !status.screenRecording
        accessibilityButton.isEnabled = !status.accessibility
        if status.allGranted {
            statusLabel.textColor = .systemGreen
        } else {
            statusLabel.textColor = .secondaryLabelColor
        }
    }

    @objc private func refreshNow() { refresh() }

    @objc private func openScreenSettings() {
        requestScreenRecording()
        openPrivacyPane("Privacy_ScreenCapture")
    }

    @objc private func openAccessibilitySettings() {
        requestAccessibility()
        openPrivacyPane("Privacy_Accessibility")
    }
}

let application = NSApplication.shared
let delegate = AppDelegate()
application.delegate = delegate
application.setActivationPolicy(.regular)
application.run()
