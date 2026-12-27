// Headless behavioral tests for Recodeing's macOS local + Cloud Box windows.
//
// Compiled with `-D RECODE_WINDOW_TESTS` by `scripts/test_macos_windows.py`. All paths resolve inside
// `RECODE_MACOS_TEST_HOME`, no window is ordered onto the screen, and no network connection is made.

import Cocoa
import WebKit

private func check(
    _ condition: @autoclosure () -> Bool, _ message: String,
    file: StaticString = #fileID, line: UInt = #line
) {
    if !condition() {
        FileHandle.standardError.write(Data("FAIL (\(file):\(line)): \(message)\n".utf8))
        exit(1)
    }
}

@MainActor
private func pumpUntil(timeout: TimeInterval = 5.0, _ condition: () -> Bool) -> Bool {
    let deadline = Date().addingTimeInterval(timeout)
    while Date() < deadline {
        if condition() { return true }
        RunLoop.main.run(mode: .default, before: Date().addingTimeInterval(0.02))
    }
    return condition()
}

@MainActor
private func shutdown(_ app: AppDelegate) {
    app.cloudWindow?.close()
    let proc = app.server
    app.applicationWillTerminate(Notification(name: NSApplication.willTerminateNotification))
    proc?.waitUntilExit()
    check(app.browserRequests.isEmpty, "the headless launch requested an external browser")
    check(app.webView.url == nil && !app.webView.isLoading, "the test tried to load the mock server")
}

@main
enum CloudWindowTestRunner {
    @MainActor
    static func main() {
        let args = CommandLine.arguments
        check(args.count == 3, "usage: window-tests <phase1|phase2> <workspace-root>")
        let phase = args[1]
        let workspace = URL(fileURLWithPath: args[2], isDirectory: true)
        let projectOne = workspace.appendingPathComponent("project-one", isDirectory: true)
        let projectTwo = workspace.appendingPathComponent("project-two", isDirectory: true)

        let nsApp = NSApplication.shared
        nsApp.setActivationPolicy(.prohibited)

        let tailscaleRaw =
            "https://recodeing-cloud.tailff99bb.ts.net/#deadbeefcafebabe0123456789abcdef"
        guard let tailscaleURL = RecodeingCloud.validate(tailscaleRaw) else {
            check(false, "Tailscale URL must validate")
            return
        }

        switch phase {
        case "phase1":
            runPhase1(
                nsApp: nsApp, tailscaleURL: tailscaleURL,
                projectOne: projectOne, projectTwo: projectTwo)
        case "phase2":
            runPhase2(nsApp: nsApp, tailscaleURL: tailscaleURL, projectTwo: projectTwo)
        default:
            check(false, "unknown phase: \(phase)")
        }
    }

