// Walk Away native macOS helpers for Field (Recodeing.app):
// 1. Expanded local CLI search PATH (`claude`, `codex`, `opencode`, `git`, `gh`).
// 2. Native NSPasteboard retina PNG copy and NSSavePanel export for Pressings Proof Cards.

import Cocoa

#if !RECODE_WINDOW_TESTS
@main
enum RecodeingEntryPoint {
    static func main() {
        let app = NSApplication.shared
        let delegate = AppDelegate()
        app.delegate = delegate
        app.setActivationPolicy(.regular)
        app.run()
    }
}
#endif

enum RecodeingWalkAwayBridge {
    /// Standard local tool directories so Dock-launched Field detects `claude`, `codex`,
    /// `opencode`, `git`, and `gh` without hand-edited shell profiles.
    static func expandedSearchPath(home: String) -> String {
        [
            "\(home)/.local/bin",
            "\(home)/.bun/bin",
            "\(home)/.cargo/bin",
            "\(home)/.opencode/bin",
            "\(home)/.npm-global/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
        ].joined(separator: ":")
    }

    /// Handle Walk Away native actions posted from the dashboard via `recodeWindow`.
    static func handleAction(_ action: String, payload: [String: Any], window: NSWindow) {
        switch action {
        case "copyProofCardPng":
            guard let b64 = payload["base64"] as? String,
                let data = Data(base64Encoded: b64),
                !data.isEmpty
            else { return }
            let pasteboard = NSPasteboard.general
            pasteboard.clearContents()
            pasteboard.setData(data, forType: .png)
            if let image = NSImage(data: data) {
                pasteboard.writeObjects([image])
            }
        case "saveProofCardPng":
            guard let b64 = payload["base64"] as? String,
                let data = Data(base64Encoded: b64),
                !data.isEmpty
            else { return }
            let rawName = (payload["filename"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
            let suggested = (rawName?.isEmpty == false ? rawName! : "recode-proof-card.png")
            let panel = NSSavePanel()
            panel.nameFieldStringValue = suggested
            panel.canCreateDirectories = true
            panel.beginSheetModal(for: window) { response in
                guard response == .OK, let dest = panel.url else { return }
                try? data.write(to: dest, options: .atomic)
            }
        case "localAttention":
            let kind = (payload["kind"] as? String) ?? ""
            let title = (payload["title"] as? String) ?? "Recodeing"
            let body = (payload["body"] as? String) ?? ""
            RecodeMenuBarController.shared.handleLocalAttention(
                kind: kind, title: title, body: body)
        default:
            break
        }
    }
}

extension AppDelegate {
    /// `recode press stop`. Pressings keeps serving pages after Recodeing quits, so this is how
    /// to stop it from the app. Opening Recodeing again starts it again.
    @objc func stopServingPressings(_ sender: Any?) {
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

    /// Triggers the live 1-Click Self-Update check inside the Studio UI.
    @objc func checkForUpdatesFromMenu(_ sender: Any?) {
        if window.isMiniaturized { window.deminiaturize(nil) }
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        webView?.evaluateJavaScript(
            "window.RecodeStudioHub && window.RecodeStudioHub.checkForUpdates({ refresh: true, notifyUpToDate: true });",
            completionHandler: nil)
    }

    /// Stops the child server and relaunches the newly updated `Recodeing.app` bundle in 1 click.
    func relaunchUpdatedApp(requestedPath: String?) {
        let fm = FileManager.default
        let userApps = recodeHomeDirectory().appendingPathComponent("Applications").standardizedFileURL.path
        let allowedParents: Set<String> = [userApps, "/Applications"]

        var targetBundle: URL?
        if let raw = requestedPath?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty {
            let candidate = URL(fileURLWithPath: raw).standardizedFileURL
            let parent = candidate.deletingLastPathComponent().path
            let exePath = candidate.appendingPathComponent("Contents/MacOS/Recodeing").path
            if candidate.lastPathComponent == "Recodeing.app"
                && allowedParents.contains(parent)
                && fm.isExecutableFile(atPath: exePath)
            {
                targetBundle = candidate
            }
        }
        if targetBundle == nil {
            let current = Bundle.main.bundleURL.standardizedFileURL
            if current.pathExtension == "app"
                && fm.isExecutableFile(atPath: current.appendingPathComponent("Contents/MacOS/Recodeing").path)
            {
                targetBundle = current
            }
        }

        guard let appURL = targetBundle else {
            tell("Update Installed", "Quit and reopen Recodeing to finish switching to the updated build.")
            return
        }

        stopServer()
        let helper = Process()
        helper.executableURL = URL(fileURLWithPath: "/bin/sh")
        helper.arguments = ["-c", "sleep 0.4; /usr/bin/open -n \"$1\"", "recode-relaunch", appURL.path]
        helper.standardInput = FileHandle.nullDevice
        helper.standardOutput = FileHandle.nullDevice
        helper.standardError = FileHandle.nullDevice
        try? helper.run()
        NSApp.terminate(nil)
    }
}
