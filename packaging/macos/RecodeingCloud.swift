// Cloud Box connection switcher for Recodeing's native macOS app.
//
// Saves an explicit private Tailscale/HTTPS dashboard URL (`https://<box>.<tailnet>.ts.net/#<token>`)
// in ~/Library/Application Support/Recodeing/cloud.url (0600) so the Mac app can switch between
// local Mac workspaces and a persistent remote Recodeing Cloud box without starting a local server.

import Cocoa
import WebKit

enum RecodeingCloud {
    private static let supportURL = FileManager.default.homeDirectoryForCurrentUser
        .appendingPathComponent("Library/Application Support/Recodeing")
    private static let cloudFile = supportURL.appendingPathComponent("cloud.url")

    static func validate(_ raw: String) -> URL? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
            let url = URL(string: trimmed),
            let scheme = url.scheme?.lowercased(),
            let host = url.host,
            !host.isEmpty
        else { return nil }
        if scheme == "https" { return url }
        if scheme == "http" && (host == "127.0.0.1" || host == "localhost" || host == "::1") {
            return url
        }
        return nil
    }

    static func origin(of url: URL) -> String? {
        guard let scheme = url.scheme?.lowercased(), let host = url.host else { return nil }
        if let port = url.port {
            let isDefault = (scheme == "https" && port == 443) || (scheme == "http" && port == 80)
            return isDefault ? "\(scheme)://\(host)" : "\(scheme)://\(host):\(port)"
        }
        return "\(scheme)://\(host)"
    }

    static func securityOriginMatches(_ sec: WKSecurityOrigin, origin: String?) -> Bool {
        guard let origin else { return false }
        let proto = sec.`protocol`.lowercased()
        let host = sec.host.lowercased()
        let port = sec.port
        let isDefault = port == 0 || (proto == "https" && port == 443) || (proto == "http" && port == 80)
        let candidate = isDefault ? "\(proto)://\(host)" : "\(proto)://\(host):\(port)"
        return candidate == origin.lowercased()
    }

    static func loadURL() -> URL? {
        guard let text = try? String(contentsOf: cloudFile, encoding: .utf8) else { return nil }
        return validate(text)
    }

    static func saveURL(_ url: URL) {
        let fm = FileManager.default
        try? fm.createDirectory(at: supportURL, withIntermediateDirectories: true)
        try? url.absoluteString.write(to: cloudFile, atomically: true, encoding: .utf8)
        try? fm.setAttributes([.posixPermissions: 0o600], ofItemAtPath: cloudFile.path)
    }

    static func clearURL() {
        try? FileManager.default.removeItem(at: cloudFile)
    }

    static func promptForURL(in window: NSWindow, current: URL?, completion: @escaping (URL?) -> Void) {
        let alert = NSAlert()
        alert.messageText = "Connect to Recodeing Cloud Box"
        alert.informativeText =
            "Paste your private Tailscale HTTPS link (https://<box>.<tailnet>.ts.net/#<token>). Saved with 0600 permissions."
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 420, height: 24))
        field.placeholderString = "https://recodeing-cloud.tail....ts.net/#token"
        field.stringValue = current?.absoluteString ?? ""
        alert.accessoryView = field
        alert.addButton(withTitle: "Connect")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: window) { response in
            guard response == .alertFirstButtonReturn else {
                completion(nil)
                return
            }
            completion(validate(field.stringValue))
        }
    }
}

private let recentProjectsKey = "RecodeingRecentProjects"
private let maxRecentProjects = 10

func loadRecentProjects() -> [URL] {
    let paths = UserDefaults.standard.stringArray(forKey: recentProjectsKey) ?? []
    let fm = FileManager.default
    var out: [URL] = []
    for path in paths {
        var isDir: ObjCBool = false
        if fm.fileExists(atPath: path, isDirectory: &isDir), isDir.boolValue {
            out.append(URL(fileURLWithPath: path))
        }
    }
    return out
}

