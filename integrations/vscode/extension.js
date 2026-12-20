"use strict";

const vscode = require("vscode");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawn } = require("node:child_process");
const { StudioViewProvider } = require("./studio_panel.js");

const PROVIDERS = new Set([
  "anthropic",
  "claude-agent",
  "chatgpt",
  "openai",
  "gemini",
  "gemini-agent",
  "deepseek",
  "openrouter",
  "local",
]);
const PAIRS = new Set(["", "opus+neon", "neon+opus"]);
const activeSelectionDashboards = new Set();

async function workspaceFolder() {
  if (!vscode.workspace.isTrusted) {
    vscode.window.showErrorMessage(
      "Trust this workspace before starting Recodeing.",
    );
    return null;
  }
  const folders = vscode.workspace.workspaceFolders || [];
  if (folders.length === 0) {
    vscode.window.showErrorMessage(
      "Open a project folder before starting Recodeing.",
    );
    return null;
  }
  if (folders.length === 1) return folders[0];
  return vscode.window.showWorkspaceFolderPick({
    placeHolder: "Choose the project Recodeing may access",
  });
}

function settingString(value) {
  return typeof value === "string" && !/[\u0000-\u001f\u007f]/u.test(value);
}

function resolveExecutable(
  rawExecutable,
  platform = process.platform,
  home = os.homedir(),
  exists = fs.existsSync,
) {
  if (rawExecutable === "recode" && platform === "win32" && home) {
    const winShim = path.win32.join(home, ".local", "bin", "recode.cmd");
    if (exists(winShim)) return winShim;
  }
  return rawExecutable;
}

function bootstrapInstallSpec(platform = process.platform) {
  if (platform === "win32") {
    return {
      shellPath: "powershell.exe",
      shellArgs: [
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        "irm https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.ps1 | iex",
      ],
    };
  }
  return {
    shellPath: "/bin/sh",
    shellArgs: [
      "-c",
      "curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh",
    ],
  };
}

function settings(mode) {
  const config = vscode.workspace.getConfiguration("recode");
  const rawExecutable = config.get("executable", "recode");
  const provider = config.get("provider", "anthropic");
  const model = config.get("model", "");
  const pair = config.get("pair", "");
  if (
    !settingString(rawExecutable) ||
    !rawExecutable.trim() ||
    (mode !== "demo" &&
      (!PAIRS.has(pair) || (!pair && !PROVIDERS.has(provider)) || !settingString(model)))
  ) {
    vscode.window.showErrorMessage(
      "Check the Recodeing executable, provider, model, and pair settings.",
    );
    return null;
  }
  return { executable: resolveExecutable(rawExecutable), provider, model, pair };
}

function appendProviderArgs(args, configured) {
  if (configured.pair) {
    args.push("--pair", configured.pair);
  } else {
    args.push("--provider", configured.provider);
    if (configured.model.trim()) args.push("--model", configured.model);
  }
}

async function launch(mode) {
  const folder = mode === "demo" ? null : await workspaceFolder();
  if (!folder && mode !== "demo") return;
  const configured = settings(mode);
  if (!configured) return;
  const args =
    mode === "demo"
      ? ["dashboard", "--demo"]
      : mode === "dashboard"
        ? ["dashboard"]
        : ["--gate", "workspace", "--booth", "required"];
  if (mode !== "demo") {
    appendProviderArgs(args, configured);
  }
  const terminal = vscode.window.createTerminal({
    name:
      mode === "demo"
        ? "Recodeing: Offline Demo"
        : mode === "dashboard"
          ? "Recodeing: Live Dashboard"
          : "Recodeing: Agent",
    cwd: folder?.uri,
    shellPath: configured.executable,
    shellArgs: args,
  });
  terminal.show();
  if (mode === "dashboard" || mode === "demo")
    vscode.window.showInformationMessage(
      "Open the private link printed in the Recodeing terminal. Keep the terminal open.",
    );
}

