"use strict";

const vscode = require("vscode");
const PROVIDERS = new Set(["anthropic", "openai", "local", "openrouter"]);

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

async function launch(mode) {
  const folder = await workspaceFolder();
  if (!folder) return;
  const config = vscode.workspace.getConfiguration("recode");
  const executable = config.get("executable", "recode");
  const provider = config.get("provider", "anthropic");
  const model = config.get("model", "");
  if (
    !settingString(executable) ||
    !executable.trim() ||
    !PROVIDERS.has(provider) ||
    !settingString(model)
  ) {
    vscode.window.showErrorMessage(
      "Check the Recodeing executable, provider, and model settings.",
    );
    return;
  }
  const args =
    mode === "dashboard"
      ? ["dashboard"]
      : ["--gate", "ask", "--booth", "required"];
  args.push("--provider", provider);
  if (model.trim()) args.push("--model", model);
  const terminal = vscode.window.createTerminal({
    name:
      mode === "dashboard" ? "Recodeing: Live Dashboard" : "Recodeing: Agent",
    cwd: folder.uri,
    shellPath: executable,
    shellArgs: args,
  });
  terminal.show();
  if (mode === "dashboard")
    vscode.window.showInformationMessage(
      "Open the private link printed in the Recodeing terminal. Keep the terminal open.",
    );
}

function activate(context) {
  context.subscriptions.push(
    vscode.commands.registerCommand("recode.openDashboard", () =>
      launch("dashboard"),
    ),
    vscode.commands.registerCommand("recode.openTerminal", () =>
      launch("terminal"),
    ),
  );
}

module.exports = { activate, deactivate() {} };
