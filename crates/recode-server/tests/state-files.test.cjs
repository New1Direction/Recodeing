"use strict";

// What the pages do when one of Recodeing's own files is damaged: they say so, still show what does
// not depend on that file, and offer to set it aside in one place.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { dashboardScript } = require("./page_script.cjs");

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

test("damaged lessons do not hide the compaction setting, nor the other way round", async () => {
  const lesson = { id: "lsn_1", topic: "build", lesson: "Use --locked." };
  const answers = {
    "/api/memory/lessons": [200, { lessons: [lesson] }],
    "/api/memory/bounce": [200, { bounce: { enabled: true, threshold_percent: 80, mode: "llm" } }],
  };
  const open = async (failing) => {
    const { page, load, body } = makePage((_, url) => (url === failing ? [500, wrong] : answers[url]));
    load("work-receipt.js");
    await page.RecodeWorkReceipt.openLessonsModal();
    return body;
  };
  for (const failing of [null, "/api/memory/lessons", "/api/memory/bounce"]) {
    const body = await open(failing);
    const text = body.textContent;
    assert.equal(text.includes(wrong.message), failing !== null, text);
    assert.equal(text.includes("Save Bounce"), failing !== "/api/memory/bounce", text);
    assert.equal(text.includes(lesson.lesson), failing !== "/api/memory/lessons", text);
    // Without the lessons it must not say that there are none.
    assert.ok(!text.includes("No project lessons"), text);
  }
});

test("a compaction setting that was not saved says why", async () => {
  const { page, load, body } = makePage((method, url) => {
    if (method === "POST") return [500, wrong];
    return [200, url.endsWith("lessons") ? { lessons: [] } : { bounce: null }];
  });
  load("work-receipt.js");
  await page.RecodeWorkReceipt.openLessonsModal();
  const form = body.all().find((node) => node.tagName === "FORM");
  await form.fire("submit");
  assert.ok(form.textContent.includes(wrong.message), form.textContent);
  assert.ok(!form.textContent.includes("Saved"));
});

test("an undo on the receipt names the files that it could not bring back", async () => {
  const outcome = { files_changed: ["a.txt"], missed: ["big.bin"] };
  const { page, load } = makePage((_, url) => [200, url.endsWith("apply") ? { ok: true, outcome } : { ok: true }]);
  load("work-receipt.js");
  const card = page.RecodeWorkReceipt.buildReceiptCard({ files: [{ path: "a.txt" }] }, null, null);
  const undo = card.all().find((node) => node.textContent === "Undo Turn");
  await undo.fire("click");
  assert.ok(card.textContent.includes("there is no copy: big.bin"), card.textContent);
  await undo.fire("click");
  assert.ok(!card.textContent.includes("big.bin"), card.textContent);
});

test("an undo on the receipt tells folders in doubt from files without a copy", async () => {
  for (const [missed, said] of [
    [["pgdata/"], "Could not be looked at, so what changed there is not known: pgdata/"],
    [["big.bin", "pgdata/"], "there is no copy: big.bin. Could not be looked at"],
  ]) {
    const { page, load } = makePage(() => [200, { ok: true, outcome: { files_changed: ["a.txt"], missed } }]);
    load("work-receipt.js");
    const card = page.RecodeWorkReceipt.buildReceiptCard({ files: [{ path: "a.txt" }] }, null, null);
    await card.all().find((node) => node.textContent === "Undo Turn").fire("click");
    assert.ok(card.textContent.includes(said), card.textContent);
    assert.ok(!card.textContent.includes("no copy: pgdata/"), card.textContent);
  }
});

test("a list of bake-offs that cannot be read is not passed over", async () => {
  const { page, load, body } = makePage(() => [500, wrong]);
  load("bakeoff.js");
  page.RecodeBakeoff.openModal();
  await settled();
  const banner = body.querySelector(".rc-ship-banner");
  assert.equal(banner.hidden, false);
  assert.ok(banner.textContent.includes(wrong.message));
});

test("damaged runs do not hide the automations, and the inbox does not say that it is empty", async () => {
  const source = dashboardScript();
  const part = source.slice(source.indexOf("function renderAutomationsUi() {"), source.indexOf("async function createAutomation("));
  const job = { id: "auto-1", name: "Check", schedule_label: "Hourly", command: "true", approved: true };
  const names = ["automations-list", "automations-runs-list", "automations-unread-badge", "automations-feedback"];
  const load = async (answer) => {
    const ui = Object.fromEntries(names.map((name) => [name, makeElement("div")]));
    const { page } = makePage(() => [200, answer]);
    Object.assign(page, {
      ui,
      automationsData: {},
      apiHeaders: () => ({}),
      safe: (text) => String(text ?? ""),
      setBanner: (box, text) => { box.textContent = text; },
    });
    vm.runInContext(part, page);
    await page.loadAutomations();
    return names.map((name) => ui[name].textContent);
  };
  const good = await load({ automations: [job], runs: [], unread_count: 0 });
  assert.match(good[0], /Check · Hourly/);
  assert.match(good[1], /Inbox is empty/);
  assert.equal(good[2], "0 unread");
  assert.equal(good[3], "");
  const bad = await load({ automations: [job], runs: null, unread_count: null, runs_error: wrong });
  assert.match(bad[0], /Check · Hourly/);
  assert.match(bad[1], /cannot be shown/);
  assert.equal(bad[2], "unread unknown");
  assert.equal(bad[3], wrong.message);
});
