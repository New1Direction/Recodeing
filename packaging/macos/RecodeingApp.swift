// Recodeing's Mac window.
//
// A small native app: it starts `recode dashboard` (the same local server the terminal command
// starts), shows the dashboard in its own window, and stops the server when the app quits. No
// browser has to be installed or running.
//
// The project and model come from ~/Library/Application Support/Recodeing/launch.conf, because
// an app opened from the Dock has no working directory. With none set, the app asks for a project
// folder when a model is already set up, and opens the offline demo otherwise or on Cancel.
//
// The session link holds a private token. It is read from the server's output in memory and is
// never written to the log or passed on a command line.

import Cocoa
import WebKit

private let logURL = FileManager.default.homeDirectoryForCurrentUser
    .appendingPathComponent("Library/Logs/Recodeing.log")
private let supportURL = FileManager.default.homeDirectoryForCurrentUser
    .appendingPathComponent("Library/Application Support/Recodeing")
private let allowedProviders: Set<String> = [
    "anthropic", "claude-agent", "chatgpt", "openai", "deepseek", "gemini", "openrouter", "local",
]
private let confTemplate = """
    # Recodeing desktop app settings. Lines are name=value; lines starting with # are ignored.
    #
    # Until project is set, the app asks for a project folder when a model is set up, and
    # otherwise opens the offline demo.
    #
    # project   the folder to work in
    # provider  anthropic, claude-agent, chatgpt, openai, gemini, openrouter or local
    # model     a model id your account can use
    # bots      on or off. On by default. Set bots=off to disable Bots.
    # ui_dir    live UI: a checkout's crates/recode-server/ui folder. The page is read from it on
    #           every load, so an edit to the page shows on View > Reload Page (Cmd-R) with no
    #           rebuild. Leave it out for the page built into the app.
    #
    # No key is stored here. Connect an account from the Models button in the app.
    #
    # project=/Users/you/code/my-app
    # provider=anthropic
    # model=
    # bots=on
    # ui_dir=

    """
private let backgroundColor = NSColor(red: 0.043, green: 0.047, blue: 0.063, alpha: 1)
private let linkPattern = try! NSRegularExpression(  // A fixed pattern; it cannot fail to compile.
    pattern: "http://127\\.0\\.0\\.1:[0-9]+/#[0-9a-f]{64}")

/// What to start, read from launch.conf as plain text. Nothing in the file is executed.
struct Launch {
    var arguments: [String]
    var directory: URL
    /// Environment changes for the server: a value sets the variable, nil removes it.
    var environment: [String: String?] = [:]
    /// Problems in launch.conf, written to the log so a typo is not silently ignored.
    var notes: [String] = []

    private static func isValidModelValue(_ model: String) -> Bool {
        !model.isEmpty
            && !model.hasPrefix("-")
            && !model.unicodeScalars.contains(where: { CharacterSet.controlCharacters.contains($0) })
    }

    private static func readConfValues(_ text: String) -> [String: String] {
        var values: [String: String] = [:]
        for line in text.split(whereSeparator: \.isNewline) {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            guard !trimmed.hasPrefix("#"), let equals = trimmed.firstIndex(of: "=") else { continue }
            let name = String(trimmed[..<equals]).trimmingCharacters(in: .whitespaces)
            let value = String(trimmed[trimmed.index(after: equals)...])
                .trimmingCharacters(in: .whitespaces)
            values[name] = value
        }
        return values
    }

    private static func ensureConfText() -> (URL, String) {
        let conf = supportURL.appendingPathComponent("launch.conf")
        try? FileManager.default.createDirectory(at: supportURL, withIntermediateDirectories: true)
        if !FileManager.default.fileExists(atPath: conf.path) {
            try? confTemplate.write(to: conf, atomically: true, encoding: .utf8)
        }
        let existing = (try? String(contentsOf: conf, encoding: .utf8)) ?? confTemplate
        return (conf, existing)
    }

    private static func writeConfUpdates(_ updates: [String: String], insertOrder: [String]) {
        let (conf, existing) = ensureConfText()
        var lines = existing.components(separatedBy: .newlines)
        var replaced = Set<String>()
        for i in lines.indices {
            let trimmed = lines[i].trimmingCharacters(in: .whitespaces)
            guard !trimmed.hasPrefix("#"), let equals = trimmed.firstIndex(of: "=") else { continue }
            let name = String(trimmed[..<equals]).trimmingCharacters(in: .whitespaces)
            if let newValue = updates[name], !replaced.contains(name) {
                lines[i] = "\(name)=\(newValue)"
                replaced.insert(name)
            }
        }
        for key in insertOrder {
            if let newValue = updates[key], !replaced.contains(key) {
                if let last = lines.last, last.isEmpty {
                    lines.insert("\(key)=\(newValue)", at: lines.count - 1)
                } else {
                    lines.append("\(key)=\(newValue)")
                }
            }
        }
        let updated = lines.joined(separator: "\n")
        try? updated.write(to: conf, atomically: true, encoding: .utf8)
    }