    @MainActor
    private static func runPhase1(
        nsApp: NSApplication, tailscaleURL: URL, projectOne: URL, projectTwo: URL
    ) {
        // Save an unreachable Tailscale Cloud Box link and an initial local project before launch.
        do {
            try RecodeingCloud.bookmark.save(tailscaleURL)
        } catch {
            check(false, "failed to save initial Tailscale bookmark: \(error)")
        }
        let attrs = try? FileManager.default.attributesOfItem(
            atPath: RecodeingCloud.bookmark.file.path)
        let mode = (attrs?[.posixPermissions] as? NSNumber)?.intValue ?? 0
        check(mode & 0o777 == 0o600, "cloud.url must have 0600 permissions, got \(String(mode, radix: 8))")
        Launch.writeProject(projectOne)

        // A delayed WebKit request can arrive after the old dashboard's origin is cleared.
        let routing = AppDelegate()
        let fragment = String(repeating: "0123456789abcdef", count: 4)
        let launch = URL(string: "http://127.0.0.1:45123/#" + fragment)!
        for origin in [nil, "http://127.0.0.1:45124", "http://127.0.0.1:45123"] {
            routing.origin = origin
            check(routing.isOwnPage(launch) == (origin == "http://127.0.0.1:45123"),
                "only the live dashboard may load inside the app")
            routing.openOutside(launch)
            check(routing.browserRequests.isEmpty, "a dashboard session link escaped to the browser")
        }
        let login = URL(string: "https://example.org/sign-in")!
        let preview = URL(string: "http://127.0.0.1:45125/preview")!
        routing.openOutside(login)
        routing.openOutside(preview)
        check(routing.browserRequests == [login, preview], "ordinary browser links must still work")

        // 1. Startup always boots the local session even when a saved Cloud Box URL exists and is unreachable.
        let app = AppDelegate()
        nsApp.delegate = app
        app.applicationDidFinishLaunching(
            Notification(name: NSApplication.didFinishLaunchingNotification))

        check(!app.window.isVisible, "test mode must not show the main window on screen")
        check(app.cloudWindow == nil, "startup must not open or block on the saved Cloud Box")
        check(
            pumpUntil { app.origin == "http://127.0.0.1:45123" && app.server?.isRunning == true },
            "local dashboard server did not start for project-one")
        check(
            app.window.title == "Recodeing — project-one",
            "unexpected initial window title: \(app.window.title)")
        check(
            RecodeingCloud.bookmark.read()?.absoluteString == tailscaleURL.absoluteString,
            "startup altered the saved Tailscale Cloud Box bookmark")
        let firstPID = app.server?.processIdentifier ?? -1
        check(firstPID > 0, "expected a running local server PID")

        // 2. Switching local projects preserves the saved Cloud Box URL.
        app.application(nsApp, open: [projectTwo])
        check(
            pumpUntil {
                app.origin == "http://127.0.0.1:45123"
                    && app.server?.isRunning == true
                    && app.server?.processIdentifier != firstPID
            },
            "switching to project-two did not start a fresh local server")
        check(
            app.window.title == "Recodeing — project-two",
            "unexpected switched window title: \(app.window.title)")
        check(
            Launch.read().directory.standardizedFileURL == projectTwo.standardizedFileURL,
            "launch.conf did not record project-two")
        check(
            RecodeingCloud.bookmark.read()?.absoluteString == tailscaleURL.absoluteString,
            "switching local projects erased or changed the saved Cloud Box URL")

        // 5. Unreachable Cloud Box in the separate cloud window shows Retry, and failing/closing it
        // never stops the local session.
        let localPID = app.server!.processIdentifier
        let localGen = app.serverGeneration

        app.openCloudBox(nil)
        guard let cloud = app.cloudWindow else {
            check(false, "openCloudBox did not create the separate CloudWindow")
            return
        }
        check(!cloud.window.isVisible, "test mode must not show the cloud window on screen")
        check(cloud.window !== app.window, "cloud window must be separate from local window")
        check(cloud.webView !== app.webView, "cloud webView must be separate from local webView")
        check(cloud.origin == "https://recodeing-cloud.tailff99bb.ts.net", "unexpected cloud origin")
        check(!cloud.panel.isHidden && cloud.webView.isHidden, "connecting panel should be shown")
        check(cloud.retry.isHidden, "Retry button should be hidden while connecting")
        check(cloud.heading.stringValue == "Opening Cloud…", "unexpected connecting heading")
        check(cloud.opening != nil, "expected an active WKNavigation while opening")

        // Simulate unreachable provisional navigation failure (e.g. Tailscale disconnected).
        let unreachable = NSError(
            domain: NSURLErrorDomain, code: NSURLErrorCannotFindHost,
            userInfo: [NSLocalizedDescriptionKey: "Host could not be resolved"])
        cloud.webView(
            cloud.webView, didFailProvisionalNavigation: cloud.opening, withError: unreachable)

        check(cloud.hasFailed, "cloud window should record failure state")
        check(!cloud.panel.isHidden && cloud.webView.isHidden, "error panel must stay visible")
        check(cloud.heading.stringValue == "Couldn’t open Cloud", "unexpected failure heading")
        check(
            cloud.detail.stringValue.contains("Tailscale")
                && cloud.detail.stringValue.contains("Your local work can continue."),
            "Tailscale failure detail should mention Tailscale and continuing local work: \(cloud.detail.stringValue)")
        check(!cloud.retry.isHidden, "Retry button must be visible when Cloud Box is unreachable")
        check(cloud.retry.title == "Retry", "expected Retry button title, got \(cloud.retry.title)")

        // Local session must still be running untouched.
        check(app.server?.isRunning == true, "local server stopped when Cloud Box failed")
        check(app.server?.processIdentifier == localPID, "local server PID changed on cloud failure")
        check(app.serverGeneration == localGen, "local server generation changed on cloud failure")

        // Clicking Retry starts a fresh connection attempt in the cloud window.
        _ = cloud.retry.target?.perform(cloud.retry.action, with: cloud.retry)
        check(!cloud.hasFailed, "Retry should clear failed flag while reconnecting")
        check(cloud.retry.isHidden, "Retry should hide during active retry")
        check(cloud.opening != nil, "Retry should create a new WKNavigation")
        check(cloud.heading.stringValue == "Opening Cloud…", "Retry should show Opening Cloud…")

        // Closing the cloud window never stops the local session or clears the saved URL.
        cloud.close()
        check(app.cloudWindow == nil, "closing cloud window should release app.cloudWindow")
        check(app.server?.isRunning == true, "closing cloud window stopped local server")
        check(app.server?.processIdentifier == localPID, "closing cloud window restarted local server")
        check(app.serverGeneration == localGen, "closing cloud window bumped serverGeneration")

        // A hung/stalled connection times out cleanly into the same Retry panel without affecting local work.
        app.showCloud(tailscaleURL, timeout: 0.05)
        guard let timedOutCloud = app.cloudWindow else {
            check(false, "showCloud did not create CloudWindow for timeout test")
            return
        }
        check(
            pumpUntil(timeout: 1.5) { timedOutCloud.hasFailed && !timedOutCloud.retry.isHidden },
            "stalled cloud connection did not transition to Retry panel on timeout")
        timedOutCloud.close()
        check(app.cloudWindow == nil, "timed-out cloud window did not close cleanly")
        check(app.server?.isRunning == true && app.server?.processIdentifier == localPID,
            "cloud timeout affected the running local server")
        check(
            RecodeingCloud.bookmark.read()?.absoluteString == tailscaleURL.absoluteString,
            "closing failed cloud window erased saved Tailscale URL")

        shutdown(app)
    }