func recordRecentProject(_ url: URL) {
    let standardized = url.standardizedFileURL.path
    var paths = (UserDefaults.standard.stringArray(forKey: recentProjectsKey) ?? [])
        .filter { $0 != standardized }
    paths.insert(standardized, at: 0)
    if paths.count > maxRecentProjects {
        paths = Array(paths.prefix(maxRecentProjects))
    }
    UserDefaults.standard.set(paths, forKey: recentProjectsKey)
}

func clearRecentProjects() {
    UserDefaults.standard.removeObject(forKey: recentProjectsKey)
}

extension AppDelegate {
    @objc func connectCloudBox(_ sender: Any?) {
        RecodeingCloud.promptForURL(in: window, current: RecodeingCloud.loadURL()) { [weak self] url in
            guard let self, let url else { return }
            RecodeingCloud.saveURL(url)
            self.openCloud(url: url)
        }
    }

    func configureAgentAccessibility() {
        window.setAccessibilityIdentifier("RecodeingMainWindow")
        window.setAccessibilityLabel("Recodeing Workspace")
        webView.setAccessibilityIdentifier("RecodeingWebView")
        webView.setAccessibilityLabel("Recodeing Workspace View")
    }

    func addViewMenu(to main: NSMenu) {
        let viewItem = NSMenuItem()
        let viewMenu = NSMenu(title: "View")
        viewMenu.addItem(
            withTitle: "Reload Page", action: #selector(reloadPage(_:)), keyEquivalent: "r")
        let clearLabelsItem = NSMenuItem(
            title: "Clear Labels Mode", action: #selector(toggleClearLabelsMode(_:)),
            keyEquivalent: "L")
        clearLabelsItem.keyEquivalentModifierMask = [.command, .shift]
        viewMenu.addItem(clearLabelsItem)
        viewMenu.addItem(.separator())
        viewMenu.addItem(
            withTitle: "Actual Size", action: #selector(zoomReset(_:)), keyEquivalent: "0")
        viewMenu.addItem(withTitle: "Zoom In", action: #selector(zoomIn(_:)), keyEquivalent: "+")
        viewMenu.addItem(withTitle: "Zoom Out", action: #selector(zoomOut(_:)), keyEquivalent: "-")
        viewMenu.addItem(.separator())
        viewMenu.addItem(
            withTitle: "Enter Full Screen", action: #selector(NSWindow.toggleFullScreen(_:)),
            keyEquivalent: "f"
        ).keyEquivalentModifierMask = [.command, .control]
        viewItem.submenu = viewMenu
        main.addItem(viewItem)
    }

    /// Reloads the page. It rejoins the running chat; with live UI on it also picks up edits.
    @objc func reloadPage(_ sender: Any?) { webView.reload() }
    @objc func zoomReset(_ sender: Any?) { webView.pageZoom = 1 }
    @objc func zoomIn(_ sender: Any?) { webView.pageZoom = min(webView.pageZoom + 0.1, 2) }
    @objc func zoomOut(_ sender: Any?) { webView.pageZoom = max(webView.pageZoom - 0.1, 0.6) }

    @objc func toggleClearLabelsMode(_ sender: Any?) {
        webView?.evaluateJavaScript(
            "window.RecodeAgentReady?.setClearLabels(!window.RecodeAgentReady.isClearLabelsOn(), true)",
            completionHandler: nil)
    }

    @objc func switchToLocalMac(_ sender: Any?) {
        RecodeingCloud.clearURL()
        isRestarting = true
        serverGeneration += 1
        stopServer()
        server = nil
        origin = nil
        pending = Data()
        isRestarting = false
        startServer()
    }

    func openCloud(url: URL) {
        isRestarting = true
        serverGeneration += 1
        stopServer()
        server = nil
        pending = Data()
        isRestarting = false
        origin = RecodeingCloud.origin(of: url)
        window.title = "Recodeing Cloud — \(url.host ?? "Remote")"
        webView.isHidden = true
        status.stringValue = "Connecting to \(url.host ?? "Cloud Box")…"
        status.isHidden = false
        webView.load(URLRequest(url: url))
    }
}