    static func read() -> Launch {
        let home = FileManager.default.homeDirectoryForCurrentUser
        let (_, text) = ensureConfText()
        let values = readConfValues(text)
        let project = values["project"] ?? ""
        let model = values["model"] ?? ""
        // Live UI. The server checks the folder and refuses to start, saying why, if it is wrong.
        var liveUi: [String: String?] = [:]
        if let uiDir = values["ui_dir"], !uiDir.isEmpty {
            liveUi["RECODE_UI_DIR"] = uiDir
        } else {
            liveUi["RECODE_UI_DIR"] = .some(nil)
        }
        var isFolder: ObjCBool = false
        let hasProject =
            !project.isEmpty
            && FileManager.default.fileExists(atPath: project, isDirectory: &isFolder)
            && isFolder.boolValue
        // Live mode opens whenever a valid project folder is configured. If `model` is left empty,
        // `recode dashboard` resolves the user's saved default model or provider default itself.
        guard hasProject else {
            var demo = Launch(
                arguments: ["dashboard", "--demo"], directory: home, environment: liveUi)
            if values["bots"] == "on" {
                demo.notes.append("launch.conf: bots=on needs a project; the demo opens without bots")
            }
            return demo
        }
        var arguments = ["dashboard", "--project", project]
        if let provider = values["provider"], allowedProviders.contains(provider) {
            arguments += ["--provider", provider]
        }
        if isValidModelValue(model) {
            arguments += ["--model", model]
        }
        var launch = Launch(
            arguments: arguments, directory: URL(fileURLWithPath: project), environment: liveUi)
        switch values["bots"] {
        case nil: break
        case "on": launch.environment["RECODE_BOTS"] = "1"
        case "off": launch.environment["RECODE_BOTS"] = "0"
        case let other?:
            launch.notes.append("launch.conf: bots must be on or off, not \"\(other)\"; bots were left as they were")
        }
        return launch
    }

    /// Updates `project=` in launch.conf while preserving comments and other keys. Provider and
    /// model are left as they are: when they are empty, `recode dashboard` uses the default saved
    /// from the Models panel (`ui.default_provider` / `ui.default_model` in settings.json), and
    /// only then its own default. Writing a default here would override that saved choice.
    static func writeProject(_ directory: URL) {
        writeConfUpdates(["project": directory.path], insertOrder: ["project"])
    }

    /// Whether a model is set up anywhere Recodeing keeps one: a provider in launch.conf, a
    /// default provider saved in settings.json, or a stored key file or plan connection. Only the
    /// files' presence and the saved provider's name are read; no key file is opened.
    static func hasConnectedModel() -> Bool {
        let (_, text) = ensureConfText()
        if let provider = readConfValues(text)["provider"], allowedProviders.contains(provider) {
            return true
        }
        let env = ProcessInfo.processInfo.environment
        let home = FileManager.default.homeDirectoryForCurrentUser
        // The same folders as recode-core's `Dirs::resolve`.
        func folder(_ xdg: String, _ fallback: String, _ underHome: String) -> URL {
            if let root = env["RECODE_HOME"], !root.isEmpty {
                return URL(fileURLWithPath: root).appendingPathComponent(underHome)
            }
            if let base = env[xdg], !base.isEmpty {
                return URL(fileURLWithPath: base).appendingPathComponent("recode")
            }
            return home.appendingPathComponent(fallback).appendingPathComponent("recode")
        }
        let config = folder("XDG_CONFIG_HOME", ".config", "config")
        let data = folder("XDG_DATA_HOME", ".local/share", "data")
        if let raw = try? Data(contentsOf: config.appendingPathComponent("settings.json")),
            let json = try? JSONSerialization.jsonObject(with: raw) as? [String: Any],
            let ui = json["ui"] as? [String: Any],
            let provider = ui["default_provider"] as? String,
            !provider.trimmingCharacters(in: .whitespaces).isEmpty
        {
            return true
        }
        return ["secrets.json", "claude-agent.json", "chatgpt-auth.json"].contains {
            FileManager.default.fileExists(atPath: data.appendingPathComponent($0).path)
        }
    }