    @MainActor
    private static func runPhase2(
        nsApp: NSApplication, tailscaleURL: URL, projectTwo: URL
    ) {
        // 3. Saved Tailscale Cloud Box URL survives app restart (fresh process).
        check(
            RecodeingCloud.bookmark.read()?.absoluteString == tailscaleURL.absoluteString,
            "saved Tailscale Cloud Box URL did not survive app restart")

        let app = AppDelegate()
        nsApp.delegate = app
        app.applicationDidFinishLaunching(
            Notification(name: NSApplication.didFinishLaunchingNotification))

        check(app.cloudWindow == nil, "restarted app must boot locally, not into Cloud Box")
        check(
            pumpUntil { app.origin == "http://127.0.0.1:45123" && app.server?.isRunning == true },
            "restarted app did not boot local dashboard server")
        check(
            app.window.title == "Recodeing — project-two",
            "restarted app did not preserve project-two: \(app.window.title)")
        let localPID = app.server!.processIdentifier

        // Opening Cloud immediately uses the persisted Tailscale bookmark.
        app.openCloudBox(nil)
        check(
            app.cloudWindow?.link.absoluteString == tailscaleURL.absoluteString,
            "openCloudBox after restart did not load saved Tailscale URL")
        app.cloudWindow?.close()

        // 4. Regular HTTPS Cloud Box URL works without requiring Tailscale.
        check(RecodeingCloud.validate("http://cloud.example.com/#token") == nil,
            "non-loopback cleartext HTTP must be rejected")
        check(RecodeingCloud.validate("https://user:pass@cloud.example.com/#token") == nil,
            "embedded URL credentials must be rejected")
        check(RecodeingCloud.validate("https://cloud.example.com/#bad token") == nil,
            "whitespace inside URL must be rejected")
        if let ipv6Loopback = RecodeingCloud.validate("http://[::1]:7842/#local-tok") {
            check(
                RecodeingCloud.origin(of: ipv6Loopback) == "http://[::1]:7842",
                "IPv6 loopback origin must preserve brackets")
        } else {
            check(false, "IPv6 loopback HTTP should validate")
        }

        let regularRaw = "https://cloud.example.com:8443/#regular-https-secret-token"
        guard let regularURL = RecodeingCloud.validate(regularRaw) else {
            check(false, "regular HTTPS Cloud Box URL must validate without Tailscale")
            return
        }
        check(
            RecodeingCloud.origin(of: regularURL) == "https://cloud.example.com:8443",
            "unexpected regular HTTPS origin")
        let regularHelp = CloudWindow.connectionHelp(for: regularURL)
        check(
            !regularHelp.contains("Tailscale")
                && regularHelp.contains("cloud.example.com")
                && regularHelp.contains("Your local work can continue."),
            "regular HTTPS connection help must not require Tailscale: \(regularHelp)")
        let deniedHelp = CloudWindow.connectionHelp(for: regularURL, httpStatus: 403)
        check(
            deniedHelp.contains("denied access") && !deniedHelp.contains("Tailscale"),
            "HTTP 403 help unexpected: \(deniedHelp)")

        do {
            try RecodeingCloud.bookmark.save(regularURL)
        } catch {
            check(false, "failed to save regular HTTPS Cloud Box URL: \(error)")
        }
        check(
            RecodeingCloud.bookmark.read()?.absoluteString == regularRaw,
            "regular HTTPS Cloud Box URL did not round-trip through bookmark")

        app.openCloudBox(nil)
        guard let cloud = app.cloudWindow, let nav = cloud.opening else {
            check(false, "openCloudBox did not open regular HTTPS CloudWindow")
            return
        }
        check(cloud.origin == "https://cloud.example.com:8443", "unexpected cloudWindow.origin")

        // Simulate successful load of the regular HTTPS Cloud Box.
        cloud.webView(cloud.webView, didFinish: nav)
        check(!cloud.hasFailed, "connected regular HTTPS window must not be marked failed")
        check(cloud.panel.isHidden && !cloud.webView.isHidden,
            "connected regular HTTPS window must hide error panel and show webView")
        check(cloud.opening == nil, "completed navigation must clear opening state")

        // Simulate a reload that fails later; verify Retry appears and local session never stops.
        cloud.reload()
        check(cloud.opening != nil, "reload on visible webView must track opening navigation")
        let dropped = NSError(domain: NSURLErrorDomain, code: NSURLErrorNetworkConnectionLost)
        cloud.webView(cloud.webView, didFailProvisionalNavigation: cloud.opening, withError: dropped)
        check(cloud.hasFailed && !cloud.retry.isHidden && !cloud.panel.isHidden,
            "failed reload must surface the Retry panel")
        check(
            !cloud.detail.stringValue.contains("Tailscale"),
            "failed regular HTTPS panel must not demand Tailscale")
        check(app.server?.isRunning == true && app.server?.processIdentifier == localPID,
            "local server must remain untouched throughout regular HTTPS cloud lifecycle")

        // Backgrounded local attention badge rules: silent when active, '!' on approval, '1' on completion, clear resets.
        check(
            RecodeMenuBarController.attentionBadge(forKind: "approval", isActive: true) == nil,
            "focused app must never badge Dock on approval")
        check(
            RecodeMenuBarController.attentionBadge(forKind: "completed", isActive: true) == nil,
            "focused app must never badge Dock on turn completion")
        check(
            RecodeMenuBarController.attentionBadge(forKind: "approval", isActive: false) == "!",
            "backgrounded approval must badge '!'")
        check(
            RecodeMenuBarController.attentionBadge(forKind: "completed", isActive: false) == "1",
            "backgrounded completion must badge '1'")
        check(
            RecodeMenuBarController.attentionBadge(
                forKind: "completed", isActive: false, currentBadge: "!") == "!",
            "approval '!' badge must take priority over completion '1'")
        check(
            RecodeMenuBarController.attentionBadge(
                forKind: "clear", isActive: false, currentBadge: "!") == nil,
            "clear must remove pending attention badge")

        shutdown(app)
    }
}
