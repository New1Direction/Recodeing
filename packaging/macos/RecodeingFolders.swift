// The folder that Recodeing works in: choosing one, the recent ones in the File menu, and the change.

import Cocoa
import WebKit

extension AppDelegate {
    @objc func openProjectPanel(_ sender: Any?) {
        showLocalMac(nil)
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = "Open"
        panel.message = "Choose any folder to work in"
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

    func rebuildRecentMenu() {
        guard let recentMenu else { return }
        recentMenu.removeAllItems()
        let projects = loadRecentProjects()
        if projects.isEmpty {
            let empty = NSMenuItem(title: "No Recent Folders", action: nil, keyEquivalent: "")
            empty.isEnabled = false
            recentMenu.addItem(empty)
            return
        }
        for url in projects {
            let item = NSMenuItem(
                title: "\(url.lastPathComponent), \(url.path)",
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

    func switchProject(to directory: URL) {
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: directory.path, isDirectory: &isDir),
            isDir.boolValue
        else { return }
        showLocalMac(nil)
        // The page changes the folder itself, and asks before that ends the work of an agent. It then
        // says which folder is open with "syncWorkspace".
        guard server?.isRunning == true, !webView.isHidden else { return startServer(in: directory) }
        webView.callAsyncJavaScript(
            "return await globalThis.recodeSwitchWorkspace(path)",
            arguments: ["path": directory.path], in: nil, in: .page
        ) { [weak self] result in
            // A page that cannot do it: the server starts again there.
            if case .failure = result { self?.startServer(in: directory) }
        }
    }
}
