// Ambient macOS Presence for Recodeing:
// 1) Native `NSStatusBar` Menu Bar Orb (`◉`) showing active remote agents, live tool runs, and runtime alerts.
// 2) Global floating Quick-Prompt & remote agent launcher panel (`NSPanel`).
// 3) Native macOS completion notifications (`UNUserNotificationCenter`) when background remote agents finish.

import Cocoa
import UserNotifications
import WebKit

final class RecodeMenuBarController: NSObject, UNUserNotificationCenterDelegate {
    static let shared = RecodeMenuBarController()

    private weak var appDelegate: AppDelegate?
    private var statusItem: NSStatusItem?
    private var statusMenu: NSMenu?
    private var summaryItem: NSMenuItem?
    private var toolItem: NSMenuItem?
    private var updateItem: NSMenuItem?
    private var quickPanel: NSPanel?
    private var quickInput: NSTextField?

    private var origin: String?
    private var token: String = ""
    private var pollTimer: Timer?
    private var pollTicks: Int = 0
    private var hasPendingUpdate = false
    private var orbStates: [String: String] = [:]
    private var lastRunningOrbs: Int = 0
    private var pendingAttentionBadge: String?
    private var notificationsAuthorized = false

    func install(delegate: AppDelegate) {
        appDelegate = delegate
        guard statusItem == nil else { return }

        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        if let button = item.button {
            button.title = "◉"
            button.toolTip = "Recodeing Studio — Quick Prompt, remote agents & Live Status"
        }

        let menu = NSMenu()
        let summary = NSMenuItem(title: "Recodeing · Starting…", action: nil, keyEquivalent: "")
        summary.isEnabled = false
        menu.addItem(summary)
        summaryItem = summary

        let tool = NSMenuItem(title: "Idle — ready for tasks", action: nil, keyEquivalent: "")
        tool.isEnabled = false
        menu.addItem(tool)
        toolItem = tool

        menu.addItem(.separator())

        let quick = NSMenuItem(
            title: "Quick Prompt / Launch remote agent…",
            action: #selector(openQuickPromptPanel(_:)),
            keyEquivalent: "k")
        quick.keyEquivalentModifierMask = [.command, .shift]
        quick.target = self
        menu.addItem(quick)

        let newApp = NSMenuItem(
            title: "Create New App (Live Split)…",
            action: #selector(triggerNewApp(_:)),
            keyEquivalent: "")
        newApp.image = NSImage(systemSymbolName: "plus.square", accessibilityDescription: nil)
        newApp.target = self
        menu.addItem(newApp)

        let snap = NSMenuItem(
            title: "Snap Screen & Draw-Over…",
            action: #selector(triggerScreenAnnotate(_:)),
            keyEquivalent: "s")
        snap.image = NSImage(systemSymbolName: "viewfinder", accessibilityDescription: nil)
        snap.keyEquivalentModifierMask = [.command, .shift]
        snap.target = self
        menu.addItem(snap)

        let bakeoff = NSMenuItem(
            title: "2x Parallel Bake-Off…",
            action: #selector(triggerBakeoff(_:)),
            keyEquivalent: "")
        bakeoff.image = NSImage(systemSymbolName: "rectangle.split.2x1", accessibilityDescription: nil)
        bakeoff.target = self
        menu.addItem(bakeoff)

        let ship = NSMenuItem(
            title: "Ship & Publish…",
            action: #selector(triggerShip(_:)),
            keyEquivalent: "")
        ship.image = NSImage(systemSymbolName: "arrow.up.circle", accessibilityDescription: nil)
        ship.target = self
        menu.addItem(ship)

        menu.addItem(.separator())

        let showWin = NSMenuItem(
            title: "Open Recodeing Window",
            action: #selector(bringMainWindowFront(_:)),
            keyEquivalent: "")
        showWin.target = self
        menu.addItem(showWin)

        let upd = NSMenuItem(
            title: "Check for Updates…",
            action: #selector(triggerUpdateAction(_:)),
            keyEquivalent: "")
        upd.target = self
        menu.addItem(upd)
        updateItem = upd

        let quitItem = NSMenuItem(
            title: "Quit Recodeing",
            action: #selector(quitApp(_:)),
            keyEquivalent: "q")
        quitItem.target = self
        menu.addItem(quitItem)

        item.menu = menu
        statusItem = item
        statusMenu = menu

        NotificationCenter.default.addObserver(
            self,
            selector: #selector(appDidBecomeActive(_:)),
            name: NSApplication.didBecomeActiveNotification,
            object: nil)

        requestNotificationPermissionIfBundled()
    }