function safeRelativePath(folderPath, filePath) {
  const relative = path.relative(folderPath, filePath);
  if (
    !relative ||
    relative === ".." ||
    relative.startsWith(`..${path.sep}`) ||
    path.isAbsolute(relative)
  ) {
    return null;
  }
  const normalized = relative.split(path.sep).join("/");
  if (!settingString(normalized) || Buffer.byteLength(normalized, "utf8") > 1024) {
    return null;
  }
  return normalized;
}

function selectionInput() {
  if (!vscode.workspace.isTrusted)
    throw new Error("Trust this workspace before using an editor selection.");
  const editor = vscode.window.activeTextEditor;
  if (
    !editor ||
    !editor.document ||
    !editor.selection ||
    editor.selection.isEmpty
  ) {
    throw new Error("Select some code in a project file first.");
  }
  const folder = vscode.workspace.getWorkspaceFolder(editor.document.uri);
  if (
    !folder ||
    folder.uri.scheme !== "file" ||
    editor.document.uri.scheme !== "file"
  ) {
    throw new Error(
      "Editor selection currently requires a local file in an open project folder.",
    );
  }
  const relativePath = safeRelativePath(folder.uri.fsPath, editor.document.uri.fsPath);
  if (!relativePath) {
    throw new Error("The selected file must be inside the project folder.");
  }
  const text = editor.document.getText(editor.selection);
  if (typeof text !== "string" || !text || Buffer.byteLength(text, "utf8") > 8192) {
    throw new Error("Select up to 8 KiB of text from a project file.");
  }
  const firstLine = editor.selection.start.line + 1;
  const lastLine =
    editor.selection.end.line +
    (editor.selection.end.character === 0 &&
    editor.selection.end.line > editor.selection.start.line
      ? 0
      : 1);
  const payload = {
    format: "recode-editor-context@v1",
    path: relativePath,
    text,
    first_line: firstLine,
    last_line: lastLine,
    unsaved: !!editor.document.isDirty,
  };
  if (Buffer.byteLength(JSON.stringify(payload) + "\n", "utf8") > 32 * 1024) {
    throw new Error(
      "The selected text is too large to send to the local dashboard.",
    );
  }
  return { folder, payload };
}

function stopDashboard(child) {
  activeSelectionDashboards.delete(child);
  if (child.exitCode === null && !child.killed) {
    if (process.platform === "win32") child.kill();
    else child.kill("SIGINT");
  }
}

function startSelectionDashboard(configured, selection) {
  return new Promise((resolve, reject) => {
    const args = ["dashboard", "--project", selection.folder.uri.fsPath];
    appendProviderArgs(args, configured);
    args.push("--editor-context-stdin", "--exit-after-session");
    let child;
    try {
      child = spawn(configured.executable, args, {
        cwd: selection.folder.uri.fsPath,
        stdio: ["pipe", "pipe", "pipe"],
        shell: false,
        windowsHide: true,
      });
    } catch {
      reject(new Error("Could not start the configured Recodeing executable."));
      return;
    }
    activeSelectionDashboards.add(child);
    let buffer = "",
      settled = false;
    const timer = setTimeout(() => fail(), 15000);
    function fail(err) {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      stopDashboard(child);
      const outErr = new Error(
        "Could not start the dashboard. Check the executable, model, and selected file.",
      );
      if (err && err.code === "ENOENT") outErr.missingCli = true;
      reject(outErr);
    }
    child.on("error", (err) => fail(err));
    child.on("exit", () => {
      activeSelectionDashboards.delete(child);
      if (!settled) fail();
    });
    child.stdin.on("error", fail);
    child.stderr.resume();
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      if (settled) return;
      buffer += chunk;
      if (buffer.length > 8192) {
        fail();
        return;
      }
      const lines = buffer.split("\n");
      buffer = lines.pop();
      for (const raw of lines) {
        const line = raw.trim();
        if (!/^http:\/\/127\.0\.0\.1:[0-9]+\/#\w{64}$/.test(line)) continue;
        let url;
        try {
          url = new URL(line);
        } catch {
          fail();
          return;
        }
        if (
          !/^[a-f0-9]{64}$/.test(url.hash.slice(1)) ||
          url.username ||
          url.password ||
          !url.port ||
          url.pathname !== "/"
        ) {
          fail();
          return;
        }
        settled = true;
        clearTimeout(timer);
        resolve({ child, url: line });
        return;
      }
    });
    try {
      child.stdin.end(JSON.stringify(selection.payload) + "\n");
    } catch {
      fail();
    }
  });
}

