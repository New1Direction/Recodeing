// A remote dashboard has a window of its own. It gets no Mac workspace message handlers,
// no local session link, and no access to the process running the local dashboard.
import Cocoa
import WebKit

@MainActor
final class CloudWindow: NSObject, NSWindowDelegate, WKNavigationDelegate {
    nonisolated static let defaultTimeout: TimeInterval = 15
    let window: NSWindow
    let webView: WKWebView
    let origin: String?
    let link: URL
    let heading = NSTextField(labelWithString: "")
    let detail = NSTextField(wrappingLabelWithString: "")
    let panel = NSStackView()
    let retry = NSButton()
    let settings = NSButton()
    private weak var app: AppDelegate?
    private let symbol = NSImageView()
    private let requestTimeout: TimeInterval
    private(set) var opening: WKNavigation?
    private(set) var hasFailed = false
    private var deadline: DispatchWorkItem?

    init(url: URL, app: AppDelegate, timeout: TimeInterval = CloudWindow.defaultTimeout) {
        link = url
        origin = RecodeingCloud.origin(of: url)
        self.app = app
        requestTimeout = timeout
        let frame = NSRect(x: 0, y: 0, width: 1140, height: 760)
        window = NSWindow(
            contentRect: frame, styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        webView = WKWebView(frame: frame, configuration: configuration)
        super.init()

        window.title = "Recodeing Cloud — \(url.host ?? "Cloud Box")"
        window.minSize = NSSize(width: 720, height: 480)
        window.appearance = NSAppearance(named: .darkAqua)
        window.backgroundColor = .windowBackgroundColor
        window.isReleasedWhenClosed = false
        window.tabbingMode = .disallowed
        window.delegate = self
        window.center()
        recodeConfigureWindowAutosave(window, name: "RecodeingCloudWindow")
        window.setAccessibilityIdentifier("RecodeingCloudWindow")
        webView.setAccessibilityLabel("Cloud Box dashboard")
        webView.autoresizingMask = [.width, .height]
        webView.navigationDelegate = self
        webView.uiDelegate = app
        webView.isHidden = true

        let content = NSView(frame: frame)
        content.addSubview(webView)
        heading.font = .systemFont(ofSize: 21, weight: .semibold)
        detail.textColor = .secondaryLabelColor
        detail.alignment = .center
        detail.font = .systemFont(ofSize: 14)
        detail.maximumNumberOfLines = 0
        symbol.symbolConfiguration = NSImage.SymbolConfiguration(pointSize: 36, weight: .regular)
        symbol.contentTintColor = .controlAccentColor
        retry.title = "Retry"
        retry.setAccessibilityIdentifier("CloudRetryButton")
        retry.target = self
        retry.action = #selector(connect)
        retry.keyEquivalent = "\r"
        settings.title = "Cloud Settings…"
        settings.target = app
        settings.action = #selector(AppDelegate.cloudSettings(_:))
        let local = NSButton(
            title: "Show Local Mac", target: app, action: #selector(AppDelegate.showLocalMac(_:)))
        let actions = NSStackView(views: [local, settings, retry])
        actions.spacing = 10
        panel.orientation = .vertical
        panel.alignment = .centerX
        panel.spacing = 12
        for view in [symbol, heading, detail, actions] { panel.addArrangedSubview(view) }
        panel.setCustomSpacing(22, after: detail)
        panel.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(panel)
        NSLayoutConstraint.activate([
            panel.centerXAnchor.constraint(equalTo: content.centerXAnchor),
            panel.centerYAnchor.constraint(equalTo: content.centerYAnchor),
            detail.widthAnchor.constraint(equalToConstant: 440),
        ])
        window.contentView = content
    }

    func show() {
        if window.isMiniaturized { window.deminiaturize(nil) }
        recodeOrderFront(window)
    }

    func close() {
        cleanup()
        window.close()
    }

    func windowWillClose(_ notification: Notification) {
        cleanup()
    }

    private func cleanup() {
        cancelOpening()
        webView.navigationDelegate = nil
        webView.uiDelegate = nil
        webView.stopLoading()
        if app?.cloudWindow === self { app?.cloudWindow = nil }
    }

    func reload() {
        guard !webView.isHidden else {
            connect()
            return
        }
        cancelOpening()
        guard let navigation = webView.reload() else {
            connect()
            return
        }
        opening = navigation
        scheduleDeadline(for: navigation)
    }

    @objc func connect() {
        cancelOpening()
        webView.stopLoading()
        showPanel(failed: false)
        #if RECODE_WINDOW_TESTS
            // WebKit must create the navigation. The test supplies the delegate callbacks.
            webView.navigationDelegate = nil
            let load = webView.loadHTMLString("", baseURL: nil)
        #else
            let request = URLRequest(url: link, timeoutInterval: requestTimeout)
            let load = webView.load(request)
        #endif
        guard let navigation = load else {
            showPanel(failed: true)
            return
        }
        opening = navigation
        scheduleDeadline(for: navigation)
    }

    private func scheduleDeadline(for navigation: WKNavigation) {
        // A stalled load can outlive the request timeout. Never let an old attempt interrupt
        // the next one, or an already connected dashboard.
        let timeout = DispatchWorkItem { [weak self, weak navigation] in
            guard let self, let navigation, self.opening === navigation else { return }
            self.fail()
        }
        deadline = timeout
        DispatchQueue.main.asyncAfter(deadline: .now() + requestTimeout, execute: timeout)
    }

    private func cancelOpening() {
        deadline?.cancel()
        deadline = nil
        opening = nil
    }

    private func fail(httpStatus: Int? = nil) {
        cancelOpening()
        webView.stopLoading()
        showPanel(failed: true, httpStatus: httpStatus)
    }

    private func showPanel(failed: Bool, httpStatus: Int? = nil) {
        hasFailed = failed
        webView.isHidden = true
        panel.isHidden = false
        retry.isHidden = !failed
        settings.isHidden = false
        symbol.image = NSImage(
            systemSymbolName: failed ? "icloud.slash" : "icloud", accessibilityDescription: nil)
        heading.stringValue = failed ? "Couldn’t open Cloud" : "Opening Cloud…"
        detail.stringValue = failed ? Self.connectionHelp(for: link, httpStatus: httpStatus)
            : "Connecting to \(link.host ?? "your Cloud Box"). You can keep working on this Mac."
    }

    nonisolated static func connectionHelp(for url: URL, httpStatus: Int? = nil) -> String {
        let host = url.host ?? "your Cloud Box"
        if let httpStatus {
            if [401, 403].contains(httpStatus) {
                return "\(host) denied access. Check your private link in Cloud Settings."
            }
            return "\(host) returned HTTP \(httpStatus). Check the address or try again later."
        }
        if host.lowercased().hasSuffix(".ts.net") {
            return "Check that Tailscale is connected and \(host) is online. Your local work can continue."
        }
        return "Check your connection and the address for \(host). Your local work can continue."
    }

    // Only this window changes when its connection succeeds, fails, or times out.
    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard let opening, navigation === opening else { return }
        cancelOpening()
        hasFailed = false
        panel.isHidden = true
        webView.isHidden = false
        window.makeFirstResponder(webView)
    }

    func webView(
        _ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!,
        withError error: Error
    ) {
        if let opening, navigation == nil || navigation === opening { fail() }
    }

    func webView(
        _ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error
    ) {
        if let opening, navigation == nil || navigation === opening { fail() }
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) { fail() }

    func webView(
        _ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        guard let url = action.request.url else { return decisionHandler(.cancel) }
        if action.shouldPerformDownload {
            decisionHandler(.download)
        } else if action.targetFrame?.isMainFrame == false || RecodeingCloud.origin(of: url) == origin {
            decisionHandler(.allow)
        } else {
            if action.navigationType == .linkActivated { app?.openOutside(url) }
            decisionHandler(.cancel)
        }
    }

    func webView(
        _ webView: WKWebView, decidePolicyFor response: WKNavigationResponse,
        decisionHandler: @escaping (WKNavigationResponsePolicy) -> Void
    ) {
        if response.isForMainFrame, let http = response.response as? HTTPURLResponse,
            http.statusCode >= 400, opening != nil
        {
            decisionHandler(.cancel)
            fail(httpStatus: http.statusCode)
            return
        }
        decisionHandler(response.canShowMIMEType ? .allow : .download)
    }

    func webView(
        _ webView: WKWebView, navigationAction: WKNavigationAction,
        didBecome download: WKDownload
    ) { download.delegate = app }

    func webView(
        _ webView: WKWebView, navigationResponse: WKNavigationResponse,
        didBecome download: WKDownload
    ) { download.delegate = app }
}
