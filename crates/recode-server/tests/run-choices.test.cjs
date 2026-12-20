"use strict";
// The effort menu and keep rolling (ui/run-choices.js), run against stand-ins for the page and for
// the dashboard.js state and helpers they share.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const source = fs.readFileSync(path.join(__dirname, "../ui/run-choices.js"), "utf8");
const EFFORTS = ["default", "low", "medium", "high", "xhigh", "max"];

function element(id, dataset = {}) {
  const handlers = {};
  const attributes = {};
  const classes = new Set();
  return {
    id,
    dataset,
    hidden: id === "effort-menu" || id === "keep-rolling-pop",
    value: "",
    textContent: "",
    title: "",
    classList: { toggle: (name, on) => (on ? classes.add(name) : classes.delete(name)), has: (n) => classes.has(n) },
    setAttribute: (name, value) => {
      attributes[name] = value;
    },
    getAttribute: (name) => attributes[name],
    addEventListener: (type, fn) => {
      handlers[type] = fn;
    },
    focus() {},
    click() {
      handlers.click?.({ stopPropagation() {}, composedPath: () => [] });
    },
    key(key) {
      handlers.keydown?.({ key });
    },
  };
}

/** A page with the controls, the shared dashboard.js state, and a fake server. */
function page({ server = {}, busy = false } = {}) {
  const ids = ["effort-btn", "effort-label", "effort-menu", "keep-rolling-btn", "keep-rolling-pop", "keep-rolling-cmd", "keep-rolling-min", "keep-rolling-on", "keep-rolling-off"];
  const elements = Object.fromEntries(ids.map((id) => [id, element(id)]));
  const choices = EFFORTS.map((effort) => element(`effort-${effort}`, { effort }));
  const posts = [];
  const switches = [];
  const entries = [];
  const context = vm.createContext({
    document: {
      getElementById: (id) => elements[id] || null,
      querySelectorAll: (selector) => (selector === "#effort-menu [data-effort]" ? choices : []),
      addEventListener() {},
    },
    fetch: async (url, options = {}) => {
      if (options.method === "POST") {
        const body = JSON.parse(options.body);
        posts.push(body);
        return { ok: true, json: async () => ({ until: body.until }) };
      }
      return { ok: true, json: async () => server };
    },
    globalThis: {},
  });
  vm.runInContext(
    `let activeEffort = "default"; let activeOrchestrator = "smart"; let sessionMode = "live";
     let active = ${busy}; let pendingAction = null;
     const ui = { "effort-btn": document.getElementById("effort-btn"), "effort-label": document.getElementById("effort-label") };
     function apiHeaders() { return {}; }
     function setStatus() {}`,
    context,
  );
  context.switchOrchestrator = (mode, effort) => {
    switches.push([mode, effort]);
    return Promise.resolve();
  };
  context.entry = (...args) => entries.push(args);
  vm.runInContext(source, context);
  vm.runInContext("initRunChoices()", context);
  const read = (expr) => vm.runInContext(expr, context);
  return { elements, choices, posts, switches, entries, read, context };
}

test("the effort pill starts on the connection's default and offers every level", () => {
  const { elements, choices } = page();
  assert.equal(elements["effort-label"].textContent, "Auto");
  assert.equal(elements["effort-btn"].dataset.effort, "default");
  assert.equal(choices.find((c) => c.dataset.effort === "default").getAttribute("aria-checked"), "true");
  elements["effort-btn"].click();
  assert.equal(elements["effort-menu"].hidden, false);
});

test("choosing an effort restarts the agent with it, in the same mode", () => {
  const { choices, switches } = page();
  choices.find((c) => c.dataset.effort === "xhigh").click();
  assert.deepEqual(switches, [["smart", "xhigh"]]);
  choices.find((c) => c.dataset.effort === "default").click();
  assert.equal(switches.length, 1, "the effort already in force is not sent again");
});

test("a reload shows the effort and keep rolling the server has", async () => {
  const { elements, read } = page({
    server: { orchestrator: "smart", effort: "high", until: { command: "cargo test", minutes: 30 } },
  });
  await read("loadRunChoices()");
  assert.equal(elements["effort-label"].textContent, "High");
  assert.equal(elements["keep-rolling-btn"].textContent, "Rolling");
  assert.equal(elements["keep-rolling-btn"].dataset.on, "true");
  assert.match(elements["keep-rolling-btn"].title, /cargo test/);
  assert.equal(elements["keep-rolling-off"].hidden, false);
});

test("keep rolling sends the check and its minutes, and turning it off sends null", async () => {
  const { elements, posts, read } = page();
  elements["keep-rolling-btn"].click();
  elements["keep-rolling-cmd"].value = "  npm test ";
  elements["keep-rolling-min"].value = "45";
  elements["keep-rolling-on"].click();
  await read("pendingAction");
  assert.deepEqual(posts, [{ until: { command: "npm test", minutes: 45 } }]);
  assert.equal(elements["keep-rolling-btn"].dataset.on, "true");
  elements["keep-rolling-off"].click();
  await read("pendingAction");
  assert.deepEqual(posts[1], { until: null });
  assert.equal(elements["keep-rolling-btn"].dataset.on, "false");
});

test("keep rolling without a check sends nothing and says what is missing", () => {
  const { elements, posts, entries } = page();
  elements["keep-rolling-on"].click();
  assert.equal(posts.length, 0);
  assert.equal(entries[0][2], "no check");
});

test("nothing changes while a turn runs, and the page says why", () => {
  const { elements, choices, posts, switches, entries } = page({ busy: true });
  elements["effort-btn"].click();
  assert.equal(elements["effort-menu"].hidden, true);
  choices.find((c) => c.dataset.effort === "max").click();
  elements["keep-rolling-cmd"].value = "make";
  elements["keep-rolling-on"].click();
  assert.deepEqual([switches.length, posts.length], [0, 0]);
  assert.ok(entries.every((e) => e[1] === "Wait for this turn"));
});

test("keep rolling includes lock_tests and sandboxed when checked", async () => {
  const { elements, posts, read } = page();
  elements["keep-rolling-lock-tests"] = element("keep-rolling-lock-tests");
  elements["keep-rolling-sandboxed"] = element("keep-rolling-sandboxed");
  elements["keep-rolling-btn"].click();
  elements["keep-rolling-cmd"].value = "cargo test";
  elements["keep-rolling-min"].value = "60";
  elements["keep-rolling-lock-tests"].checked = true;
  elements["keep-rolling-sandboxed"].checked = true;
  elements["keep-rolling-on"].click();
  await read("pendingAction");
  assert.deepEqual(posts, [
    {
      until: {
        command: "cargo test",
        minutes: 60,
        lock_tests: true,
        sandboxed: true,
      },
    },
  ]);
  assert.match(elements["keep-rolling-btn"].title, /tests locked/);
  assert.match(elements["keep-rolling-btn"].title, /sandboxed/);
});

test("opening effort or keep-rolling closes sibling topbar popovers", () => {
  const { elements, context } = page();
  const closed = [];
  context.globalThis.RecodeClosePopovers = (except) => closed.push(except);
  elements["effort-btn"].click();
  assert.equal(elements["effort-menu"].hidden, false);
  assert.deepEqual(closed, ["run-choices"]);
  // Toggling closed does not redundantly broadcast another open-close sweep.
  elements["effort-btn"].click();
  assert.equal(elements["effort-menu"].hidden, true);
  assert.equal(closed.length, 1);
});
