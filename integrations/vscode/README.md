# Recodeing for VS Code, Cursor & Windsurf (`v1.27.1`)

OS-sandboxed coding agent Studio inside your editor — with spend ceilings, active diagnostic repair, 5-Chapter Architectural File Tours, background tasks in isolated worktrees, and SHA-256 PR Proof Receipts.

## Install

Package a clean `.vsix` locally (requires only Python 3, zero external npm downloads):

```sh
python3 scripts/package_vscode.py
code --install-extension integrations/vscode/dist/recodeing-1.27.1.vsix
# Or for Cursor / Windsurf:
cursor --install-extension integrations/vscode/dist/recodeing-1.27.1.vsix
windsurf --install-extension integrations/vscode/dist/recodeing-1.27.1.vsix
```

## Capabilities

- **Recodeing Studio Sidebar (`recode.studioView`):** 1-click Activity Bar panel showing workspace trust, active provider/pair (`opus+neon` / `neon+opus`), and instant workflow triggers.
- **Fix Active Problems (`recode.fixDiagnostics`):** Collects compiler & linter errors/warnings from the Problems pane (prioritizing your active file) and dispatches a sandboxed repair run.
- **5-Chapter File Tour (`recode.fileTour`):** Groups uncommitted or recent git changes into 5 architectural chapters (`Core Logic`, `API & Server`, `UI & Client`, `Config & Build`, `Verification & Docs`) via QuickPick.
- **Run Task in a Background Worktree (`recode.launchCloudOrb`):** Launches a background task inside an isolated `.recode/worktrees/` checkout so your active editor branch stays untouched.
- **Ask About Selection (`recode.askAboutSelection`):** Pipes up to 8 KiB of highlighted code privately over stdin to a single-session loopback Studio window.
- **Generate PR Proof Receipt (`recode.generateProof`):** Runs `recode proof --verify auto` to verify tests, scan secrets, and compute a deterministic SHA-256 diff receipt.

## Limits

- Untrusted workspaces are refused (`untrustedWorkspaces.supported: false`); `recode.executable`, `recode.provider`, `recode.model`, and `recode.pair` are machine-scoped settings so malicious workspace `.vscode/settings.json` files cannot override them.
