"use strict";

// Search (⌘K) finds the chats, the files, the screens and what can be done here. It calls every screen what the side bar
// calls it, and it says what a thing does in words that need no manual.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboard, openPage, say } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");

const TAKES = {
  takes: [
    { id: "tk_1", title: "Fix the player", message_count: 4, updated_ms: Date.now() - 120_000 },
    { id: "tk_2", title: "Rename the shop", message_count: 1, updated_ms: Date.now() - 7_200_000 },
  ],
};
const FILES = {
  root: "/work/shop", project_name: "shop",
  files: ["README.md", "src/rate-limit.mjs", "src/unlimited.mjs", "docs/limits/notes.md"].map((path) => ({ path, size: 10 })),
};

async function openIt(answers = {}) {
  const page = openPage({
    answers: {
      "GET /api/takes": () => TAKES, "GET /api/files": () => FILES,
      "POST /api/files/read": ({ body }) => ({ path: body.path, content: `text of ${body.path}` }),
      "POST /api/takes/tk_2/resume": () => ({ chat: "chat-2" }),
      ...answers,
    },
  });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  const key = async (name, more = {}) => {
    (page.document.activeElement ?? page.document.body).dispatchEvent(new Event("keydown", { key: name, bubbles: true, cancelable: true, ...more }));
    await page.pass(50);
  };
  const find = async (text) => {
    if (page.$("cmdk-modal").hidden) await key("k", { metaKey: true });
    page.$("cmdk-input").value = text;
    page.$("cmdk-input").dispatchEvent(new Event("input", { bubbles: true }));
    await page.pass(50);
  };
  const rows = () => [...page.$("cmdk-list").querySelectorAll(".cmdk-item")];
  const names = () => rows().map((row) => row.querySelector("strong").textContent);
  return { page, key, find, rows, names };
}

test("a chat is found by its name, and opened", async () => {
  const { page, key, find, names, rows } = await openIt();
  await find("rename");
  assert.equal(names()[0], "Rename the shop");
  assert.match(rows()[0].textContent, /Chat/);
  await key("Enter");
  assert.ok(page.asked.some(({ what }) => what === "POST /api/takes/tk_2/resume"));
  assert.equal(page.$("cmdk-modal").hidden, true);
});

test("a file is found by a part of its name, the likeliest first, and opened in Files", async () => {
  const { page, key, find, names } = await openIt();
  await find("limit");
  const files = names().filter((name) => /\.m(js|d)$/.test(name));
  assert.deepEqual(files, ["rate-limit.mjs", "unlimited.mjs", "notes.md"]);
  await find("rate-lim");
  assert.equal(names()[0], "rate-limit.mjs");
  await key("Enter");
  assert.equal(page.$("files-view").hidden, false);
  assert.equal(page.$("editor-textarea").value, "text of src/rate-limit.mjs");
});

test("with nothing typed there are the last chats, then the screens, then what can be done", async () => {
  const { page, find, names } = await openIt();
  await find("");
  assert.deepEqual([...page.$("cmdk-list").querySelectorAll(".cmdk-group")].map((one) => one.textContent), ["Recent chats", "Go to", "Actions"]);
  assert.deepEqual(names().slice(0, 3), ["Fix the player", "Rename the shop", "Home"]);
  assert.ok(names().includes("New chat"));
});

test("Search calls every screen what the side bar and the top of the page call it", async () => {
  const { page } = await openIt();
  const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
  const screens = page.of("searchEntries()").filter(({ kind }) => kind === "Screen").map(({ title }) => title);
  const views = Object.entries(page.of("getViewMap()"));
  assert.ok(views.length > 10);
  for (const [view, { nav, label }] of views) {
    assert.equal(words(nav.querySelector("span")), label, `the button for ${view}`);
    assert.equal(nav.getAttribute("aria-label") ?? label, label, `the button for ${view}, read aloud`);
    assert.equal(screens.filter((title) => title === label).length, 1, `${label} is in Search once`);
  }
  assert.equal(words(page.$("nav-walkaway").querySelector("span")), "Background runs");
  assert.ok(screens.includes("Background runs"));
});