    func connect(origin: String, token: String) {
        self.origin = origin
        self.token = token
        self.pollTicks = 0
        orbStates.removeAll()
        summaryItem?.title = "Recodeing · Connected"
        pollTimer?.invalidate()
        pollTimer = Timer.scheduledTimer(withTimeInterval: 4.0, repeats: true) { [weak self] _ in
            self?.pollLiveStatus()
        }
        pollLiveStatus()
    }

    private func requestNotificationPermissionIfBundled() {
        guard Bundle.main.bundleIdentifier != nil else { return }
        let center = UNUserNotificationCenter.current()
        center.delegate = self
        center.requestAuthorization(options: [.alert, .sound, .badge]) {
            [weak self] granted, _ in
            DispatchQueue.main.async {
                self?.notificationsAuthorized = granted
            }
        }
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        DispatchQueue.main.async { [weak self] in
            self?.bringMainWindowFront(nil)
            completionHandler()
        }
    }

    static func attentionBadge(forKind kind: String, isActive: Bool, currentBadge: String? = nil) -> String? {
        if kind == "clear" { return nil }
        guard !isActive else { return currentBadge }
        switch kind {
        case "approval":
            return "!"
        case "completed", "failed":
            return currentBadge == "!" ? "!" : "1"
        default:
            return currentBadge
        }
    }

    func handleLocalAttention(kind: String, title: String, body: String) {
        if kind == "clear" {
            clearAttentionBadge()
            return
        }
        guard !NSApp.isActive else { return }
        guard let badge = Self.attentionBadge(
            forKind: kind,
            isActive: false,
            currentBadge: pendingAttentionBadge)
        else { return }
        pendingAttentionBadge = badge
        applyDockBadge(badge)
        updateBadge(runningOrbs: lastRunningOrbs)
        if kind == "approval", NSApp.activationPolicy() == .regular {
            _ = NSApp.requestUserAttention(.informationalRequest)
        }
        postCompletionNotification(title: title, body: body)
    }

    @objc private func appDidBecomeActive(_ notification: Notification) {
        clearAttentionBadge()
    }

    private func clearAttentionBadge() {
        guard pendingAttentionBadge != nil else { return }
        pendingAttentionBadge = nil
        applyDockBadge(nil)
        updateBadge(runningOrbs: lastRunningOrbs)
    }

    private func applyDockBadge(_ label: String?) {
        guard NSApp.activationPolicy() == .regular else { return }
        NSApp.dockTile.badgeLabel = label
    }

    private func postCompletionNotification(title: String, body: String) {
        guard Bundle.main.bundleIdentifier != nil, notificationsAuthorized else { return }
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.sound = .default
        let req = UNNotificationRequest(
            identifier: "recode-\(UUID().uuidString)",
            content: content,
            trigger: nil)
        UNUserNotificationCenter.current().add(req, withCompletionHandler: nil)
    }

