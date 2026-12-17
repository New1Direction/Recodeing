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
  openResult;
function fakeSpawn(executable, args, options) {
  const child = new EventEmitter();
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.stdin = new PassThrough();
  child.exitCode = null;
  child.killed = false;
  child.input = "";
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
  },
  commands: {
    registerCommand(name, callback) {
      commands[name] = callback;
      return { dispose() {} };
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
