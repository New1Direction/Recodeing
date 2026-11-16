"use strict";

const { test, beforeEach } = require("node:test");
const assert = require("node:assert/strict");
const Module = require("node:module");
const originalLoad = Module._load;
let commands,
  terminals,
  errors,
  info,
  settings,
  folder,
  folders,
  picked,
  trusted;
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
  },
  window: {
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
  commands: {
    registerCommand(name, callback) {
      commands[name] = callback;
      return { dispose() {} };
    },
  },
};
Module._load = function (request, parent, isMain) {
  return request === "vscode"
    ? vscode
    : originalLoad.call(this, request, parent, isMain);
};
const extension = require("../extension.js");
Module._load = originalLoad;

beforeEach(() => {
  commands = {};
  terminals = [];
  errors = [];
  info = [];
  settings = {};
  folder = { uri: { fsPath: "/tmp/my project" } };
  folders = null;
  picked = folder;
  trusted = true;
  extension.activate({ subscriptions: [] });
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

test("agent terminal explicitly requires approval and sandbox", async () => {
  await commands["recode.openTerminal"]();
  assert.deepEqual(terminals[0].shellArgs, [
    "--gate",
    "ask",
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
