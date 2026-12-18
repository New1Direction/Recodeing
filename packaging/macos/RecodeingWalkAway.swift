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
        default:
            break
        }
    }
}