async function askAboutSelection() {
  if (activeSelectionDashboards.size >= 3) {
    vscode.window.showErrorMessage(
      "Close an existing selection dashboard before opening another.",
    );
    return;
  }
  let selection;
  try {
    selection = selectionInput();
  } catch (error) {
    vscode.window.showErrorMessage(error.message);
    return;
  }
  const configured = settings("dashboard");
  if (!configured) return;
  let started;
  try {
    started = await startSelectionDashboard(configured, selection);
    if (
      started.child.exitCode !== null ||
      !(await vscode.env.openExternal(vscode.Uri.parse(started.url)))
    ) {
      throw new Error("The local dashboard could not be opened.");
    }
    vscode.window.showInformationMessage(
      "Review the editor selection in the dashboard before adding it to a task.",
    );
  } catch (error) {
    if (started) stopDashboard(started.child);
    const maybeChoice = error && error.missingCli
      ? vscode.window.showErrorMessage(
          "Recodeing CLI was not found on PATH. Install the SHA-256 verified release in 1 click?",
          "Install Recodeing",
        )
      : vscode.window.showErrorMessage(
          error.message || "Could not open the local dashboard.",
        );
    Promise.resolve(maybeChoice).then((choice) => {
      if (choice === "Install Recodeing") installCliOneClick();
    });
  }
}

async function fixDiagnostics() {
  const folder = await workspaceFolder();
  if (!folder) return;
  const configured = settings("terminal");
  if (!configured) return;

  const all =
    vscode.languages && typeof vscode.languages.getDiagnostics === "function"
      ? vscode.languages.getDiagnostics()
      : [];
  const activeFsPath = vscode.window.activeTextEditor?.document?.uri?.fsPath || "";
  const items = [];
  for (const [uri, diags] of all) {
    if (!uri || uri.scheme !== "file" || !Array.isArray(diags)) continue;
    const rel = safeRelativePath(folder.uri.fsPath, uri.fsPath);
    if (!rel) continue;
    for (const d of diags) {
      const sev = typeof d.severity === "number" ? d.severity : 0;
      if (sev > 1) continue; // 0 = Error, 1 = Warning
      const line = (d.range?.start?.line ?? 0) + 1;
      const col = (d.range?.start?.character ?? 0) + 1;
      const label = sev === 0 ? "ERROR" : "WARN";
      const msg = String(d.message || "")
        .replace(/\s+/g, " ")
        .trim()
        .slice(0, 240);
      if (!msg) continue;
      items.push({
        active: uri.fsPath === activeFsPath ? 0 : 1,
        sev,
        entry: `- [${label}] ${rel}:${line}:${col} — ${msg}`,
      });
    }
  }
  if (items.length === 0) {
    vscode.window.showInformationMessage(
      "No active compiler or linter errors/warnings found in this workspace.",
    );
    return;
  }
  items.sort((a, b) => a.active - b.active || a.sev - b.sev);
  const lines = [];
  let bytes = 0;
  for (const item of items.slice(0, 25)) {
    const add = Buffer.byteLength(item.entry, "utf8") + 1;
    if (bytes + add > 6144) break;
    lines.push(item.entry);
    bytes += add;
  }
  const prompt = `Diagnose and fix these active editor diagnostics, then run targeted verification:\n${lines.join("\n")}`;
  const args = ["--gate", "workspace", "--booth", "required"];
  appendProviderArgs(args, configured);
  args.push("-x", prompt);
  const terminal = vscode.window.createTerminal({
    name: "Recodeing: Fix Problems",
    cwd: folder.uri,
    shellPath: configured.executable,
    shellArgs: args,
  });
  terminal.show();
}

