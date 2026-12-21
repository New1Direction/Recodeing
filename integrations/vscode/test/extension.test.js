"use strict";

const { test, beforeEach } = require("node:test");
const assert = require("node:assert/strict");
const Module = require("node:module");
const { EventEmitter } = require("node:events");
const { PassThrough } = require("node:stream");
const originalLoad = Module._load;
let commands,
  terminals,
  errors,
  info,
  settings,
  folder,
  folders,
  picked,
  trusted,
  activeEditor,
  spawned,
  opened,
  launchUrl,
  openResult,
  diagnosticsList,
  quickPickChoice,
  inputBoxValue,
  openedDocs,
  gitNumstatOutput,
  webviewProviders;
function fakeSpawn(executable, args, options) {
  const child = new EventEmitter();
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.stdin = new PassThrough();
  child.exitCode = null;
  child.killed = false;
  child.input = "";
  if (executable === "git") {
    process.nextTick(() => {
      if (gitNumstatOutput) child.stdout.write(gitNumstatOutput);
      child.stdout.end();
      child.exitCode = 0;
      child.emit("exit", 0);
    });
    spawned.push({ executable, args, options, child });
    return child;
  }
  child.stdin.on("data", (data) => {
    child.input += data.toString();
  });
  child.stdin.on("finish", () => {
    child.stdout.write(`Open this private link:\n${launchUrl}\n`);
  });
  child.kill = () => {
    child.killed = true;
    child.exitCode = 0;
    child.emit("exit", 0);
    return true;
  };
  spawned.push({ executable, args, options, child });
  return child;
}
const vscode = {
  workspace: {
    get isTrusted() {
      return trusted;
    },
    get workspaceFolders() {
      return folders || (folder ? [folder] : []);
    },
    getConfiguration() {
      return {
        get(key, fallback) {
          return settings[key] ?? fallback;
        },
      };
    },
    getWorkspaceFolder() {
      return folder;
    },
    async openTextDocument(uri) {
      openedDocs.push(uri);
      return { uri };
    },
  },
  languages: {
    getDiagnostics() {
      return diagnosticsList;
    },
  },
  window: {
    get activeTextEditor() {
      return activeEditor;
    },
    showErrorMessage(value) {
      errors.push(value);
    },
    showInformationMessage(value) {
      info.push(value);
    },
    createTerminal(options) {
      terminals.push(options);
      return { show() {} };
    },
    async showWorkspaceFolderPick() {
      return picked;
    },
    async showQuickPick(items) {
      return typeof quickPickChoice === "function" ? quickPickChoice(items) : quickPickChoice;
    },
    async showInputBox() {
      return inputBoxValue;
    },
    async showTextDocument(doc) {
      return doc;
    },
    registerWebviewViewProvider(id, provider) {
      webviewProviders[id] = provider;
      return { dispose() {} };
    },
  },
  env: {
    async openExternal(uri) {
      opened.push(uri);
      return openResult;
    },
  },
  Uri: {
    parse(value) {
      return value;
    },
    file(value) {
      return `file://${value}`;
    },
  },
  commands: {
    registerCommand(name, callback) {
      commands[name] = callback;
      return { dispose() {} };
    },
    async executeCommand(name) {
      if (commands[name]) return commands[name]();
      return undefined;
    },
  },
};
Module._load = function (request, parent, isMain) {
  if (request === "vscode") return vscode;
  if (request === "node:child_process") return { spawn: fakeSpawn };
  return originalLoad.call(this, request, parent, isMain);
};
const extension = require("../extension.js");
Module._load = originalLoad;

beforeEach(() => {
  extension.deactivate();
  commands = {};
  terminals = [];
  errors = [];
  info = [];
  settings = {};
  folder = { uri: { fsPath: "/tmp/my project" } };
  folders = null;
  picked = folder;
  trusted = true;
  activeEditor = null;
  spawned = [];
  opened = [];
  launchUrl = `http://127.0.0.1:12345/#${"a".repeat(64)}`;
  openResult = true;
  diagnosticsList = [];
  quickPickChoice = null;
  inputBoxValue = "";
  openedDocs = [];
  gitNumstatOutput = "";
  webviewProviders = {};
  extension.activate({ subscriptions: [] });
});