    private func pollLiveStatus() {
        guard origin != nil, !token.isEmpty else { return }
        fetchJSON(path: "/api/orbs") { [weak self] json in
            guard let self, let orbs = json?["orbs"] as? [[String: Any]] else { return }
            var runningCount = 0
            for orb in orbs {
                guard let id = orb["id"] as? String,
                    let status = orb["status"] as? String
                else { continue }
                let title = (orb["title"] as? String) ?? id
                if status == "RUNNING" || status == "QUEUED" {
                    runningCount += 1
                }
                if let previous = self.orbStates[id],
                    previous == "RUNNING" || previous == "QUEUED",
                    status != previous
                {
                    let label = status == "FAILED" ? "Remote agent failed" : "Remote agent ready"
                    self.postCompletionNotification(
                        title: label,
                        body: "\(title) finished with status \(status).")
                }
                self.orbStates[id] = status
            }
            self.updateBadge(runningOrbs: runningCount)
        }

        fetchJSON(path: "/api/tools/stream") { [weak self] json in
            guard let self else { return }
            let running = (json?["running"] as? Bool) ?? false
            let cmd = (json?["command"] as? String) ?? ""
            if running && !cmd.isEmpty {
                let clipped = String(cmd.prefix(44))
                self.toolItem?.title = "● Running: \(clipped)"
            } else {
                self.toolItem?.title = "Idle — ready for tasks"
            }
        }

        let shouldCheckUpdate = (pollTicks % 15 == 0)
        pollTicks += 1
        if shouldCheckUpdate {
            fetchJSON(path: "/api/update/status") { [weak self] json in
                guard let self, let json else { return }
                let avail = (json["update_available"] as? Bool) ?? false
                let appOutdated = (json["mac_app_outdated"] as? Bool) ?? false
                let latest = (json["latest_version"] as? String)
                    ?? (json["current_version"] as? String)
                    ?? "latest"
                if avail || appOutdated {
                    self.hasPendingUpdate = true
                    self.updateItem?.title = "1-Click Update to \(latest)…"
                } else {
                    self.hasPendingUpdate = false
                    self.updateItem?.title = "Check for Updates…"
                }
            }
        }
    }

    private func updateBadge(runningOrbs: Int) {
        lastRunningOrbs = runningOrbs
        let winTitle = appDelegate?.window?.title ?? "Recodeing"
        summaryItem?.title = runningOrbs > 0
            ? "\(winTitle) · \(runningOrbs) remote agent(s) active"
            : winTitle
        if pendingAttentionBadge == "!" {
            statusItem?.button?.title = "◉ !"
        } else {
            statusItem?.button?.title = runningOrbs > 0 ? "◉ \(runningOrbs)" : "◉"
        }
    }