// Names of things keep their capitals. Anything else that has one in the middle of a line is a Title In Title Case.
const NAMES = /^(I|A|Mac|GitHub|Discord|Slack|Claude|Code|Codex|Pi|Gemini|Neon|Opus|ChatGPT|Linux|Home|Files|Chat|Recodeing|Markdown|HTML|CLI|PR|AGENTS\.md|DESIGN\.md|README|WebGPU|WebMCP|Git|ID|OK)\b/;
const INSIDE = /orbd|wgsl|opfs|wasm\b|rbac|\bsse\b|sha-?256|\bdom\b|kanban|\bmint\b|sota|harness|bitter|seq pointer|rebot|walk ?away|coordinator|capability|satellite|enroll|oracle\b|zero-|deterministic|hash-bound|surface|leverage|worktree/i;

test("Search and the slash commands speak in plain words, and no line is in title case", async () => {
  const { page } = await openIt();
  const entries = page.of("searchEntries()").filter(({ kind }) => kind !== "Theme" && kind !== "Chat");
  assert.ok(entries.length > 60, "every action, screen and command is there");
  const wrong = [];
  for (const { title, detail, kind } of entries) {
    for (const line of kind === "Command" ? [detail] : [title, detail]) {
      if (INSIDE.test(line)) wrong.push(`${title}: "${line}" has a word from the inside`);
      const [, ...later] = line.split(/\s+/);
      const capitals = later.filter((word, at) => /^[A-Z]/.test(word) && !NAMES.test(word) && !/[.:?]$/.test(later[at - 1] ?? line.split(/\s+/)[0]));
      if (capitals.length) wrong.push(`${title}: "${line}" is in title case (${capitals.join(", ")})`);
      if (line.length > 72) wrong.push(`${title}: "${line}" is too long for its row`);
    }
    if (!detail && kind !== "Command") continue;
    if (/\.$/.test(detail)) wrong.push(`${title}: a row ends without a full stop`);
  }
  assert.deepEqual(wrong, []);
  const twice = entries.map(({ title }) => title).filter((title, at, all) => all.indexOf(title) !== at);
  assert.deepEqual([...twice], [], "nothing is there twice");
});

test("Search is closed again, and the message, the cursor and the focus are where they were", async () => {
  const { page, key, find } = await openIt();
  page.type("half a mes");
  page.$("prompt").setSelectionRange(4, 4);
  await find("model");
  assert.equal(page.document.activeElement, page.$("cmdk-input"));
  await key("Escape");
  assert.equal(page.$("cmdk-modal").hidden, true);
  assert.equal(page.document.activeElement, page.$("prompt"));
  assert.deepEqual([page.$("prompt").value, page.$("prompt").selectionStart], ["half a mes", 4]);
});

test("the arrows go through the rows and around, and a search with no result says so", async () => {
  const { page, key, find, rows } = await openIt();
  await find("theme");
  const at = () => rows().findIndex((row) => row.getAttribute("aria-selected") === "true");
  assert.equal(at(), 0);
  await key("ArrowUp");
  assert.equal(at(), rows().length - 1);
  assert.equal(page.$("cmdk-input").getAttribute("aria-activedescendant"), rows().at(-1).id);
  await key("ArrowDown");
  assert.equal(at(), 0);
  await find("zzqqxx");
  assert.equal(rows().length, 0);
  assert.match(page.$("cmdk-list").textContent, /Nothing found for “zzqqxx”/);
});

test("the chat that is on the screen is not offered as one to go to", async () => {
  const { page, find, names } = await openIt();
  await say(page, "Count the boxes");
  await find("");
  assert.equal(names().includes("Count the boxes"), false);
});

test("the words may come in any order, and be other words for the thing", async () => {
  const { page } = await openIt();
  const first = (typed) => page.of("searchFor")(typed)[0]?.title;
  assert.deepEqual(
    ["create portal preview", "new box", "clear labels", "what needs me", "add project github", "phone push alerts ntfy", "connect mac mini", "permissions"].map(first),
    ["Create a preview link", "Create an always-on app", "Show a label on every button", "What needs me?", "Clone a project from GitHub", "Alerts on your phone", "Connect a Mac for builds", "What the agent may do"],
  );
});

test("a thing to do comes before the command for it, unless the slash is typed", async () => {
  const { page } = await openIt();
  const titles = (typed) => page.of("searchFor")(typed).map(({ title }) => title);
  assert.equal(titles("mod")[0], "Choose a model");
  assert.equal(titles("/model")[0], "/model");
});

test("a private link is offered for copying only where the page is open to other devices", async () => {
  const { page } = await openIt();
  const offered = () => page.of("searchFor")("copy private link").length > 0;
  assert.equal(offered(), false);
  page.page.location.protocol = "https:";
  assert.equal(offered(), true);
});