test("offline demo opens without a workspace or model", async () => {
  folder = null;
  settings = { provider: "invalid" };
  await commands["recode.openDemo"]();
  assert.equal(terminals.length, 1);
  assert.deepEqual(terminals[0].shellArgs, ["dashboard", "--demo"]);
});

test("selected code travels by stdin and opens a local review before any task", async () => {
  folder = { uri: { scheme: "file", fsPath: "/tmp/my project" } };
  activeEditor = {
    document: {
      uri: { scheme: "file", fsPath: "/tmp/my project/src/app.rs" },
      isDirty: true,
      getText() {
        return "fn selected() {}\n";
      },
    },
    selection: {
      isEmpty: false,
      start: { line: 2, character: 0 },
      end: { line: 3, character: 0 },
    },
  };
  settings = {
    executable: "/tmp/recode binary",
    provider: "openai",
    model: "example",
  };
  await commands["recode.askAboutSelection"]();
  assert.equal(spawned.length, 1);
  assert.equal(spawned[0].options.shell, false);
  assert.ok(spawned[0].args.includes("--editor-context-stdin"));
  assert.ok(spawned[0].args.includes("--exit-after-session"));
  assert.ok(!spawned[0].args.join(" ").includes("fn selected"));
  assert.deepEqual(JSON.parse(spawned[0].child.input), {
    format: "recode-editor-context@v1",
    path: "src/app.rs",
    text: "fn selected() {}\n",
    first_line: 3,
    last_line: 3,
    unsaved: true,
  });
  assert.equal(opened.length, 1);
  assert.match(opened[0], /^http:\/\/127\.0\.0\.1:12345\/#/);
});

test("selection requires a trusted local file and a bounded nonempty range", async () => {
  folder = { uri: { scheme: "file", fsPath: "/tmp/my project" } };
  activeEditor = {
    document: {
      uri: { scheme: "file", fsPath: "/tmp/outside.rs" },
      getText() {
        return "x";
      },
    },
    selection: {
      isEmpty: false,
      start: { line: 0, character: 0 },
      end: { line: 0, character: 1 },
    },
  };
  await commands["recode.askAboutSelection"]();
  activeEditor.document.uri.fsPath = "/tmp/my project/src/a.rs";
  activeEditor.document.getText = () => "x".repeat(8193);
  await commands["recode.askAboutSelection"]();
  trusted = false;
  await commands["recode.askAboutSelection"]();
  assert.equal(spawned.length, 0);
  assert.equal(errors.length, 3);
});

test("selection launch fails closed for malformed local links and browser failures", async () => {
  folder = { uri: { scheme: "file", fsPath: "/tmp/my project" } };
  activeEditor = {
    document: {
      uri: { scheme: "file", fsPath: "/tmp/my project/a.rs" },
      getText() {
        return "fn private_example() {}";
      },
    },
    selection: {
      isEmpty: false,
      start: { line: 0, character: 0 },
      end: { line: 0, character: 1 },
    },
  };
  launchUrl = `http://127.0.0.1:999999/#${"a".repeat(64)}`;
  await commands["recode.askAboutSelection"]();
  assert.equal(opened.length, 0);
  assert.equal(spawned[0].child.killed, true);
  assert.equal(errors.length, 1);
  launchUrl = `http://127.0.0.1:12345/#${"a".repeat(64)}`;
  openResult = false;
  await commands["recode.askAboutSelection"]();
  assert.equal(opened.length, 1);
  assert.equal(spawned[1].child.killed, true);
  assert.equal(errors.length, 2);
  assert.ok(errors.every((message) => !message.includes("fn private_example")));
});

test("dashboard starts in the selected workspace with separate process arguments", async () => {
  settings = {
    executable: "/tmp/a binary",
    provider: "openai",
    model: "model-name",
  };
  await commands["recode.openDashboard"]();
  assert.equal(terminals.length, 1);
  assert.equal(terminals[0].shellPath, "/tmp/a binary");
  assert.deepEqual(terminals[0].shellArgs, [
    "dashboard",
    "--provider",
    "openai",
    "--model",
    "model-name",
  ]);
  assert.equal(terminals[0].cwd, folder.uri);
  assert.equal(info.length, 1);
});

test("agent terminal works in the project and requires the sandbox", async () => {
  await commands["recode.openTerminal"]();
  assert.deepEqual(terminals[0].shellArgs, [
    "--gate",
    "workspace",
    "--booth",
    "required",
    "--provider",
    "anthropic",
  ]);
});

test("untrusted or missing workspaces cannot start a process", async () => {
  trusted = false;
  await commands["recode.openDashboard"]();
  trusted = true;
  folder = null;
  await commands["recode.openTerminal"]();
  assert.equal(terminals.length, 0);
  assert.equal(errors.length, 2);
});

test("invalid settings do not start a process", async () => {
  settings = { provider: "bad-provider" };
  await commands["recode.openDashboard"]();
  settings = { executable: "recode\nother-command" };
  await commands["recode.openDashboard"]();
  assert.equal(terminals.length, 0);
  assert.equal(errors.length, 2);
});

test("multi-root workspace uses the chosen project and honors cancellation", async () => {
  const other = { uri: { fsPath: "/tmp/other project" } };
  folders = [folder, other];
  picked = other;
  settings = { model: "literal $(not-a-shell-command)" };
  await commands["recode.openDashboard"]();
  assert.equal(terminals[0].cwd, other.uri);
  assert.equal(terminals[0].shellArgs.at(-1), "literal $(not-a-shell-command)");
  picked = undefined;
  await commands["recode.openDashboard"]();
  assert.equal(terminals.length, 1);
});

test("supports all v1.4 subscription/cloud providers and --pair presets", async () => {
  for (const provider of ["claude-agent", "gemini-agent", "chatgpt", "gemini"]) {
    settings = { provider };
    await commands["recode.openDashboard"]();
  }
  assert.equal(terminals.length, 4);
  assert.deepEqual(terminals[0].shellArgs, ["dashboard", "--provider", "claude-agent"]);
  assert.deepEqual(terminals[1].shellArgs, ["dashboard", "--provider", "gemini-agent"]);

  settings = { pair: "opus+neon", provider: "openai", model: "ignored" };
  await commands["recode.openTerminal"]();
  assert.deepEqual(terminals[4].shellArgs, [
    "--gate",
    "workspace",
    "--booth",
    "required",
    "--pair",
    "opus+neon",
  ]);

  folder = { uri: { scheme: "file", fsPath: "/tmp/my project" } };
  activeEditor = {
    document: {
      uri: { scheme: "file", fsPath: "/tmp/my project/src/main.rs" },
      isDirty: false,
      getText() {
        return "fn main() {}\n";
      },
    },
    selection: {
      isEmpty: false,
      start: { line: 0, character: 0 },
      end: { line: 1, character: 0 },
    },
  };
  await commands["recode.askAboutSelection"]();
  assert.ok(spawned[0].args.includes("--pair"));
  assert.ok(spawned[0].args.includes("opus+neon"));
  assert.ok(!spawned[0].args.includes("--provider"));

  settings = { pair: "bad+pair" };
  await commands["recode.openDashboard"]();
  assert.equal(errors.length, 1);
});

test("fixDiagnostics collects workspace errors/warnings prioritizing active file", async () => {
  folder = { uri: { scheme: "file", fsPath: "/tmp/my project" } };
  activeEditor = {
    document: { uri: { scheme: "file", fsPath: "/tmp/my project/src/lib.rs" } },
  };
  diagnosticsList = [
    [
      { scheme: "file", fsPath: "/tmp/outside/leak.rs" },
      [{ severity: 0, message: "should never leak outside workspace", range: { start: { line: 0, character: 0 } } }],
    ],
    [
      { scheme: "file", fsPath: "/tmp/my project/src/other.rs" },
      [{ severity: 1, message: "unused import", range: { start: { line: 4, character: 2 } } }],
    ],
    [
      { scheme: "file", fsPath: "/tmp/my project/src/lib.rs" },
      [{ severity: 0, message: "mismatched types: expected u32, found &str", range: { start: { line: 11, character: 8 } } }],
    ],
  ];
  await commands["recode.fixDiagnostics"]();
  assert.equal(terminals.length, 1);
  assert.equal(terminals[0].name, "Recodeing: Fix Problems");
  const prompt = terminals[0].shellArgs.at(-1);
  assert.ok(prompt.includes("src/lib.rs:12:9"));
  assert.ok(prompt.includes("src/other.rs:5:3"));
  assert.ok(prompt.indexOf("src/lib.rs") < prompt.indexOf("src/other.rs"));
  assert.ok(!prompt.includes("leak.rs"));
});

test("fileTour groups git diff into 5 architectural chapters and opens picked file", async () => {
  folder = { uri: { scheme: "file", fsPath: "/tmp/my project" } };
  gitNumstatOutput = [
    "12\t3\ttests/auth.test.js",
    "8\t1\tsrc/ui/panel.tsx",
    "20\t4\tsrc/core/engine.rs",
    "5\t0\t../escape.rs",
  ].join("\n");
  let presentedItems = [];
  quickPickChoice = (items) => {
    presentedItems = items;
    return items[0];
  };
  await commands["recode.fileTour"]();
  assert.equal(presentedItems.length, 3);
  assert.equal(presentedItems[0].label, "src/core/engine.rs");
  assert.match(presentedItems[0].description, /^1\. Core Logic & Domain/);
  assert.equal(presentedItems[1].label, "src/ui/panel.tsx");
  assert.match(presentedItems[1].description, /^3\. UI & Client Experience/);
  assert.equal(presentedItems[2].label, "tests/auth.test.js");
  assert.match(presentedItems[2].description, /^5\. Verification & Docs/);
  assert.deepEqual(openedDocs, ["file:///tmp/my project/src/core/engine.rs"]);
});

test("launchCloudOrb and generateProof run in isolated worktree and proof terminals", async () => {
  folder = { uri: { scheme: "file", fsPath: "/tmp/my project" } };
  activeEditor = {
    document: { uri: { scheme: "file", fsPath: "/tmp/my project/src/api.rs" } },
    selection: { isEmpty: false, start: { line: 9, character: 0 }, end: { line: 19, character: 0 } },
  };
  inputBoxValue = "Add rate limiting middleware";
  await commands["recode.launchCloudOrb"]();
  assert.equal(terminals.length, 1);
  assert.equal(terminals[0].name, "Recodeing: Background Worktree");
  assert.ok(terminals[0].shellArgs.includes("--worktree-task"));
  assert.match(terminals[0].shellArgs.at(-1), /src\/api\.rs:10-20/);

  await commands["recode.generateProof"]();
  assert.equal(terminals.length, 2);
  assert.deepEqual(terminals[1].shellArgs, ["proof", "--verify", "auto"]);
});

test("StudioViewProvider enforces strict CSP and command allowlist", async () => {
  const provider = webviewProviders["recode.studioView"];
  assert.ok(provider, "recode.studioView provider registered");
  let handler = null;
  const view = {
    webview: {
      options: {},
      html: "",
      onDidReceiveMessage(cb) {
        handler = cb;
      },
    },
  };
  provider.resolveWebviewView(view);
  assert.match(view.webview.html, /Content-Security-Policy" content="default-src 'none'/);
  await handler({ command: "workbench.action.terminal.new" });
  assert.equal(terminals.length, 0, "disallowed command ignored");
  await handler({ command: "recode.generateProof" });
  assert.equal(terminals.length, 1, "allowlisted command executed");
  await handler({ command: "recode.updateCli" });
  assert.equal(terminals.length, 2, "1-click update command executed");
  assert.deepEqual(terminals[1].shellArgs, ["update"]);
  await handler({ command: "recode.installCli" });
  assert.equal(terminals.length, 3, "1-click install bootstrap executed");
});

test("Windows executable discovery and cross-platform 1-click CLI bootstrap specs", () => {
  const winResolved = extension.resolveExecutable(
    "recode",
    "win32",
    "C:\\Users\\Alex",
    (p) => p === "C:\\Users\\Alex\\.local\\bin\\recode.cmd",
  );
  assert.equal(winResolved, "C:\\Users\\Alex\\.local\\bin\\recode.cmd");
  assert.equal(
    extension.resolveExecutable("/custom/recode", "win32", "C:\\Users\\Alex", () => true),
    "/custom/recode",
  );

  const winSpec = extension.bootstrapInstallSpec("win32");
  assert.equal(winSpec.shellPath, "powershell.exe");
  assert.ok(winSpec.shellArgs.join(" ").includes("install.ps1"));

  const unixSpec = extension.bootstrapInstallSpec("darwin");
  assert.equal(unixSpec.shellPath, "/bin/sh");
  assert.ok(unixSpec.shellArgs.join(" ").includes("install.sh"));
});
