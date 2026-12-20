// Local work never depends on this bookmark. Read it when someone opens Cloud or its settings.
import Cocoa
import WebKit

func recodeHomeDirectory() -> URL {
    #if RECODE_WINDOW_TESTS
        guard let raw = ProcessInfo.processInfo.environment["RECODE_MACOS_TEST_HOME"],
            !raw.isEmpty
        else {
            preconditionFailure("RECODE_MACOS_TEST_HOME must be set for RECODE_WINDOW_TESTS")
        }
        let url = URL(fileURLWithPath: raw, isDirectory: true)
        let realHome = FileManager.default.homeDirectoryForCurrentUser.standardizedFileURL.path
        precondition(
            url.standardizedFileURL.path != realHome,
            "RECODE_MACOS_TEST_HOME must not point to the real home directory")
        return url
    #else
        return FileManager.default.homeDirectoryForCurrentUser
    #endif
}

func recodeActivateApp() {
    #if !RECODE_WINDOW_TESTS
        NSApp.activate(ignoringOtherApps: true)
    #endif
}

func recodeOrderFront(_ window: NSWindow) {
    #if !RECODE_WINDOW_TESTS
        window.makeKeyAndOrderFront(nil)
    #endif
}

func recodeConfigureWindowAutosave(_ window: NSWindow, name: String) {
    #if !RECODE_WINDOW_TESTS
        window.setFrameAutosaveName(name)
    #endif
}

struct CloudBookmark {
    let file: URL

    func read() -> URL? {
        guard let raw = try? String(contentsOf: file, encoding: .utf8) else { return nil }
        return RecodeingCloud.validate(raw)
    }

    /// Write privately before replacing the old link. A failed edit keeps the last working link.
    func save(_ url: URL) throws {
        let fm = FileManager.default
        try fm.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        let temp = try fm.url(
            for: .itemReplacementDirectory, in: .userDomainMask, appropriateFor: file, create: true)
        defer { try? fm.removeItem(at: temp) }
        let next = temp.appendingPathComponent("cloud.url")
        guard fm.createFile(
            atPath: next.path, contents: Data(url.absoluteString.utf8),
            attributes: [.posixPermissions: 0o600])
        else { throw CocoaError(.fileWriteUnknown) }
        if fm.fileExists(atPath: file.path) {
            _ = try fm.replaceItemAt(file, withItemAt: next, options: .usingNewMetadataOnly)
        } else {
            try fm.moveItem(at: next, to: file)
        }
    }

    func forget() throws { try FileManager.default.removeItem(at: file) }
}

enum RecodeingCloud {
    static var bookmark: CloudBookmark {
        CloudBookmark(
            file: recodeHomeDirectory()
                .appendingPathComponent("Library/Application Support/Recodeing/cloud.url"))
    }

    private static func bracketedHost(_ host: String) -> String {
        host.contains(":") && !host.hasPrefix("[") ? "[\(host)]" : host
    }

    static func validate(_ raw: String) -> URL? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
            let url = URL(string: trimmed),
            let scheme = url.scheme?.lowercased(),
            let host = url.host?.lowercased(),
            url.user == nil, url.password == nil, !host.isEmpty,
            !trimmed.unicodeScalars.contains(where: CharacterSet.whitespacesAndNewlines.contains)
        else { return nil }
        if scheme == "https" { return url }
        if scheme == "http" && ["127.0.0.1", "localhost", "::1", "[::1]"].contains(host) {
            return url
        }
        return nil
    }

    static func origin(of url: URL) -> String? {
        guard let scheme = url.scheme?.lowercased(), let rawHost = url.host?.lowercased() else {
            return nil
        }
        let host = bracketedHost(rawHost)
        if let port = url.port {
            let isDefault = (scheme == "https" && port == 443) || (scheme == "http" && port == 80)
            return isDefault ? "\(scheme)://\(host)" : "\(scheme)://\(host):\(port)"
        }
        return "\(scheme)://\(host)"
    }

    static func securityOriginMatches(_ sec: WKSecurityOrigin, origin: String?) -> Bool {
        guard let origin else { return false }
        let proto = sec.`protocol`.lowercased()
        let host = bracketedHost(sec.host.lowercased())
        let port = sec.port
        let isDefault = port == 0 || (proto == "https" && port == 443) || (proto == "http" && port == 80)
        let candidate = isDefault ? "\(proto)://\(host)" : "\(proto)://\(host):\(port)"
        return candidate == origin.lowercased()
    }
}

