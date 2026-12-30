"use strict";
// The Bots button with no project (the demo): greyed out, not hidden, and its view says how to
// start. Turned off on purpose: hidden.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");
const { SCREEN_PARTS } = require("./page_script.cjs");

const SRC = fs.readFileSync(path.join(__dirname, "..", "ui", "bots.js"), "utf8");

function element(tag) {
  const classes = new Set();
  return {
    tag,
    className: "",
    textContent: "",
    hidden: true,
    title: "",
    children: [],
    listeners: {},
    classList: {
      toggle: (name, on) => (on ? classes.add(name) : classes.delete(name)),
      contains: (name) => classes.has(name),
    },
    append(...kids) { this.children.push(...kids); },
    replaceChildren(...kids) { this.children = kids; },
    addEventListener(type, fn) { this.listeners[type] = fn; },
    setAttribute() {},
  };
}

function text(node) {
  return [node.textContent, ...(node.children || []).map(text)].join(" ");
}

function find(node, predicate) {
  if (predicate(node)) return node;
  for (const kid of node.children || []) {
    const hit = find(kid, predicate);
    if (hit) return hit;
  }
  return null;
}

async function load(status, webkit) {
  const posted = [];
  const window = { addEventListener() {} };
  if (webkit) window.webkit = { messageHandlers: { recodeWindow: { postMessage: (m) => posted.push(m) } } };
  const sandbox = {
    window,
    document: { createElement: element },
    fetch: async () => ({ ok: true, status: 200, json: async () => status }),
    setTimeout: () => 0,
  };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(`${SCREEN_PARTS}\n${SRC}`, sandbox, { filename: "bots.js" });
  const nav = element("button");
  const panel = element("section");
  sandbox.RecodeBots.init({ apiHeaders: () => ({}), nav, badge: element("span"), panel });
  await new Promise((resolve) => setImmediate(resolve));
  await sandbox.RecodeBots.open();
  return { nav, panel, posted };
}

test("with no folder the Bots button stays, greyed, and the Mac app can open a folder", async () => {
  const { nav, panel, posted } = await load(
    { enabled: false, reason: "no_project", message: "Bots work on a real folder." },
    true,
  );
  assert.equal(nav.hidden, false);
  assert.equal(nav.classList.contains("is-unavailable"), true);
  assert.match(text(panel), /Bots need a folder/);
  const open = find(panel, (node) => node.textContent === "Open a folder…");
  assert.ok(open, "a button that opens a folder");
  open.listeners.click();
  assert.equal(JSON.stringify(posted), JSON.stringify([{ action: "chooseProject" }]));
});

test("with no folder in a browser the view shows the command instead", async () => {
  const { panel } = await load({ enabled: false, reason: "no_project", message: "m" }, false);
  assert.match(text(panel), /recode dashboard --project/);
});

test("bots turned off on purpose keep the button hidden", async () => {
  const { nav, panel } = await load({ enabled: false, reason: "turned_off", message: "off" }, true);
  assert.equal(nav.hidden, true);
  assert.equal(nav.classList.contains("is-unavailable"), false);
  assert.match(text(panel), /Bots are off/);
});
