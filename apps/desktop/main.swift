// EasyRemote desktop shell.
//
// A thin native window around the same web console the browser uses. The shell
// deliberately contains no product logic: it owns the window, the menu, the
// server address and the error page. Everything else (devices, sessions,
// diagnostics) lives in the console, so there is exactly one implementation of
// each feature.
//
// Why not Electron/Tauri: this needs no bundler, no Node runtime and no extra
// download; it compiles against the system SDK in a couple of seconds and the
// resulting app is a few hundred kilobytes.

import Cocoa
import WebKit

let defaultServer = "http://127.0.0.1:8787"
let serverDefaultsKey = "EasyRemoteServerURL"

final class AppDelegate: NSObject, NSApplicationDelegate, WKNavigationDelegate {
    private var window: NSWindow!
    private var webView: WKWebView!
    private var statusItem: NSStatusItem!

    private var serverURL: String {
        get { UserDefaults.standard.string(forKey: serverDefaultsKey) ?? defaultServer }
        set { UserDefaults.standard.set(newValue, forKey: serverDefaultsKey) }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        buildMenu()
        buildWindow()
        loadConsole()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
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
        .card { max-width: 520px; padding: 32px 36px; border-radius: 16px;
                background: #141821; border: 1px solid #232838; }
        h1 { font-size: 18px; margin: 0 0 12px; font-weight: 600; }
        p { margin: 0 0 10px; color: #9aa3b2; }
        code { background:#1c2130; padding:2px 6px; border-radius:6px; color:#8ab4ff; }
        </style></head><body><div class="card">
        <h1>无法连接控制面</h1>
        <p>\(message)</p>
        <p>\(detail)</p>
        <p>启动方式：<code>easyremote-server --config server.json</code></p>
        <p>或在本机运行桌面版自带的控制面后重试。</p>
        </div></body></html>
        """
        webView.loadHTMLString(html, baseURL: nil)
    }

    // MARK: - Navigation delegate

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        let nsError = error as NSError
        // -1009 = offline, -1004 = cannot connect, -1001 = timed out.
        if [-1009, -1004, -1001].contains(nsError.code) {
            showError("目标：\(serverURL)", detail: "错误：\(nsError.localizedDescription)")
        }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        // Keep the window title in sync with the console's own title.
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

let application = NSApplication.shared
let delegate = AppDelegate()
application.delegate = delegate
application.setActivationPolicy(.regular)
application.run()