private let recentProjectsKey = "RecodeingRecentProjects"
private let maxRecentProjects = 10

private func readStoredRecentProjectPaths() -> [String] {
    #if RECODE_WINDOW_TESTS
        let file = recodeHomeDirectory()
            .appendingPathComponent("Library/Application Support/Recodeing/recent-projects.txt")
        guard let text = try? String(contentsOf: file, encoding: .utf8) else { return [] }
        return text.split(whereSeparator: \.isNewline).map(String.init)
    #else
        return UserDefaults.standard.stringArray(forKey: recentProjectsKey) ?? []
    #endif
}

private func writeStoredRecentProjectPaths(_ paths: [String]) {
    #if RECODE_WINDOW_TESTS
        let file = recodeHomeDirectory()
            .appendingPathComponent("Library/Application Support/Recodeing/recent-projects.txt")
        let fm = FileManager.default
        if paths.isEmpty {
            try? fm.removeItem(at: file)
        } else {
            try? fm.createDirectory(
                at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? paths.joined(separator: "\n").write(to: file, atomically: true, encoding: .utf8)
        }
    #else
        if paths.isEmpty {
            UserDefaults.standard.removeObject(forKey: recentProjectsKey)
        } else {
            UserDefaults.standard.set(paths, forKey: recentProjectsKey)
        }
    #endif
}

func loadRecentProjects() -> [URL] {
    let paths = readStoredRecentProjectPaths()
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
    var paths = readStoredRecentProjectPaths().filter { $0 != standardized }
    paths.insert(standardized, at: 0)
    if paths.count > maxRecentProjects {
        paths = Array(paths.prefix(maxRecentProjects))
    }
    writeStoredRecentProjectPaths(paths)
}

func clearRecentProjects() {
    writeStoredRecentProjectPaths([])
}

extension AppDelegate {
    func addWorkspaceItems(to menu: NSMenu) {
        menu.addItem(withTitle: "Show Local Mac", action: #selector(showLocalMac(_:)), keyEquivalent: "")
        let open = menu.addItem(
            withTitle: "Open Cloud", action: #selector(openCloudBox(_:)), keyEquivalent: "K")
        open.keyEquivalentModifierMask = [.command, .shift]
        menu.addItem(
            withTitle: "Cloud Settings…", action: #selector(cloudSettings(_:)), keyEquivalent: "")
    }

    @objc func showLocalMac(_ sender: Any?) {
        if window.isMiniaturized { window.deminiaturize(nil) }
        recodeOrderFront(window)
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        showLocalMac(nil)
        return false
    }

    @objc func openCloudBox(_ sender: Any?) {
        if let cloudWindow {
            cloudWindow.show()
            if cloudWindow.hasFailed { cloudWindow.connect() }
        } else if let url = RecodeingCloud.bookmark.read() {
            showCloud(url)
        } else {
            cloudSettings(nil)
        }
    }

    func showCloud(_ url: URL, timeout: TimeInterval = CloudWindow.defaultTimeout) {
        let cloud = CloudWindow(url: url, app: self, timeout: timeout)
        cloudWindow = cloud
        cloud.show()
        cloud.connect()
    }

    /// The only place that changes the bookmark. Never put the saved token in a text field.
    @objc func cloudSettings(_ sender: Any?) {
        let target = (sender as? NSWindow)
            ?? (sender as? NSView)?.window
            ?? (cloudWindow?.window.isKeyWindow == true ? cloudWindow?.window : nil)
            ?? window
        guard let parent = target, parent.attachedSheet == nil else { return }
        let saved = RecodeingCloud.bookmark
        let host = saved.read()?.host
        let hasFile = FileManager.default.fileExists(atPath: saved.file.path)
        let alert = NSAlert()
        alert.messageText = hasFile ? "Cloud Settings" : "Open Cloud"
        let intro = host.map { "Saved Cloud Box: \($0). Paste a new link to replace it." }
            ?? "Paste your private Cloud Box link. It’s saved on this Mac."
        alert.informativeText = intro
            + "\n\nCloud opens in a separate window. For a .ts.net address, connect Tailscale first."
        let field = NSSecureTextField(frame: NSRect(x: 0, y: 0, width: 372, height: 24))
        field.placeholderString = "Private HTTPS link"
        field.setAccessibilityLabel("Private Cloud Box link")
        alert.accessoryView = field
        alert.window.initialFirstResponder = field
        alert.addButton(withTitle: hasFile ? "Save and Open" : "Open Cloud")
        alert.addButton(withTitle: "Cancel")
        if hasFile { alert.addButton(withTitle: "Forget Link…") }
        alert.beginSheetModal(for: parent) { [weak self] choice in
            guard let self else { return }
            if choice == .alertThirdButtonReturn {
                DispatchQueue.main.async { self.confirmForget(in: parent) }
                return
            }
            guard choice == .alertFirstButtonReturn else { return }
            guard let url = RecodeingCloud.validate(field.stringValue) else {
                DispatchQueue.main.async {
                    self.cloudProblem("Enter a valid HTTPS link to your Cloud Box.", in: parent)
                }
                return
            }
            do {
                try saved.save(url)
            } catch {
                DispatchQueue.main.async {
                    self.cloudProblem("Couldn’t save the Cloud Box link on this Mac.", in: parent)
                }
                return
            }
            self.cloudWindow?.close()
            self.showCloud(url)
        }
    }

    private func confirmForget(in parent: NSWindow) {
        let confirm = NSAlert()
        confirm.messageText = "Forget this Cloud Box?"
        confirm.informativeText =
            "This closes the cloud window and removes the saved link from this Mac. You’ll need the link to reconnect. Work on the box keeps running."
        confirm.addButton(withTitle: "Cancel")
        confirm.addButton(withTitle: "Forget Link").hasDestructiveAction = true
        confirm.beginSheetModal(for: parent) { [weak self] choice in
            guard let self, choice == .alertSecondButtonReturn else { return }
            do {
                try RecodeingCloud.bookmark.forget()
                self.showLocalMac(nil)
                self.cloudWindow?.close()
            } catch {
                DispatchQueue.main.async {
                    self.cloudProblem("Couldn’t remove the saved link from this Mac.", in: parent)
                }
            }
        }
    }

    private func cloudProblem(_ text: String, in parent: NSWindow) {
        let alert = NSAlert()
        alert.messageText = text
        alert.addButton(withTitle: "Try Again")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: parent) { [weak self] choice in
            if choice == .alertFirstButtonReturn {
                DispatchQueue.main.async { self?.cloudSettings(parent) }
            }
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
            withTitle: "Command Palette…",
            action: #selector(openCommandPaletteFromMenu(_:)), keyEquivalent: "k")
        viewMenu.addItem(
            withTitle: "Toggle Sidebar",
            action: #selector(toggleSidebarFromMenu(_:)), keyEquivalent: "b")
        viewMenu.addItem(.separator())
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
    private var activePage: WKWebView {
        if let cloudWindow, cloudWindow.window.isKeyWindow { return cloudWindow.webView }
        return webView
    }

    @objc func reloadPage(_ sender: Any?) {
        if let cloudWindow, cloudWindow.window.isKeyWindow {
            cloudWindow.reload()
        } else {
            webView.reload()
        }
    }
    @objc func zoomReset(_ sender: Any?) { activePage.pageZoom = 1 }
    @objc func zoomIn(_ sender: Any?) { activePage.pageZoom = min(activePage.pageZoom + 0.1, 2) }
    @objc func zoomOut(_ sender: Any?) { activePage.pageZoom = max(activePage.pageZoom - 0.1, 0.6) }

    @objc func toggleClearLabelsMode(_ sender: Any?) {
        activePage.evaluateJavaScript(
            "window.RecodeAgentReady?.setClearLabels(!window.RecodeAgentReady.isClearLabelsOn(), true)",
            completionHandler: nil)
    }

    @objc func openModelsSettingsFromMenu(_ sender: Any?) {
        activePage.evaluateJavaScript(
            "document.getElementById('models-trigger')?.click()",
            completionHandler: nil)
    }

    @objc func newConversationFromMenu(_ sender: Any?) {
        activePage.evaluateJavaScript(
            "document.getElementById('rail-new-chat-btn')?.click(); document.getElementById('prompt')?.focus();",
            completionHandler: nil)
    }

    @objc func openCommandPaletteFromMenu(_ sender: Any?) {
        activePage.evaluateJavaScript(
            "document.getElementById('rail-cmdk-btn')?.click()",
            completionHandler: nil)
    }

    @objc func toggleSidebarFromMenu(_ sender: Any?) {
        activePage.evaluateJavaScript(
            "document.getElementById('rail-toggle')?.click()",
            completionHandler: nil)
    }
}
