// The Recodeing window's web view: what it may load, what opens in the browser instead, the
// page's open, alert and confirm panels, the microphone prompt, and downloads.

import Cocoa
import WebKit

extension AppDelegate {
    /// Keep the shortcut in the native shell so a browser or an older remote dashboard never
    /// needs a Mac-specific URL. Only a real click in the local window opens the cloud window.
    func addCloudButton(to controller: WKUserContentController) {
        let source = """
            (() => {
              const anchor = document.querySelector(".rail #vault-trigger, .rail #perm-trigger, .rail .rail-footer");
              if (!anchor || document.getElementById("open-cloud-box")) return;
              const button = document.createElement("button");
              button.type = "button";
              button.className = "rail-guard-pill";
              button.id = "open-cloud-box";
              button.title = "Open Cloud in a separate window (⇧⌘K)";
              button.setAttribute("aria-label", "Open Cloud");
              button.innerHTML = '<svg class="rail-note-icon rail-glyph" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true"><path d="M6.5 18.5a5 5 0 0 1-.2-10 6.5 6.5 0 0 1 12.5 1.7 4.2 4.2 0 0 1-.5 8.3Z"/></svg><span>Open Cloud</span>';
              button.addEventListener("click", event => {
                if (event.isTrusted) window.webkit.messageHandlers.openCloud.postMessage("open");
              });
              anchor.before(button);
            })();
            """
        controller.add(self, contentWorld: .defaultClient, name: "openCloud")
        controller.addUserScript(WKUserScript(
            source: source, injectionTime: .atDocumentEnd, forMainFrameOnly: true, in: .defaultClient))
    }

    // MARK: Page

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        status.isHidden = true
        restartButton?.isHidden = true
        webView.isHidden = false
        window.makeFirstResponder(webView)
    }

    func webView(
        _ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!,
        withError error: Error
    ) {
        show(problem: "The Recodeing window could not load: \(error.localizedDescription)")
    }

    /// True for Recodeing's own page (its origin, or about:, blob: and data: frames it makes).
    func isOwnPage(_ url: URL?) -> Bool {
        guard let url, let origin else { return false }
        if url.scheme == "about" || url.scheme == "blob" || url.scheme == "data" { return true }
        return url.absoluteString == origin || url.absoluteString.hasPrefix(origin + "/")
    }

    func openOutside(_ url: URL?) {
        guard let url, url.scheme == "https" || url.scheme == "http" else { return }
        // WebKit may deliver the previous launch after a project switch cleared its origin.
        // A dashboard session link belongs only in the app, even when its server is gone.
        let address = url.absoluteString
        let range = NSRange(address.startIndex..., in: address)
        guard dashboardLinkPattern.firstMatch(in: address, options: .anchored, range: range) == nil
        else { return }
        #if RECODE_WINDOW_TESTS
            browserRequests.append(url)
        #else
            NSWorkspace.shared.open(url)
        #endif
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
        if isMainFrame, webView === self.webView, let url = navigationAction.request.url, url.isFileURL {
            var isDir: ObjCBool = false
            if FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue {
                DispatchQueue.main.async { [weak self] in
                    self?.switchProject(to: url)
                }
                decisionHandler(.cancel)
                return
            }
        }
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
        panel.beginSheetModal(for: webView.window ?? window) { response in
            completionHandler(response == .OK ? panel.urls : nil)
        }
    }

    func webView(
        _ webView: WKWebView, runJavaScriptAlertPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping () -> Void
    ) {
        let alert = NSAlert()
        alert.messageText = message
        alert.beginSheetModal(for: webView.window ?? window) { _ in completionHandler() }
    }

    func webView(
        _ webView: WKWebView, runJavaScriptConfirmPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping (Bool) -> Void
    ) {
        let alert = NSAlert()
        alert.messageText = message
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: webView.window ?? window) { response in
            completionHandler(response == .alertFirstButtonReturn)
        }
    }

    func webView(
        _ webView: WKWebView, runJavaScriptTextInputPanelWithPrompt prompt: String,
        defaultText: String?, initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping (String?) -> Void
    ) {
        let alert = NSAlert()
        alert.messageText = prompt
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Cancel")
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 320, height: 24))
        field.stringValue = defaultText ?? ""
        alert.accessoryView = field
        alert.window.initialFirstResponder = field
        alert.beginSheetModal(for: webView.window ?? window) { response in
            completionHandler(response == .alertFirstButtonReturn ? field.stringValue : nil)
        }
    }

    /// The microphone button. Only Recodeing's own page may ask; macOS still asks the person.
    func webView(
        _ webView: WKWebView, requestMediaCapturePermissionFor securityOrigin: WKSecurityOrigin,
        initiatedByFrame frame: WKFrameInfo, type: WKMediaCaptureType,
        decisionHandler: @escaping (WKPermissionDecision) -> Void
    ) {
        let expected = webView === self.webView ? origin
            : (webView === cloudWindow?.webView ? cloudWindow?.origin : nil)
        let allowed = RecodeingCloud.securityOriginMatches(securityOrigin, origin: expected)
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
        panel.beginSheetModal(for: download.webView?.window ?? window) { response in
            completionHandler(response == .OK ? panel.url : nil)
        }
    }

    @objc func restartLocalSession(_ sender: Any?) {
        guard server == nil else { return }
        restartButton?.isHidden = true
        status.stringValue = "Restarting Recodeing…"
        status.isHidden = false
        origin = nil
        pending = Data()
        startServer()
    }

    /// Full screen hides the empty toolbar and restores it on exit.
    func windowWillEnterFullScreen(_ notification: Notification) {
        window.toolbar?.isVisible = false
        webView.evaluateJavaScript("document.documentElement.dataset.shellFullscreen = 'true'")
    }

    func windowWillExitFullScreen(_ notification: Notification) {
        window.toolbar?.isVisible = true
        webView.evaluateJavaScript("delete document.documentElement.dataset.shellFullscreen")
    }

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
}
