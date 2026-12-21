"use strict";

const crypto = require("node:crypto");

const ALLOWED_ACTIONS = new Set([
  "recode.openDashboard",
  "recode.fixDiagnostics",
  "recode.fileTour",
  "recode.launchCloudOrb",
  "recode.generateProof",
  "recode.openTerminal",
  "recode.askAboutSelection",
  "recode.openDemo",
  "recode.updateCli",
  "recode.installCli",
]);

function escapeHtml(value) {
  return String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

function buildStudioHtml(nonce, state) {
  const trustBadge = state.trusted ? "Trusted Workspace" : "Untrusted Workspace";
  const trustClass = state.trusted ? "ok" : "warn";
  const modelLabel = state.pair
    ? `Pair: ${state.pair}`
    : `${state.provider}${state.model ? ` · ${state.model}` : ""}`;

  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8" />
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-${nonce}';" />
<meta name="viewport" content="width=device-width, initial-scale=1.0" />
<style>
  :root { color-scheme: dark light; }
  body {
    margin: 0;
    padding: 12px;
    font-family: var(--vscode-font-family, -apple-system, BlinkMacSystemFont, sans-serif);
    font-size: 12.5px;
    color: var(--vscode-foreground);
    background: transparent;
  }
  .card {
    border: 1px solid var(--vscode-panel-border, rgba(128,128,128,0.25));
    border-radius: 10px;
    padding: 12px;
    margin-bottom: 10px;
    background: var(--vscode-editorWidget-background, rgba(20,24,22,0.45));
  }
  .header { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin-bottom: 6px; }
  .title { font-weight: 700; font-size: 13.5px; letter-spacing: -0.01em; }
  .pill {
    font-size: 10.5px;
    font-weight: 600;
    padding: 2px 7px;
    border-radius: 999px;
  }
  .pill.ok { background: rgba(46, 204, 113, 0.16); color: #4cd987; }
  .pill.warn { background: rgba(241, 196, 15, 0.18); color: #f3c64f; }
  .sub { opacity: 0.78; font-size: 11.5px; line-height: 1.45; margin-bottom: 10px; }
  .meta { font-family: var(--vscode-editor-font-family, monospace); font-size: 11px; opacity: 0.82; }
  .grid { display: flex; flex-direction: column; gap: 6px; }
  button.btn {
    width: 100%;
    text-align: left;
    border: 1px solid var(--vscode-button-border, rgba(128,128,128,0.25));
    border-radius: 7px;
    padding: 8px 10px;
    cursor: pointer;
    font-size: 12px;
    font-weight: 600;
    color: var(--vscode-button-secondaryForeground, var(--vscode-foreground));
    background: var(--vscode-button-secondaryBackground, rgba(128,128,128,0.14));
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  button.btn.primary {
    color: var(--vscode-button-foreground, #08120c);
    background: var(--vscode-button-background, #4ad988);
    border-color: transparent;
  }
  button.btn:hover { filter: brightness(1.07); }
  .hint { font-weight: 400; font-size: 11px; opacity: 0.82; }
</style>
</head>
<body>
  <div class="card">
    <div class="header">
      <span class="title">Recodeing Studio</span>
      <span class="pill ${trustClass}">${escapeHtml(trustBadge)}</span>
    </div>
    <div class="sub">OS-sandboxed coding agent with spend caps, remote agents, and SHA-256 Proof Receipts.</div>
    <div class="meta">${escapeHtml(modelLabel)}</div>
  </div>

  <div class="grid">
    <button class="btn primary" data-cmd="recode.openDashboard">
      <span>Open Live Studio</span>
      <span class="hint">Launch private local Studio with App Creator, E2E Video &amp; Ship</span>
    </button>
    <button class="btn" data-cmd="recode.fixDiagnostics">
      <span>Fix Active Problems</span>
      <span class="hint">Send active compiler &amp; linter diagnostics to sandboxed agent</span>
    </button>
    <button class="btn" data-cmd="recode.fileTour">
      <span>5-Chapter File Tour</span>
      <span class="hint">Walk uncommitted &amp; branch changes grouped by architecture layer</span>
    </button>
    <button class="btn" data-cmd="recode.launchCloudOrb">
      <span>Run Task in a Background Worktree</span>
      <span class="hint">Run a background task in an isolated git worktree</span>
    </button>
    <button class="btn" data-cmd="recode.askAboutSelection">
      <span>Ask About Selection</span>
      <span class="hint">Pipe highlighted editor range privately over stdin</span>
    </button>
    <button class="btn" data-cmd="recode.generateProof">
      <span>Generate PR Proof Receipt</span>
      <span class="hint">Verify tests, scan secrets &amp; compute SHA-256 diff receipt</span>
    </button>
    <button class="btn" data-cmd="recode.openTerminal">
      <span>Open Agent Terminal</span>
      <span class="hint">Interactive TUI with required OS booth sandbox</span>
    </button>
    <button class="btn" data-cmd="recode.updateCli">
      <span>⬆ 1-Click Update Recodeing</span>
      <span class="hint">Download &amp; SHA-256 verify latest CLI + Mac App release</span>
    </button>
    <button class="btn" data-cmd="recode.installCli">
      <span>⬇ 1-Click Install CLI</span>
      <span class="hint">Bootstrap verified CLI on macOS, Linux, or Windows (WSL2)</span>
    </button>
  </div>

  <script nonce="${nonce}">
    const vscode = acquireVsCodeApi();
    for (const btn of document.querySelectorAll("button[data-cmd]")) {
      btn.addEventListener("click", () => {
        vscode.postMessage({ command: btn.getAttribute("data-cmd") });
      });
    }
  </script>
</body>
</html>`;
}

class StudioViewProvider {
  constructor(vscodeApi, getStatus) {
    this._vscode = vscodeApi;
    this._getStatus = getStatus;
    this._view = null;
  }

  resolveWebviewView(webviewView) {
    this._view = webviewView;
    webviewView.webview.options = { enableScripts: true };
    this.refresh();
    webviewView.webview.onDidReceiveMessage((msg) => {
      const cmd = msg && typeof msg.command === "string" ? msg.command : "";
      if (ALLOWED_ACTIONS.has(cmd)) {
        this._vscode.commands.executeCommand(cmd);
      }
    });
  }

  refresh() {
    if (!this._view) return;
    const nonce = crypto.randomBytes(16).toString("hex");
    this._view.webview.html = buildStudioHtml(nonce, this._getStatus());
  }
}

module.exports = { StudioViewProvider, ALLOWED_ACTIONS, buildStudioHtml };