    /// Persists the selected provider & model from the in-app Models panel into launch.conf.
    static func writeModel(provider: String, model: String) {
        let cleanProvider = provider.trimmingCharacters(in: .whitespaces)
        let cleanModel = model.trimmingCharacters(in: .whitespaces)
        guard allowedProviders.contains(cleanProvider), isValidModelValue(cleanModel) else {
            return
        }
        writeConfUpdates(
            ["provider": cleanProvider, "model": cleanModel],
            insertOrder: ["provider", "model"])
    }
}

/// Runs in the page before anything else. It tells the page it is inside the Mac app, so the
/// page leaves room for the window buttons, and it lets the bare parts of the top bar and the
/// top of the sidebar move the window, since there is no title bar to drag.
private let shellScript = """
    (() => {
      document.documentElement.dataset.shell = "mac-app";
      const BUSY = "button, a, input, select, textarea, summary, label, [role=button], [contenteditable], .dd";
      const SIDEBAR_DRAG_HEIGHT = 46;
      const isDragArea = (event) => {
        const target = event.target;
        if (!(target instanceof Element) || target.closest(BUSY)) return false;
        if (target.closest(".topbar")) return true;
        return Boolean(target.closest(".rail")) && event.clientY < SIDEBAR_DRAG_HEIGHT;
      };
      const tell = (what) => window.webkit?.messageHandlers?.recodeWindow?.postMessage(what);
      document.addEventListener("mousedown", (event) => {
        if (event.button === 0 && event.detail === 1 && isDragArea(event)) tell("drag");
      });
      document.addEventListener("dblclick", (event) => {
        if (isDragArea(event)) tell("zoom");
      });
    })();
    """