function classifyChapter(filePath) {
  const lower = filePath.toLowerCase();
  if (
    /(^|\/)(tests?|__tests__|spec|eval)\//.test(lower) ||
    /\.(test|spec)\.[a-z0-9]+$/.test(lower) ||
    lower.endsWith(".md") ||
    lower.startsWith("docs/")
  ) {
    return { order: 5, title: "5. Verification & Docs" };
  }
  if (
    /(^|\/)(package\.json|cargo\.toml|pyproject\.toml|makefile|dockerfile|\.github\/)/.test(
      lower,
    ) ||
    /\.(ya?ml|toml|json|lock|sh)$/.test(lower)
  ) {
    return { order: 4, title: "4. Configuration & Build" };
  }
  if (
    /(^|\/)(ui|web|frontend|components|pages|styles|site)\//.test(lower) ||
    /\.(tsx|jsx|css|scss|html|svg)$/.test(lower)
  ) {
    return { order: 3, title: "3. UI & Client Experience" };
  }
  if (/(^|\/)(server|api|routes|handlers|rpc|mcp)\//.test(lower) || /_api\.[a-z]+$/.test(lower)) {
    return { order: 2, title: "2. API & Server Surface" };
  }
  return { order: 1, title: "1. Core Logic & Domain" };
}

function runGitNumstat(cwd, gitArgs) {
  return new Promise((resolve) => {
    let child;
    try {
      child = spawn("git", gitArgs, {
        cwd,
        stdio: ["ignore", "pipe", "ignore"],
        shell: false,
        windowsHide: true,
      });
    } catch {
      resolve("");
      return;
    }
    let out = "";
    const timer = setTimeout(() => {
      if (child.exitCode === null && !child.killed) child.kill("SIGINT");
      resolve("");
    }, 5000);
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      if (out.length < 65536) out += chunk;
    });
    child.on("error", () => {
      clearTimeout(timer);
      resolve("");
    });
    child.on("exit", (code) => {
      clearTimeout(timer);
      resolve(code === 0 ? out : "");
    });
  });
}

async function openFileTour() {
  const folder = await workspaceFolder();
  if (!folder || !folder.uri?.fsPath) return;
  let raw = await runGitNumstat(folder.uri.fsPath, ["diff", "--numstat", "HEAD"]);
  if (!raw.trim()) {
    raw = await runGitNumstat(folder.uri.fsPath, ["diff", "--numstat", "HEAD~1..HEAD"]);
  }
  const entries = [];
  for (const line of raw.split("\n")) {
    const parts = line.trim().split("\t");
    if (parts.length < 3) continue;
    const [added, deleted, relRaw] = parts;
    const rel = safeRelativePath(folder.uri.fsPath, path.resolve(folder.uri.fsPath, relRaw));
    if (!rel) continue;
    const chapter = classifyChapter(rel);
    entries.push({
      order: chapter.order,
      label: rel,
      description: `${chapter.title} (+${added} / -${deleted})`,
      fullPath: path.join(folder.uri.fsPath, rel),
    });
  }
  if (entries.length === 0) {
    vscode.window.showInformationMessage(
      "No uncommitted or recent commit changes found for the 5-Chapter File Tour.",
    );
    return;
  }
  entries.sort((a, b) => a.order - b.order || a.label.localeCompare(b.label));
  if (typeof vscode.window.showQuickPick !== "function") return;
  const chosen = await vscode.window.showQuickPick(entries, {
    placeHolder: `5-Chapter Architectural File Tour (${entries.length} changed files)`,
    matchOnDescription: true,
  });
  if (!chosen) return;
  if (
    vscode.workspace.openTextDocument &&
    vscode.window.showTextDocument &&
    vscode.Uri.file
  ) {
    const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(chosen.fullPath));
    await vscode.window.showTextDocument(doc);
  }
}

