"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const UI_DIR = path.join(__dirname, "..", "ui");

function makeStorage() {
  const m = new Map();
  return {
    getItem: (k) => (m.has(k) ? m.get(k) : null),
    setItem: (k, v) => m.set(k, String(v)),
  };
}

function loadAgentReady() {
  const src = fs.readFileSync(path.join(UI_DIR, "agent-ready.js"), "utf8");
  const registered = [];
  const docEl = { dataset: {} };
  const sandbox = {
    location: { protocol: "https:", origin: "https://box.tail.ts.net" },
    localStorage: makeStorage(),
    sessionStorage: makeStorage(),
    navigator: { modelContext: { registerTool: (tool) => registered.push(tool) } },
    CSS: { escape: (s) => s },
    document: {
      readyState: "complete",
      documentElement: docEl,
      body: null,
      getElementById: () => null,
      querySelector: () => null,
      querySelectorAll: () => [],
      addEventListener: () => {},
      createElement: (tag) => ({
        tagName: tag.toUpperCase(),
        className: "",
        attrs: {},
        setAttribute(k, v) { this.attrs[k] = v; },
        getAttribute(k) { return this.attrs[k] ?? null; },
        append() {},
        addEventListener() {},
        classList: { toggle() {}, add() {}, remove() {}, contains: () => false },
        querySelector: () => null,
      }),
    },
    window: {},
    setTimeout: () => 1,
    clearTimeout: () => {},
  };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(src, sandbox, { filename: "agent-ready.js" });
  return { sandbox, registered, docEl };
}

test("agent-ready.js parses cleanly, uses zero innerHTML, and never mentions Puck", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "agent-ready.js"), "utf8");
  new vm.Script(src, { filename: "agent-ready.js" });
  assert.equal(src.includes("innerHTML"), false);
  assert.equal(src.includes("outerHTML"), false);
  assert.equal(/\bPuck\b/.test(src), false);
});

test("raw errors in the chat are matched to a friendly card", () => {
  const { sandbox } = loadAgentReady();
  const classify = sandbox.RecodeAgentReady.classifyRawError;
  assert.equal(
    classify("The agent stopped: set ANTHROPIC_API_KEY or ANTHROPIC_AUTH_TOKEN, or use --mock").title,
    "Connect an AI model to start",
  );
  assert.equal(
    classify("permission mode is ask, the default, and this run cannot ask").title,
    "Permission needed to make changes",
  );
  assert.equal(classify("Hello world, tests passed!"), null);
});

test("filterCmdk matches plain-English multi-word queries and ranks flagship actions first", () => {
  const { sandbox } = loadAgentReady();
  const { extraCmdkItems, filterCmdk } = sandbox.RecodeAgentReady;
  const items = extraCmdkItems();
  assert.ok(items.length >= 10);

  const portalHits = filterCmdk(items, "create portal preview");
  assert.match(portalHits[0].title, /preview link/i);

  const boxHits = filterCmdk(items, "new box");
  assert.match(boxHits[0].title, /always-on app/i);

  const labelsHits = filterCmdk(items, "clear labels");
  assert.match(labelsHits[0].title, /Clear Labels Mode/i);

  const rebotHits = filterCmdk(items, "what needs me");
  assert.match(rebotHits[0].title, /^What needs me\?$/);
});

test("Clear Labels mode persists state and WebMCP registers Rebot & Walk Away tools", async () => {
  const { sandbox, registered, docEl } = loadAgentReady();
  assert.equal(sandbox.RecodeAgentReady.isClearLabelsOn(), false);
  sandbox.RecodeAgentReady.setClearLabels(true, true);
  assert.equal(docEl.dataset.clearLabels, "on");
  assert.equal(sandbox.localStorage.getItem("recode.ux.clear_labels"), "1");

  const names = registered.map((t) => t.name);
  assert.ok(names.includes("recode.open_rebot_home"));
  assert.ok(names.includes("recode.rebot_ask"));
  assert.ok(names.includes("recode.open_walkaway"));
  assert.ok(names.includes("recode.set_clear_labels"));
  assert.ok(names.includes("recode.get_ui_state"));

  const state = await sandbox.RecodeAgentTools.invoke("recode.get_ui_state");
  assert.equal(state.clear_labels, true);
});

test("Hands-on-keyboard approval shortcuts (⌘Enter, y/n, 1-5, Esc) and native workspace picker work cleanly", async () => {
  const clicked = [];
  const mkBtn = (label) => ({
    tagName: "BUTTON",
    textContent: label,
    disabled: false,
    dataset: {},
    style: {},
    children: [],
    append(child) { this.children.push(child); },
    click() { clicked.push(label); },
  });

  const allowBtn = mkBtn("Allow once");
  const denyBtn = mkBtn("Deny");
  const dismissBtn = mkBtn("Dismiss");
  const optsEl = {
    querySelectorAll: (sel) => (sel === "button" ? [allowBtn, denyBtn, dismissBtn] : []),
  };
  const qCard = { hidden: false };
  const promptEl = { tagName: "TEXTAREA", value: "" };
  let switchedTo = null;

  const { sandbox } = loadAgentReady();
  sandbox.recodeSwitchWorkspace = (p) => { switchedTo = p; };
  sandbox.fetch = async () => ({
    ok: true,
    json: async () => ({ cancelled: false, path: "/tmp/my-repo" }),
  });
  sandbox.document.activeElement = promptEl;
  sandbox.document.getElementById = (id) => {
    if (id === "question") return qCard;
    if (id === "question-options") return optsEl;
    if (id === "prompt") return promptEl;
    return null;
  };

  sandbox.RecodeAgentReady.decorateQuestionButtons(optsEl);
  assert.equal(allowBtn.dataset.rcOptionLabel, "Allow once");
  assert.equal(allowBtn.children[0].textContent, "⌘↵");
  assert.equal(denyBtn.children[0].textContent, "N");
  assert.equal(dismissBtn.children[0].textContent, "Esc");

  // ⌘Enter approves even when empty #prompt is focused, but NOT when #prompt has draft text
  let prevented = false;
  assert.equal(
    sandbox.RecodeAgentReady.handleQuestionShortcut({
      metaKey: true, ctrlKey: false, shiftKey: false, altKey: false, key: "Enter",
      preventDefault() { prevented = true; },
    }),
    true,
  );
  assert.equal(prevented, true);
  assert.deepEqual(clicked, ["Allow once"]);

  promptEl.value = "still typing my prompt";
  assert.equal(
    sandbox.RecodeAgentReady.handleQuestionShortcut({
      metaKey: true, ctrlKey: false, shiftKey: false, altKey: false, key: "Enter",
      preventDefault() {},
    }),
    false,
  );

  // When no editable input is focused, 'n' denies and 'Escape' dismisses
  sandbox.document.activeElement = { tagName: "BODY" };
  assert.equal(
    sandbox.RecodeAgentReady.handleQuestionShortcut({
      metaKey: false, ctrlKey: false, shiftKey: false, altKey: false, key: "n",
      preventDefault() {},
    }),
    true,
  );
  assert.equal(
    sandbox.RecodeAgentReady.handleQuestionShortcut({
      metaKey: false, ctrlKey: false, shiftKey: false, altKey: false, key: "Escape",
      preventDefault() {},
    }),
    true,
  );
  assert.deepEqual(clicked, ["Allow once", "Deny", "Dismiss"]);

  // Native workspace picker switches to chosen folder
  await sandbox.RecodeAgentReady.pickNativeWorkspace();
  assert.equal(switchedTo, "/tmp/my-repo");
});
