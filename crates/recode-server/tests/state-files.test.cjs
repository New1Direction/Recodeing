"use strict";

// What the pages do when one of Recodeing's own files is damaged: they say so, still show what does
// not depend on that file, and offer to set it aside in one place.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { dashboard, openPage } = require("./whole_page.cjs");

const read = (file) => fs.readFileSync(path.join(__dirname, "..", "ui", file), "utf8");
const settled = () => new Promise((resolve) => setTimeout(resolve, 10));

/** Just enough of an element: children, text, classes and listeners. */
function makeElement(tag) {
  const node = {
    tagName: String(tag).toUpperCase(),
    className: "",
    children: [],
    parent: null,
    listeners: {},
    own: "",
    hidden: false,
    style: {},
    dataset: {},
    get textContent() {
      return node.own + node.children.map((child) => child.textContent).join(" ");
    },
    set textContent(text) {
      node.own = String(text);
      node.children = [];
    },
    append(...children) {
      for (const child of children) {
        child.parent = node;
        node.children.push(child);
      }
    },
    after(sibling) {
      node.next = sibling;
    },
    replaceChildren(...children) {
      node.children = [];
      node.append(...children);
    },
    remove() {
      if (node.parent) node.parent.children = node.parent.children.filter((child) => child !== node);
    },
    setAttribute() {},
    focus() {},
    addEventListener(type, run) {
      (node.listeners[type] ||= []).push(run);
    },
    fire: (type) => Promise.all((node.listeners[type] || []).map((run) => run({ target: node, preventDefault() {} }))),
    all: () => node.children.flatMap((child) => [child, ...child.all()]),
    querySelector: (selector) => node.all().find((child) => child.className.split(" ").includes(selector.slice(1))) || null,
    get options() {
      return node.children;
    },
    get childNodes() {
      return node.children;
    },
  };
  return node;
}

/** A page with a top bar and a server that `answer`s `[status, body]`, or throws. */
function makePage(answer) {
  const asked = [];
  const topbar = makeElement("header");
  const body = makeElement("body");
  const listeners = {};
  const page = {
    document: {
      readyState: "complete",
      body,
      createElement: makeElement,
      getElementById: () => null,
      querySelector: (selector) => (selector === ".topbar" ? topbar : null),
      addEventListener() {},
    },
    sessionStorage: { getItem: () => "secret" },
    addEventListener: (type, run) => { listeners[type] = run; },
    setTimeout,
    setInterval: () => 0,
    clearInterval() {},
    fetch: async (url, init = {}) => {
      asked.push([init.method || "GET", url, init.body && JSON.parse(init.body)]);
      const [status, data] = answer(init.method || "GET", url);
      return { ok: status < 400, status, json: async () => data };
    },
  };
  page.window = page;
  page.globalThis = page;
  vm.createContext(page);
  const load = (file) => vm.runInContext(read(file), page, { filename: file });
  return { page, load, asked, topbar, body, listeners };
}

const DAMAGED = {
  file: "/home/me/app/.recode/automations.json",
  what: "the automations of this project",
  message: "`/home/me/app/.recode/automations.json` is damaged at line 1, column 2.",
};
const wrong = { error: "state_file_damaged", message: "`/data/x.json` is damaged at line 1, column 2." };

test("a damaged file is offered to be set aside, and nothing is set aside before the click", async () => {
  let damaged = [DAMAGED];
  const { load, asked, topbar } = makePage((method, url) => {
    if (method === "GET") return [200, { damaged }];
    assert.equal(url, "/api/state-files/set-aside");
    damaged = [];
    return [200, { ok: true, moved_to: `${DAMAGED.file}.damaged-2026-12-26-142233` }];
  });
  load("state-files.js");
  await settled();
  const strip = topbar.next;
  assert.ok(strip.textContent.includes(DAMAGED.message));
  assert.ok(strip.textContent.includes(DAMAGED.what));
  assert.deepEqual(asked, [["GET", "/api/state-files", undefined]]);

  const button = strip.all().find((node) => node.tagName === "BUTTON");
  await button.fire("click");
  await settled();
  assert.deepEqual(asked[1], ["POST", "/api/state-files/set-aside", { file: DAMAGED.file }]);
  assert.ok(strip.textContent.includes("automations.json.damaged-2026-12-26-142233"));
  assert.equal(strip.hidden, false);
});

test("a file that could not be set aside says why and can be tried again", async () => {
  const { load, topbar } = makePage((method) =>
    method === "GET" ? [200, { damaged: [DAMAGED] }] : [500, { error: "state_file_busy", message: "It is being changed." }]);
  load("state-files.js");
  await settled();
  const button = topbar.next.all().find((node) => node.tagName === "BUTTON");
  await button.fire("click");
  await settled();
  assert.ok(topbar.next.textContent.includes("It was not set aside: It is being changed."));
  assert.equal(button.disabled, false);
});

test("damage is looked for again after a request that failed and when the person comes back", async () => {
  let damaged = [];
  const { page, load, asked, topbar, listeners } = makePage((_, url) =>
    url === "/api/state-files" ? [200, { damaged }] : [500, wrong]);
  load("state-files.js");
  await settled();
  assert.equal(topbar.next, undefined, "a strip without a reason");

  damaged = [DAMAGED];
  await page.fetch("/api/pins");
  await settled();
  assert.ok(topbar.next.textContent.includes(DAMAGED.message));

  // Put right by hand in an editor.
  damaged = [];
  listeners.focus();
  await settled();
  assert.equal(topbar.next.hidden, true);
  assert.equal(asked.filter(([, url]) => url === "/api/state-files").length, 3);
});

test("a list of comparisons that cannot be read is not passed over", async () => {
  const shown = openPage({ answers: { "GET /api/bakeoff": () => ({ code: 500, ...wrong }), "GET /api/providers": () => ({ models: [], providers: [] }) } });
  await shown.settle();
  shown.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  shown.load("bakeoff.js");
  await shown.pass(50);
  shown.page.RecodeBakeoff.openModal();
  await shown.pass(50);
  const sheet = shown.document.querySelector(".sheet").textContent;
  assert.ok(sheet.includes(wrong.message), sheet);
  assert.ok(!sheet.includes("No comparison"), sheet);
});

test("damaged runs do not hide the automations, and the inbox does not say that it is empty", async () => {
  const job = { id: "auto-1", name: "Check", interval_minutes: 60, command: "true", approved: true };
  const names = ["automations-list", "automations-runs-list", "automations-unread-badge", "automations-feedback"];
  const load = async (answer) => {
    const page = openPage({ answers: { "GET /api/automations": () => answer } });
    await page.settle();
    await page.page.loadAutomations();
    return names.map((name) => (page.$(name).hidden ? "" : page.$(name).textContent));
  };
  const good = await load({ automations: [job], runs: [], unread_count: 0 });
  assert.match(good[0], /Check, every hour/);
  assert.match(good[1], /Nothing has run yet/);
  assert.equal(good[2], "");
  assert.equal(good[3], "");
  const bad = await load({ automations: [job], runs: null, unread_count: null, runs_error: wrong });
  assert.match(bad[0], /Check, every hour/);
  assert.match(bad[1], /cannot be shown/);
  assert.equal(bad[2], "Unknown");
  assert.equal(bad[3], wrong.message);
});