    private func fetchJSON(path: String, completion: @escaping ([String: Any]?) -> Void) {
        guard let origin, let url = URL(string: origin + path) else {
            completion(nil)
            return
        }
        var req = URLRequest(url: url)
        req.timeoutInterval = 3.0
        if !token.isEmpty {
            req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        URLSession.shared.dataTask(with: req) { data, resp, _ in
            guard let http = resp as? HTTPURLResponse, http.statusCode == 200,
                let data,
                let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
            else {
                DispatchQueue.main.async { completion(nil) }
                return
            }
            DispatchQueue.main.async { completion(obj) }
        }.resume()
    }

    @objc func bringMainWindowFront(_ sender: Any?) {
        guard let win = appDelegate?.window else { return }
        if win.isMiniaturized { win.deminiaturize(nil) }
        win.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    private func runPageJS(_ js: String) {
        bringMainWindowFront(nil)
        appDelegate?.webView?.evaluateJavaScript(js, completionHandler: nil)
    }

    @objc private func triggerNewApp(_ sender: Any?) {
        runPageJS("window.RecodeAppCreator && window.RecodeAppCreator.openNewApp('');")
    }

    @objc private func triggerScreenAnnotate(_ sender: Any?) {
        runPageJS("window.RecodeVisualIntake && window.RecodeVisualIntake.snapScreenAndAnnotate();")
    }

    @objc private func triggerBakeoff(_ sender: Any?) {
        runPageJS("window.RecodeBakeoff && window.RecodeBakeoff.openModal('');")
    }

    @objc private func triggerShip(_ sender: Any?) {
        runPageJS("window.RecodeShip && window.RecodeShip.openModal('app');")
    }

    @objc private func triggerUpdateAction(_ sender: Any?) {
        if hasPendingUpdate {
            runPageJS("window.RecodeStudioHub && window.RecodeStudioHub.applyOneClickUpdate();")
        } else {
            runPageJS(
                "window.RecodeStudioHub && window.RecodeStudioHub.checkForUpdates({ refresh: true, notifyUpToDate: true });"
            )
        }
    }

    @objc private func openQuickPromptPanel(_ sender: Any?) {
        if quickPanel == nil {
            let panel = NSPanel(
                contentRect: NSRect(x: 0, y: 0, width: 520, height: 150),
                styleMask: [.titled, .closable, .utilityWindow],
                backing: .buffered,
                defer: false)
            panel.title = "Recodeing Quick Prompt & remote agent"
            panel.isFloatingPanel = true
            panel.level = .floating
            panel.appearance = NSAppearance(named: .darkAqua)
            panel.center()

            let container = NSView(frame: NSRect(x: 0, y: 0, width: 520, height: 150))
            let label = NSTextField(
                labelWithString: "Send a prompt to Main Chat (or steer a running turn) or start a remote agent:")
            label.frame = NSRect(x: 18, y: 112, width: 484, height: 20)
            label.font = NSFont.systemFont(ofSize: 12, weight: .medium)

            let input = NSTextField(frame: NSRect(x: 18, y: 66, width: 484, height: 34))
            input.placeholderString = "Describe a feature, fix, or a task for a remote agent…"
            input.font = NSFont.systemFont(ofSize: 13)
            quickInput = input

            let chatBtn = NSButton(
                title: "Send / Steer Chat ↵",
                target: self,
                action: #selector(submitQuickToChat(_:)))
            chatBtn.bezelStyle = .rounded
            chatBtn.keyEquivalent = "\r"
            chatBtn.frame = NSRect(x: 332, y: 18, width: 170, height: 32)

            let orbBtn = NSButton(
                title: "Launch remote agent",
                target: self,
                action: #selector(submitQuickToOrb(_:)))
            orbBtn.bezelStyle = .rounded
            orbBtn.frame = NSRect(x: 156, y: 18, width: 168, height: 32)

            container.addSubview(label)
            container.addSubview(input)
            container.addSubview(orbBtn)
            container.addSubview(chatBtn)
            panel.contentView = container
            quickPanel = panel
        }
        NSApp.activate(ignoringOtherApps: true)
        quickPanel?.makeKeyAndOrderFront(nil)
        if let input = quickInput {
            quickPanel?.makeFirstResponder(input)
        }
    }

    @objc private func submitQuickToChat(_ sender: Any?) {
        guard let text = quickInput?.stringValue.trimmingCharacters(in: .whitespacesAndNewlines),
            !text.isEmpty
        else { return }
        quickInput?.stringValue = ""
        quickPanel?.orderOut(nil)
        guard let encoded = try? JSONSerialization.data(withJSONObject: [text]),
            let jsonArr = String(data: encoded, encoding: .utf8)
        else { return }
        runPageJS(
            "(() => { const t = (\(jsonArr))[0]; if (window.RecodeLiveSteer) { window.RecodeLiveSteer.steerNow(t); } })()"
        )
    }

    @objc private func submitQuickToOrb(_ sender: Any?) {
        guard let prompt = quickInput?.stringValue.trimmingCharacters(in: .whitespacesAndNewlines),
            !prompt.isEmpty,
            let origin,
            let request = AgentStart.request(origin: origin, token: token, prompt: prompt)
        else { return }
        quickInput?.stringValue = ""
        quickPanel?.orderOut(nil)
        URLSession.shared.dataTask(with: request) { [weak self] data, response, error in
            let problem = AgentStart.problem(data, response, error)
            DispatchQueue.main.async {
                self?.pollLiveStatus()
                if let problem { self?.showStartProblem(problem, prompt: prompt) }
            }
        }.resume()
    }

    /// Say what went wrong, and put the task back in the box.
    private func showStartProblem(_ problem: AgentStart.Problem, prompt: String) {
        openQuickPromptPanel(nil)
        if quickInput?.stringValue.isEmpty == true { quickInput?.stringValue = prompt }
        let alert = NSAlert()
        alert.messageText = problem.title
        alert.informativeText = problem.detail
        alert.runModal()
    }

    @objc private func quitApp(_ sender: Any?) {
        NSApp.terminate(sender)
    }
}