async function launchCloudOrb() {
  const folder = await workspaceFolder();
  if (!folder) return;
  const configured = settings("terminal");
  if (!configured) return;

  let selectionNote = "";
  const editor = vscode.window.activeTextEditor;
  if (editor?.document?.uri?.scheme === "file" && folder.uri?.fsPath) {
    const rel = safeRelativePath(folder.uri.fsPath, editor.document.uri.fsPath);
    if (rel && editor.selection && !editor.selection.isEmpty) {
      const first = editor.selection.start.line + 1;
      const last = editor.selection.end.line + 1;
      selectionNote = ` (focus on ${rel}:${first}-${last})`;
    }
  }
  if (typeof vscode.window.showInputBox !== "function") return;
  const task = await vscode.window.showInputBox({
    prompt: `Describe the background task to teleport into an isolated Worktree Orb${selectionNote}`,
    placeHolder: "e.g. Add unit tests for edge cases and verify all checks pass",
  });
  if (!task || !task.trim()) return;
  const fullTask = `${task.trim()}${selectionNote}`;
  const args = ["--gate", "workspace", "--booth", "required"];
  appendProviderArgs(args, configured);
  args.push("--worktree-task", fullTask);
  const terminal = vscode.window.createTerminal({
    name: "Recodeing: Worktree Orb",
    cwd: folder.uri,
    shellPath: configured.executable,
    shellArgs: args,
  });
  terminal.show();
}

async function generateProof() {
  const folder = await workspaceFolder();
  if (!folder) return;
  const configured = settings("demo");
  if (!configured) return;
  const terminal = vscode.window.createTerminal({
    name: "Recodeing: PR Proof",
    cwd: folder.uri,
    shellPath: configured.executable,
    shellArgs: ["proof", "--verify", "auto"],
  });
  terminal.show();
}

async function updateCliOneClick() {
  const configured = settings("demo");
  if (!configured) return;
  const folders = vscode.workspace.workspaceFolders || [];
  const terminal = vscode.window.createTerminal({
    name: "Recodeing: 1-Click Update",
    cwd: folders[0]?.uri,
    shellPath: configured.executable,
    shellArgs: ["update"],
  });
  terminal.show();
  vscode.window.showInformationMessage(
    "Downloading & SHA-256 verifying the latest Recodeing release in the terminal.",
  );
}

async function installCliOneClick(platform = process.platform) {
  const folders = vscode.workspace.workspaceFolders || [];
  const spec = bootstrapInstallSpec(platform);
  const terminal = vscode.window.createTerminal({
    name: "Recodeing: 1-Click Install",
    cwd: folders[0]?.uri,
    shellPath: spec.shellPath,
    shellArgs: spec.shellArgs,
  });
  terminal.show();
  vscode.window.showInformationMessage(
    "Installing & SHA-256 verifying the latest Recodeing CLI release in the terminal.",
  );
}

function currentStudioStatus() {
  const config = vscode.workspace.getConfiguration("recode");
  return {
    trusted: !!vscode.workspace.isTrusted,
    provider: String(config.get("provider", "anthropic")),
    model: String(config.get("model", "")),
    pair: String(config.get("pair", "")),
  };
}

function activate(context) {
  context.subscriptions.push(
    vscode.commands.registerCommand("recode.openDashboard", () =>
      launch("dashboard"),
    ),
    vscode.commands.registerCommand("recode.openTerminal", () =>
      launch("terminal"),
    ),
    vscode.commands.registerCommand("recode.openDemo", () => launch("demo")),
    vscode.commands.registerCommand("recode.askAboutSelection", () =>
      askAboutSelection(),
    ),
    vscode.commands.registerCommand("recode.fixDiagnostics", () =>
      fixDiagnostics(),
    ),
    vscode.commands.registerCommand("recode.fileTour", () => openFileTour()),
    vscode.commands.registerCommand("recode.launchCloudOrb", () =>
      launchCloudOrb(),
    ),
    vscode.commands.registerCommand("recode.generateProof", () =>
      generateProof(),
    ),
    vscode.commands.registerCommand("recode.updateCli", () =>
      updateCliOneClick(),
    ),
    vscode.commands.registerCommand("recode.installCli", () =>
      installCliOneClick(),
    ),
  );
  if (typeof vscode.window.registerWebviewViewProvider === "function") {
    const provider = new StudioViewProvider(vscode, currentStudioStatus);
    context.subscriptions.push(
      vscode.window.registerWebviewViewProvider("recode.studioView", provider),
    );
  }
}

function deactivate() {
  for (const child of activeSelectionDashboards) stopDashboard(child);
}

module.exports = {
  activate,
  deactivate,
  classifyChapter,
  resolveExecutable,
  bootstrapInstallSpec,
};