final class AppDelegate: NSObject, NSApplicationDelegate, WKUIDelegate, WKNavigationDelegate,
    WKDownloadDelegate, WKScriptMessageHandler, NSWindowDelegate
{
    var window: NSWindow!
    var webView: WKWebView!
    var status: NSTextField!
    private var recentMenu: NSMenu!
    var server: Process?
    var serverGeneration = 0
    var origin: String?
    var pending = Data()
    private var isQuitting = false
    var isRestarting = false
    private var pendingLaunchProject: URL?
    private var minimizeAfterFullScreen = false
    private var log: FileHandle?

    // MARK: Start

    func applicationDidFinishLaunching(_ notification: Notification) {
        if let dir = pendingLaunchProject {
            pendingLaunchProject = nil
            Launch.writeProject(dir)
            recordRecentProject(dir)
        }
        buildMenu()
        buildWindow()
        openLog()
        NSApp.activate(ignoringOtherApps: true)
        guard RecodeingCloud.loadURL() == nil, Launch.read().arguments.contains("--demo") else {
            startServer()
            return
        }
        if Launch.hasConnectedModel() {
            askForFirstProject()
            return
        }
        connectSignedInPlans { [weak self] connected in
            guard let self else { return }
            if connected { self.askForFirstProject() } else { self.startServer() }
        }
    }

    /// First launch with no model: connect the Claude, ChatGPT or Gemini plan this Mac is already
    /// signed in to (`recode setup --auto`), so there is nothing to set up by hand. Finding none
    /// opens the demo, as before. Waits at most 30 seconds.
    private func connectSignedInPlans(_ done: @escaping (Bool) -> Void) {
        guard let binary = bundledRecode() else {
            done(false)
            return
        }
        status.stringValue = "Looking for a Claude, ChatGPT or Gemini plan you are signed in to…"
        let process = Process()
        process.executableURL = binary
        process.arguments = ["setup", "--auto"]
        process.environment = recodeEnvironment(Launch.read())
        process.currentDirectoryURL = FileManager.default.homeDirectoryForCurrentUser
        process.standardInput = FileHandle.nullDevice
        let output = Pipe()
        process.standardOutput = output
        process.standardError = output
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            var connected = false
            do {
                try process.run()
                let deadline = Date().addingTimeInterval(30)
                while process.isRunning && Date() < deadline {
                    Thread.sleep(forTimeInterval: 0.1)
                }
                if process.isRunning { process.terminate() }
                process.waitUntilExit()
                let text = String(
                    data: output.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
                connected = process.terminationStatus == 0
                DispatchQueue.main.async { self?.writeLog(text) }
            } catch {
                connected = false
            }
            DispatchQueue.main.async {
                self?.status.stringValue = ""
                done(connected && Launch.hasConnectedModel())
            }
        }
    }

    /// A model is set up but no project is chosen yet: ask for a folder rather than opening the
    /// demo, which has no model and no Bots. Cancel opens the demo, as before.
    private func askForFirstProject() {
        status.stringValue = "Choose a project folder to start."
        status.isHidden = false
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = "Open"
        panel.message = "Choose a project folder to work in. Cancel opens the demo instead."
        panel.beginSheetModal(for: window) { [weak self] response in
            guard let self else { return }
            if response == .OK, let url = panel.url {
                Launch.writeProject(url)
                recordRecentProject(url)
                self.status.stringValue = "Opening \(url.lastPathComponent)…"
            } else {
                self.status.stringValue = "Starting Recodeing…"
            }
            self.startServer()
        }
    }

    func application(_ sender: NSApplication, open urls: [URL]) {
        let fm = FileManager.default
        guard let dir = urls.first(where: {
            var isDir: ObjCBool = false
            return fm.fileExists(atPath: $0.path, isDirectory: &isDir) && isDir.boolValue
        }) else { return }

        if window == nil {
            pendingLaunchProject = dir
        } else {
            switchProject(to: dir)
            NSApp.activate(ignoringOtherApps: true)
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    func applicationWillTerminate(_ notification: Notification) {
        isQuitting = true
        stopServer()
    }

    private func buildWindow() {
        let frame = NSRect(x: 0, y: 0, width: 1320, height: 880)
        window = NSWindow(
            contentRect: frame,
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered, defer: false)
        window.title = "Recodeing"
        window.minSize = NSSize(width: 820, height: 560)
        // The page fills the whole window and the window buttons sit over its top-left corner.
        // An empty unified toolbar makes the button row tall enough to line up with the page's
        // own top bar.
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.toolbar = NSToolbar()
        window.toolbarStyle = .unified
        window.delegate = self
        window.backgroundColor = backgroundColor
        window.appearance = NSAppearance(named: .darkAqua)
        window.isReleasedWhenClosed = false
        window.center()
        window.setFrameAutosaveName("RecodeingMainWindow")

        let configuration = WKWebViewConfiguration()
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = true
        configuration.userContentController.addUserScript(
            WKUserScript(source: shellScript, injectionTime: .atDocumentStart, forMainFrameOnly: true))
        configuration.userContentController.add(self, name: "recodeWindow")
        webView = WKWebView(frame: frame, configuration: configuration)
        webView.autoresizingMask = [.width, .height]
        webView.uiDelegate = self
        webView.navigationDelegate = self
        webView.setValue(false, forKey: "drawsBackground")
        webView.isHidden = true
        configureAgentAccessibility()

        status = NSTextField(labelWithString: "Starting Recodeing…")
        status.textColor = NSColor(white: 1, alpha: 0.6)
        status.font = NSFont.systemFont(ofSize: 13)
        status.alignment = .center
        status.maximumNumberOfLines = 4
        status.translatesAutoresizingMaskIntoConstraints = false

        let content = NSView(frame: frame)
        content.wantsLayer = true
        content.layer?.backgroundColor = backgroundColor.cgColor
        content.addSubview(webView)
        content.addSubview(status)
        NSLayoutConstraint.activate([
            status.centerXAnchor.constraint(equalTo: content.centerXAnchor),
            status.centerYAnchor.constraint(equalTo: content.centerYAnchor),
            status.widthAnchor.constraint(lessThanOrEqualTo: content.widthAnchor, constant: -80),
        ])
        window.contentView = content
        window.makeKeyAndOrderFront(nil)
    }

    private func buildMenu() {
        let main = NSMenu()

        let appItem = NSMenuItem()
        let appMenu = NSMenu()
        appMenu.addItem(
            withTitle: "About Recodeing",
            action: #selector(NSApplication.orderFrontStandardAboutPanel(_:)), keyEquivalent: "")
        appMenu.addItem(.separator())
        appMenu.addItem(
            withTitle: "Stop Serving Pressings", action: #selector(stopServingPressings(_:)),
            keyEquivalent: "")
        appMenu.addItem(.separator())
        appMenu.addItem(
            withTitle: "Hide Recodeing", action: #selector(NSApplication.hide(_:)),
            keyEquivalent: "h")
        appMenu.addItem(
            withTitle: "Quit Recodeing", action: #selector(NSApplication.terminate(_:)),
            keyEquivalent: "q")
        appItem.submenu = appMenu
        main.addItem(appItem)

        let fileItem = NSMenuItem()
        let fileMenu = NSMenu(title: "File")
        fileMenu.addItem(
            withTitle: "Open Project…", action: #selector(openProjectPanel(_:)),
            keyEquivalent: "o")
        let recentItem = NSMenuItem(title: "Open Recent", action: nil, keyEquivalent: "")
        recentMenu = NSMenu(title: "Open Recent")
        recentItem.submenu = recentMenu
        fileMenu.addItem(recentItem)
        rebuildRecentMenu()
        fileMenu.addItem(.separator())
        let cloudItem = fileMenu.addItem(
            withTitle: "Connect to Cloud Box…", action: #selector(connectCloudBox(_:)),
            keyEquivalent: "K")
        cloudItem.keyEquivalentModifierMask = [.command, .shift]
        fileMenu.addItem(
            withTitle: "Switch to Local Mac", action: #selector(switchToLocalMac(_:)),
            keyEquivalent: "")
        fileItem.submenu = fileMenu
        main.addItem(fileItem)

        // Without an Edit menu, copy, paste and undo do nothing inside the page.
        let editItem = NSMenuItem()
        let editMenu = NSMenu(title: "Edit")
        editMenu.addItem(withTitle: "Undo", action: Selector(("undo:")), keyEquivalent: "z")
        editMenu.addItem(withTitle: "Redo", action: Selector(("redo:")), keyEquivalent: "Z")
        editMenu.addItem(.separator())
        editMenu.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        editMenu.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        editMenu.addItem(
            withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        editMenu.addItem(
            withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        editItem.submenu = editMenu
        main.addItem(editItem)

        addViewMenu(to: main)

        let windowItem = NSMenuItem()
        let windowMenu = NSMenu(title: "Window")
        windowMenu.addItem(
            withTitle: "Minimize", action: #selector(NSWindow.performMiniaturize(_:)),
            keyEquivalent: "m")
        windowMenu.addItem(
            withTitle: "Close", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        windowItem.submenu = windowMenu
        main.addItem(windowItem)
        NSApp.windowsMenu = windowMenu

        NSApp.mainMenu = main
    }

    @objc private func openProjectPanel(_ sender: Any?) {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = "Open"
        panel.message = "Choose a project folder to open in Recodeing"
        panel.beginSheetModal(for: window) { [weak self] response in
            guard response == .OK, let url = panel.url else { return }
            self?.switchProject(to: url)
        }
    }

    @objc private func openRecentProject(_ sender: NSMenuItem) {
        guard let url = sender.representedObject as? URL else { return }
        switchProject(to: url)
    }

    @objc private func clearRecentProjectsMenu(_ sender: Any?) {
        clearRecentProjects()
        rebuildRecentMenu()
    }

    private func rebuildRecentMenu() {
        guard let recentMenu else { return }
        recentMenu.removeAllItems()
        let projects = loadRecentProjects()
        if projects.isEmpty {
            let empty = NSMenuItem(title: "No Recent Projects", action: nil, keyEquivalent: "")
            empty.isEnabled = false
            recentMenu.addItem(empty)
            return
        }
        for url in projects {
            let item = NSMenuItem(
                title: "\(url.lastPathComponent) — \(url.path)",
                action: #selector(openRecentProject(_:)),
                keyEquivalent: "")
            item.representedObject = url
            recentMenu.addItem(item)
        }
        recentMenu.addItem(.separator())
        recentMenu.addItem(
            withTitle: "Clear Menu", action: #selector(clearRecentProjectsMenu(_:)),
            keyEquivalent: "")
    }

    private func switchProject(to directory: URL) {
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: directory.path, isDirectory: &isDir),
            isDir.boolValue
        else { return }
        RecodeingCloud.clearURL()
        Launch.writeProject(directory)
        recordRecentProject(directory)
        rebuildRecentMenu()
        isRestarting = true
        serverGeneration += 1
        if let old = server {
            old.terminationHandler = nil
            if old.isRunning { old.terminate() }
            server = nil
        }
        origin = nil
        pending = Data()
        let name = directory.lastPathComponent
        window.title = "Recodeing — \(name)"
        webView.isHidden = true
        status.stringValue = "Opening \(name)…"
        status.isHidden = false
        isRestarting = false
        startServer()
    }

    // MARK: Server

    private func openLog() {
        let manager = FileManager.default
        try? manager.createDirectory(
            at: logURL.deletingLastPathComponent(), withIntermediateDirectories: true)
        if !manager.fileExists(atPath: logURL.path) {
            manager.createFile(atPath: logURL.path, contents: nil)
        }
        try? manager.setAttributes([.posixPermissions: 0o600], ofItemAtPath: logURL.path)
        log = try? FileHandle(forWritingTo: logURL)
        _ = try? log?.seekToEnd()
    }

    private func writeLog(_ text: String) {
        guard let data = text.data(using: .utf8) else { return }
        try? log?.write(contentsOf: data)
    }

    /// The `recode` program inside this app.
    private func bundledRecode() -> URL? {
        guard let binary = Bundle.main.executableURL?.deletingLastPathComponent()
            .appendingPathComponent("recode"),
            FileManager.default.isExecutableFile(atPath: binary.path)
        else { return nil }
        return binary
    }

    /// The environment `recode` runs with: this app's, with the usual tool folders on PATH and
    /// launch.conf's changes applied.
    private func recodeEnvironment(_ launch: Launch) -> [String: String] {
        var env = ProcessInfo.processInfo.environment
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        let extraPaths = RecodeingWalkAwayBridge.expandedSearchPath(home: home)
        if let existing = env["PATH"], !existing.isEmpty {
            env["PATH"] = "\(extraPaths):\(existing)"
        } else {
            env["PATH"] = "\(extraPaths):/usr/bin:/bin:/usr/sbin:/sbin"
        }
        for (name, value) in launch.environment {
            env[name] = value
        }
        return env
    }

    /// `recode press stop`. Pressings keeps serving pages after Recodeing quits, so this is how
    /// to stop it from the app. Opening Recodeing again starts it again.
    @objc private func stopServingPressings(_ sender: Any?) {
        guard let binary = bundledRecode() else {
            tell("Pressings did not stop", "The recode program is missing from this app.")
            return
        }
        let process = Process()
        process.executableURL = binary
        process.arguments = ["press", "stop"]
        process.environment = recodeEnvironment(Launch.read())
        process.standardInput = FileHandle.nullDevice
        let output = Pipe()
        process.standardOutput = output
        process.standardError = output
        process.terminationHandler = { [weak self] finished in
            let data = output.fileHandleForReading.readDataToEndOfFile()
            let text = String(decoding: data, as: UTF8.self)
                .trimmingCharacters(in: .whitespacesAndNewlines)
            let stopped = finished.terminationStatus == 0
            DispatchQueue.main.async {
                self?.tell(stopped ? "Pressings" : "Pressings did not stop", text)
            }
        }
        do {
            try process.run()
        } catch {
            tell("Pressings did not stop", error.localizedDescription)
        }
    }

    private func tell(_ title: String, _ detail: String) {
        let stamp = ISO8601DateFormatter().string(from: Date())
        writeLog("\(stamp) \(title): \(detail)\n")
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = detail
        alert.beginSheetModal(for: window)
    }

    func startServer() {
        if let cloudURL = RecodeingCloud.loadURL() {
            openCloud(url: cloudURL)
            return
        }
        guard let binary = bundledRecode() else {
            show(problem: "The recode program is missing from this app. Build the app again.")
            return
        }
        let launch = Launch.read()
        if launch.arguments.contains("--demo") {
            window.title = "Recodeing — Demo"
        } else {
            window.title = "Recodeing — \(launch.directory.lastPathComponent)"
            recordRecentProject(launch.directory)
            rebuildRecentMenu()
        }
        serverGeneration += 1
        let gen = serverGeneration
        let process = Process()
        process.executableURL = binary
        process.arguments = launch.arguments
        process.currentDirectoryURL = launch.directory
        let env = recodeEnvironment(launch)
        process.environment = env
        process.standardInput = FileHandle.nullDevice
        let output = Pipe()
        process.standardOutput = output
        process.standardError = output
        output.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            guard !data.isEmpty else { return }
            DispatchQueue.main.async {
                guard let self, self.serverGeneration == gen else { return }
                self.received(data)
            }
        }
        process.terminationHandler = { [weak self] finished in
            DispatchQueue.main.async {
                guard let self, self.serverGeneration == gen else { return }
                self.serverStopped(status: finished.terminationStatus)
            }
        }
        let stamp = ISO8601DateFormatter().string(from: Date())
        writeLog("\(stamp) starting: recode \(launch.arguments.joined(separator: " "))\n")
        for note in launch.notes {
            writeLog("\(stamp) \(note)\n")
        }
        if env["RECODE_BOTS"] == "0" {
            writeLog("\(stamp) bots: off\n")
        } else if !launch.arguments.contains("--demo") {
            writeLog("\(stamp) bots: on\n")
        }
        if let uiDir = env["RECODE_UI_DIR"] {
            writeLog("\(stamp) live UI: page files from \(uiDir)\n")
        }
        do {
            try process.run()
            server = process
        } catch {
            show(problem: "Recodeing could not start: \(error.localizedDescription)")
        }
    }

    /// Server output, a line at a time. The line with the private link is used and not logged.
    private func received(_ data: Data) {
        pending.append(data)
        while let newline = pending.firstIndex(of: 0x0A) {
            let lineData = pending.subdata(in: pending.startIndex..<newline)
            pending.removeSubrange(pending.startIndex...newline)
            let line = String(decoding: lineData, as: UTF8.self)
            let range = NSRange(line.startIndex..., in: line)
            if let match = linkPattern.firstMatch(in: line, range: range),
                let found = Range(match.range, in: line)
            {
                if origin == nil { open(link: String(line[found])) }
            } else {
                writeLog(line + "\n")
            }
        }
    }

    private func open(link: String) {
        guard let url = URL(string: link), let port = url.port else { return }
        origin = "http://127.0.0.1:\(port)"
        webView.load(URLRequest(url: url))
    }

    private func serverStopped(status code: Int32) {
        server = nil
        guard !isQuitting && !isRestarting else { return }
        show(
            problem:
                "Recodeing stopped (code \(code)). The reason is at the end of ~/Library/Logs/Recodeing.log. Quit and open the app again to start a new session."
        )
    }

    func stopServer() {
        guard let process = server, process.isRunning else { return }
        process.terminate()
    }

    private func show(problem: String) {
        webView.isHidden = true
        status.stringValue = problem
        status.isHidden = false
    }

    // MARK: Window

    /// Window controls and workspace/model sync actions from Recodeing's own page.
    func userContentController(
        _ userContentController: WKUserContentController, didReceive message: WKScriptMessage
    ) {
        guard message.frameInfo.isMainFrame, isOwnPage(message.frameInfo.request.url) else {
            return
        }
        if let payload = message.body as? [String: Any],
            let action = payload["action"] as? String
        {
            handlePageAction(action, payload: payload)
            return
        }
        guard let what = message.body as? String else { return }
        if what == "zoom" {
            window.zoom(nil)
        } else if what == "fullscreen" {
            window.toggleFullScreen(nil)
        } else if what == "minimize" {
            // macOS cannot minimize a full screen window, so it leaves full screen first.
            if window.styleMask.contains(.fullScreen) {
                minimizeAfterFullScreen = true
                window.toggleFullScreen(nil)
            } else {
                window.miniaturize(nil)
            }
        } else if what == "drag", let event = NSApp.currentEvent,
            event.type == .leftMouseDown || event.type == .leftMouseDragged
        {
            window.performDrag(with: event)
        }
    }

    private func handlePageAction(_ action: String, payload: [String: Any]) {
        switch action {
        case "chooseProject":
            openProjectPanel(nil)
        case "syncWorkspace":
            guard let path = payload["path"] as? String, !path.isEmpty else { return }
            var isDir: ObjCBool = false
            guard FileManager.default.fileExists(atPath: path, isDirectory: &isDir),
                isDir.boolValue
            else { return }
            let url = URL(fileURLWithPath: path)
            Launch.writeProject(url)
            recordRecentProject(url)
            rebuildRecentMenu()
            window.title = "Recodeing — \(url.lastPathComponent)"
        case "syncModel":
            guard let provider = payload["provider"] as? String,
                let model = payload["model"] as? String
            else { return }
            Launch.writeModel(provider: provider, model: model)
        default:
            RecodeingWalkAwayBridge.handleAction(action, payload: payload, window: window)
        }
    }

    /// Full screen has no window buttons, so the page takes its room back.
    /// In full screen the empty toolbar would turn into a solid bar across the top of the page,
    /// so it is taken away there and put back on the way out.
    func windowWillEnterFullScreen(_ notification: Notification) {
        window.toolbar?.isVisible = false
        webView.evaluateJavaScript("document.documentElement.dataset.shellFullscreen = 'true'")
    }

    func windowWillExitFullScreen(_ notification: Notification) {
        window.toolbar?.isVisible = true
        webView.evaluateJavaScript("delete document.documentElement.dataset.shellFullscreen")
    }

    /// The toolbar set during the animation does not always stick, so it is set again after it.
    func windowDidExitFullScreen(_ notification: Notification) {
        window.toolbar?.isVisible = true
        if minimizeAfterFullScreen {
            minimizeAfterFullScreen = false
            window.miniaturize(nil)
        }
    }

    func windowDidEnterFullScreen(_ notification: Notification) {
        window.toolbar?.isVisible = false
    }

    func window(
        _ window: NSWindow,
        willUseFullScreenPresentationOptions proposedOptions: NSApplication.PresentationOptions = []
    ) -> NSApplication.PresentationOptions {
        [.fullScreen, .autoHideMenuBar, .autoHideDock, .autoHideToolbar]
    }

    // MARK: Page

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        status.isHidden = true
        webView.isHidden = false
        window.makeFirstResponder(webView)
    }

    func webView(
        _ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!,
        withError error: Error
    ) {
        show(problem: "The Recodeing window could not load: \(error.localizedDescription)")
    }

    private func isOwnPage(_ url: URL?) -> Bool {
        guard let url, let origin else { return false }
        if url.scheme == "about" || url.scheme == "blob" || url.scheme == "data" { return true }
        return url.absoluteString == origin || url.absoluteString.hasPrefix(origin + "/")
    }

    private func openOutside(_ url: URL?) {
        guard let url, url.scheme == "https" || url.scheme == "http" else { return }
        NSWorkspace.shared.open(url)
    }

    /// The window only ever shows Recodeing. A link to anywhere else opens in the browser.
    func webView(
        _ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        if navigationAction.shouldPerformDownload {
            decisionHandler(.download)
            return
        }
        let isMainFrame = navigationAction.targetFrame?.isMainFrame ?? true
        if isMainFrame && !isOwnPage(navigationAction.request.url) {
            openOutside(navigationAction.request.url)
            decisionHandler(.cancel)
            return
        }
        decisionHandler(.allow)
    }

    func webView(
        _ webView: WKWebView, decidePolicyFor navigationResponse: WKNavigationResponse,
        decisionHandler: @escaping (WKNavigationResponsePolicy) -> Void
    ) {
        decisionHandler(navigationResponse.canShowMIMEType ? .allow : .download)
    }

    /// `window.open`, used for the ChatGPT sign-in: it belongs in the person's own browser.
    func webView(
        _ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction, windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        openOutside(navigationAction.request.url)
        return nil
    }

    func webView(
        _ webView: WKWebView, runOpenPanelWith parameters: WKOpenPanelParameters,
        initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping ([URL]?) -> Void
    ) {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = parameters.allowsMultipleSelection
        panel.canChooseDirectories = parameters.allowsDirectories
        panel.beginSheetModal(for: window) { response in
            completionHandler(response == .OK ? panel.urls : nil)
        }
    }

    func webView(
        _ webView: WKWebView, runJavaScriptAlertPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping () -> Void
    ) {
        let alert = NSAlert()
        alert.messageText = message
        alert.beginSheetModal(for: window) { _ in completionHandler() }
    }

    func webView(
        _ webView: WKWebView, runJavaScriptConfirmPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping (Bool) -> Void
    ) {
        let alert = NSAlert()
        alert.messageText = message
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: window) { response in
            completionHandler(response == .alertFirstButtonReturn)
        }
    }

    /// The microphone button. Only Recodeing's own page may ask; macOS still asks the person.
    func webView(
        _ webView: WKWebView, requestMediaCapturePermissionFor securityOrigin: WKSecurityOrigin,
        initiatedByFrame frame: WKFrameInfo, type: WKMediaCaptureType,
        decisionHandler: @escaping (WKPermissionDecision) -> Void
    ) {
        let allowed = RecodeingCloud.securityOriginMatches(securityOrigin, origin: origin)
        decisionHandler(allowed && type == .microphone ? .grant : .deny)
    }

    // MARK: Downloads

    func webView(
        _ webView: WKWebView, navigationAction: WKNavigationAction,
        didBecome download: WKDownload
    ) {
        download.delegate = self
    }

    func webView(
        _ webView: WKWebView, navigationResponse: WKNavigationResponse,
        didBecome download: WKDownload
    ) {
        download.delegate = self
    }

    func download(
        _ download: WKDownload, decideDestinationUsing response: URLResponse,
        suggestedFilename: String, completionHandler: @escaping (URL?) -> Void
    ) {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = suggestedFilename
        panel.beginSheetModal(for: window) { response in
            completionHandler(response == .OK ? panel.url : nil)
        }
    }
}
