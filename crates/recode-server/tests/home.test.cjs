"use strict";

// Home is where work starts and where it is picked up again. It has the message box of the chat, it begins a chat of its
// own for what is typed there, and a part of it that has nothing to say is not there.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { atWork, dashboard, messages, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");

const ui = (name) => fs.readFileSync(path.join(__dirname, "../ui", name), "utf8");
const TAKES = {
  takes: [
    { id: "tk_1", title: "Fix the player", message_count: 4, model: "anthropic/claude-sonnet-5-6", updated_ms: Date.now() - 120_000, open: { chat: "chat-9", state: "working" } },
    { id: "tk_2", title: "Rename the shop", message_count: 1, model: "claude-agent/opus", updated_ms: Date.now() - 7_200_000 },
  ],
};
const FOLDERS = {
  current: "/work/shop", current_name: "shop",
  recent: [{ name: "shop", path: "/work/shop", current: true, exists: true }, { name: "blog", path: "/work/blog", exists: true }],
};
const EMPTY = {
  "GET /api/takes": () => ({ takes: [] }),
  "GET /api/workspaces": () => ({ ...FOLDERS, recent: FOLDERS.recent.slice(0, 1) }),
  "GET /api/walkaway/runs?current_project=true": () => ({ runs: [] }),
  "GET /api/swarms?current_project=true": () => ({ swarms: [] }),
  "GET /api/orbs?current_project=true": () => ({ orbs: [] }),
  "GET /api/providers": () => ({ providers: [{ connected: true }] }),
  "GET /api/bots/inbox": () => ({ code: 404, error: "Bots are off." }),
};

/** Opens Home on `page`. */
async function home(page) {
  page.load("project-tools.js");
  page.load("rebot-home.js");
  page.$("nav-home").click();
  await page.settle();
  return page.$("home-view");
}
async function openHome(answers = {}) {
  const page = openPage({ answers: { ...EMPTY, ...answers } });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  return { page, view: await home(page) };
}
const words = (node) => node.textContent.replace(/\s+/g, " ");
const chosen = (view) => view.querySelectorAll(".rebot-mode-opt").find((one) => one.getAttribute("aria-selected") === "true");

test("what is typed on Home begins a chat of its own, and the chat that works goes on", async () => {
  const { page, a } = await atWork("Fix the limiter", { answers: EMPTY });
  const before = messages(a).length;
  const view = await home(page);
  assert.equal(chosen(view).textContent, "Chat", "a plain chat is what it starts with");
  const box = view.querySelector("textarea");
  box.value = "Explain this project";
  box.dispatchEvent(new Event("input", { bubbles: true }));
  box.dispatchEvent(new Event("keydown", { key: "Enter", bubbles: true }));
  await page.settle();
  const b = page.line();
  assert.notEqual(b, a, "it has a line of its own");
  b.open({ chat: "chat-1" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  assert.deepEqual(messages(b), ["Explain this project"]);
  assert.equal(messages(a).length, before, "nothing went to the chat that was open");
  assert.equal(view.hidden, true, "the chat is on the screen now");
});

test("a part of Home that has nothing to say is not there", async () => {
  const { view } = await openHome();
  assert.doesNotMatch(words(view), /unavailable|not be read|Off\b|coordinator|board|decision|In progress|Recent chats/i);
  assert.match(words(view), /Open folder/);
});

test("what could not be read is said once, in words", async () => {
  const failed = () => ({ code: 500, error: "no" });
  const { view } = await openHome({
    "GET /api/swarms?current_project=true": failed, "GET /api/orbs?current_project=true": failed, "GET /api/bots/inbox": failed,
  });
  assert.match(words(view), /Could not read the swarms, the remote agents and the inbox/);
});

test("work that goes on comes before the chats, and says how it stands in words", async () => {
  const { view } = await openHome({
    "GET /api/takes": () => TAKES,
    "GET /api/workspaces": () => FOLDERS,
    "GET /api/walkaway/runs?current_project=true": () => ({ runs: [
      { id: "r1", title: "Tidy the tests", state: "RUNNING", branch: "walk/tidy" }, { id: "r2", title: "Old run", state: "COMPLETED" },
    ] }),
    "GET /api/swarms?current_project=true": () => ({ swarms: [{ id: "s1", title: "Plan the release", status: "running" }] }),
  });
  const said = words(view);
  for (const part of ["In progress", "Tidy the tests", "Plan the release", "Recent chats", "Fix the player", "Folders", "blog"]) {
    assert.ok(said.includes(part), part);
  }
  assert.ok(said.indexOf("In progress") < said.indexOf("Recent chats"));
  assert.doesNotMatch(said, /RUNNING|COMPLETED|walk\/tidy ·|→/);
  assert.match(said, /Working/, "a chat that works says so");
  assert.match(said, /Claude Sonnet 5\.6/, "a model has the name it has in the message box");
  assert.match(said, /, 1 message(?!s)/);
});

test("the message box of Home is the one of the chat", async () => {
  const { view } = await openHome();
  const form = view.querySelector("form");
  assert.ok(form.classList.contains("composer"));
  assert.equal(form.querySelector(".composer-send-btn").type, "submit");
  assert.doesNotMatch(ui("rebot-home.css"), /rebot-composer-card|rebot-send-btn|rebot-prompt-area\s*\{|rebot-starter/, "it has no look of its own");
});

test("Home and an empty chat ask the same question and offer the same first steps", async () => {
  const { page, view } = await openHome();
  const offered = (root) => root.querySelectorAll(".suggestion").map((one) => one.textContent.trim());
  assert.ok(offered(view).length >= 2);
  assert.deepEqual(offered(view), offered(page.$("suggestions")));
  assert.equal(view.querySelector("h1").textContent, page.$("empty-title").textContent);
});
