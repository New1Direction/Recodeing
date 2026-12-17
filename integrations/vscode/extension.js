"use strict";

const vscode = require("vscode");
const path = require("node:path");
const { spawn } = require("node:child_process");
const PROVIDERS = new Set([
  "anthropic",
  "claude-agent",
  "chatgpt",
  "openai",
  "gemini",
  "gemini-agent",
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

function settings(mode) {
  const config = vscode.workspace.getConfiguration("recode");
  const executable = config.get("executable", "recode");
  const provider = config.get("provider", "anthropic");
  const model = config.get("model", "");
  const pair = config.get("pair", "");
  if (
    !settingString(executable) ||
    !executable.trim() ||
    (mode !== "demo" &&
      (!PAIRS.has(pair) || (!pair && !PROVIDERS.has(provider)) || !settingString(model)))
  ) {
    vscode.window.showErrorMessage(
      "Check the Recodeing executable, provider, model, and pair settings.",
    );
    return null;
  }
  return { executable, provider, model, pair };
}

async function launch(mode) {
  const folder = mode === "demo" ? null : await workspaceFolder();
  if (!folder && mode !== "demo") return;
  const configured = settings(mode);
  if (!configured) return;
  const { executable, provider, model, pair } = configured;
  const args =
    mode === "demo"
      ? ["dashboard", "--demo"]
      : mode === "dashboard"
        ? ["dashboard"]
        : ["--gate", "workspace", "--booth", "required"];
  if (mode !== "demo") {
    if (pair) {
      args.push("--pair", pair);
    } else {
      args.push("--provider", provider);
      if (model.trim()) args.push("--model", model);
    }
  }
  const terminal = vscode.window.createTerminal({
    name:
      mode === "demo"
        ? "Recodeing: Offline Demo"
        : mode === "dashboard"
          ? "Recodeing: Live Dashboard"
          : "Recodeing: Agent",
    cwd: folder?.uri,
    shellPath: executable,
    shellArgs: args,
  });
  terminal.show();
  if (mode === "dashboard" || mode === "demo")
    vscode.window.showInformationMessage(
      "Open the private link printed in the Recodeing terminal. Keep the terminal open.",
    );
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
  const relative = path.relative(folder.uri.fsPath, editor.document.uri.fsPath);
  if (
    !relative ||
    relative === ".." ||
    relative.startsWith(`..${path.sep}`) ||
    path.isAbsolute(relative)
  ) {
    throw new Error("The selected file must be inside the project folder.");
  }
  const relativePath = relative.split(path.sep).join("/");
  const text = editor.document.getText(editor.selection);
  if (
    !settingString(relativePath) ||
    Buffer.byteLength(relativePath, "utf8") > 1024 ||
    typeof text !== "string" ||
    !text ||
    Buffer.byteLength(text, "utf8") > 8192
  ) {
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
  if (child.exitCode === null && !child.killed) child.kill("SIGINT");
}

function startSelectionDashboard(configured, selection) {
  return new Promise((resolve, reject) => {
    const args = [
      "dashboard",
      "--project",
      selection.folder.uri.fsPath,
      ...(configured.pair
        ? ["--pair", configured.pair]
        : [
            "--provider",
            configured.provider,
            ...(configured.model.trim() ? ["--model", configured.model] : []),
          ]),
      "--editor-context-stdin",
      "--exit-after-session",
    ];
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
    function fail() {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      stopDashboard(child);
      reject(
        new Error(
          "Could not start the dashboard. Check the executable, model, and selected file.",
        ),
      );
    }
    child.on("error", fail);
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
    vscode.window.showErrorMessage(
      error.message || "Could not open the local dashboard.",
    );
  }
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
  );
}

function deactivate() {
  for (const child of activeSelectionDashboards) stopDashboard(child);
}

module.exports = { activate, deactivate };
