"use strict";

// Every entry of the side bar opens a screen in the same place and in the same way, whoever opens it: a click, Search or
// another screen. A screen says what it is, and what can be done when there is nothing in it yet.
const test = require("node:test");
const assert = require("node:assert/strict");
const { atWork, dashboard, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

const NOTHING = {
  "GET /api/takes": () => ({ takes: [] }),
  "GET /api/workspaces": () => ({ current: "/work/shop", current_name: "shop", recent: [] }),
  "GET /api/walkaway/runs?current_project=true": () => ({ runs: [] }),
  "GET /api/swarms?current_project=true": () => ({ swarms: [] }),
  "GET /api/orbs?current_project=true": () => ({ orbs: [] }),
  "GET /api/providers": () => ({ providers: [{ connected: true }] }),
  "GET /api/bots/inbox": () => ({ items: [] }),
  "GET /api/threads": () => ({ threads: [] }),
  "GET /api/inbox": () => ({ items: [], count: 0 }),
  "GET /api/coordinator/board": () => ({ cards: [], inbox: [] }),
  "GET /api/plugins": () => ({ plugins: [], offers: [] }),
};
const TASK = {
  id: "thr-1", title: "Round the prices", prompt: "Round the prices", branch: "recode/prices", status: "verified_ready", isolated_worktree: true,
  strategy: "single", verify_status: "passed", review_status: "clean", review_findings: [], attempts: [], diff_added: 1, diff_removed: 1, diff_files: 1,
  output_tail: "The prices are rounded.",
};
const CARD = { id: "worktree:thr-1", item_id: "thr-1", source: "worktree", lane: "ready_review", title: "Round the prices", subtitle: "recode/prices, +1 −1 in 1 file", open_comments: 0 };
const WAITS = { id: "worktree_review:thr-1", kind: "worktree_review", target_id: "thr-1", title: "Round the prices", detail: "Ready to review" };
const LINES = [" const cents = 3;", "-return price;", "+return Math.round(price);", "\\ No newline at end of file"];
const CHANGES = { files: [{
  path: "src/price.mjs", status: "M", added: 1, removed: 1, truncated: false, hunks: [{ header: "@@ -7,2 +7,2 @@", lines: LINES }],
  diff: `diff --git a/src/price.mjs b/src/price.mjs\n--- a/src/price.mjs\n+++ b/src/price.mjs\n@@ -7,2 +7,2 @@\n${LINES.join("\n")}\n`,
}] };
const ONE_TASK = {
  "GET /api/threads": () => ({ threads: [TASK] }),
  "GET /api/coordinator/board": () => ({ cards: [CARD], inbox: [WAITS] }),
  "GET /api/changes?worktree_id=thr-1": () => CHANGES,
  "GET /api/changes/comments?target_id=thr-1": () => ({ comments: [] }),
};

async function open(answers = {}) {
  const page = openPage({ answers: { ...NOTHING, ...answers } });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  for (const name of ["project-tools.js", "rebot-home.js", "walkaway.js", "coordinator.js"]) page.load(name);
  page.loadsParts("diff-view");
  await page.pass(50);
  return page;
}
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const screens = (page) => page.$("workspace-views").children.filter((one) => one.getAttribute("role") === "tabpanel");
const onScreen = (page) => screens(page).filter((one) => !one.hidden).map((one) => one.id);
const marked = (page) => page.document.querySelectorAll(".rail-nav .rail-item").filter((one) => one.classList.contains("active")).map((one) => one.id);
const press = (scope, name) => {
  const button = scope.querySelectorAll("button").find((one) => words(one) === name);
  assert.ok(button, `there is no "${name}" in "${words(scope).slice(0, 300)}"`);
  button.click();
};

test("each entry of the side bar leads to one screen, and leaves the one before", async () => {
  const page = await open();
  const entries = page.document.querySelectorAll(".rail-nav [role=tab]");
  assert.ok(entries.length > 12);
  for (const entry of entries) {
    entry.click();
    await page.settle();
    assert.deepEqual(onScreen(page), [entry.getAttribute("aria-controls")], entry.id);
    assert.deepEqual(marked(page), [entry.id]);
    assert.equal(entry.getAttribute("aria-selected"), "true");
  }
});

test("a screen that is opened without a click is on the screen too", async () => {
  const page = await open();
  const views = page.of("getViewMap()");
  for (const from of ["home", "walkaway", "board", "session"]) {
    for (const to of ["files", "home", "walkaway", "cli"].filter((one) => one !== from)) {
      page.page.switchView(from);
      page.page.switchView(to);
      await page.settle();
      assert.deepEqual(onScreen(page), [views[to].panel.id], `from ${from} to ${to}`);
      assert.deepEqual(marked(page), [views[to].nav.id]);
    }
  }
});

test("a new chat is on the screen, wherever it was asked for", async () => {
  const page = await open();
  for (const from of ["home", "walkaway", "board"]) {
    page.page.switchView(from);
    page.$("rail-new-chat-btn").click();
    await page.settle();
    assert.deepEqual(onScreen(page), ["session-view"], `from ${from}`);
  }
});

test("a screen stands beside the chat, also Home and the Board", async () => {
  const page = await open();
  page.page.switchView("session");
  for (const view of ["home", "board", "walkaway"]) {
    page.page.setSplitView(view);
    await page.settle();
    assert.deepEqual(onScreen(page).sort(), ["session-view", page.of("getViewMap()")[view].panel.id].sort());
  }
});

test("a written screen names itself once, with the words of the side bar", async () => {
  const page = await open();
  for (const screen of screens(page).filter((one) => one.querySelector(".secondary-head"))) {
    const entry = page.document.querySelectorAll(".rail-nav [role=tab]").find((one) => one.getAttribute("aria-controls") === screen.id);
    const heads = screen.querySelectorAll("h1");
    assert.equal(heads.length, 1, screen.id);
    assert.equal(words(heads[0]), entry.getAttribute("aria-label"), screen.id);
    assert.match(words(screen.querySelector(".secondary-head p")), /\.$/, `${screen.id} says in a sentence what it is for`);
  }
});

test("the Board is a screen, and an empty one says how to begin", async () => {
  const page = await open();
  page.$("nav-board").click();
  await page.settle();
  assert.equal(page.document.querySelector("[role=dialog] .board-lane, .rc-coord-backdrop"), null, "nothing lies over the page");
  const board = page.$("board-view");
  assert.match(words(board), /Nothing is running/);
  assert.equal(board.querySelectorAll(".board-lane").length, 0, "five empty columns say nothing");
  assert.ok(board.querySelector("#thread-prompt-input"), "a task is started here");
  assert.equal(page.$("saved-sessions-view").querySelector("#thread-prompt-input"), null, "History has the chats");
});

test("a task on the Board opens with what it changed, and Back leads to the others", async () => {
  const page = await open(ONE_TASK);
  page.$("nav-board").click();
  await page.settle();
  const board = page.$("board-view");
  assert.equal(page.$("rail-board-badge").textContent, "1");
  assert.match(words(page.$("board-waiting")), /Waits for you.*Round the prices/);
  assert.deepEqual(board.querySelectorAll(".board-lane h2").map(words), ["Working0", "Needs you0", "Ready to review1", "Merged0", "Stopped0"]);

  board.querySelector(".board-card").click();
  await page.settle();
  assert.equal(page.$("board-overview").hidden, true);
  assert.match(words(page.$("threads-list")), /Round the prices.*The prices are rounded\./);
  assert.match(words(page.$("board-changes")), /It changed 1 file.*src\/price\.mjs/);
  assert.doesNotMatch(words(page.$("board-changes")), /diff --git|\+\+\+ b/, "the head of a patch is for programs");

  page.$("board-back").click();
  await page.settle();
  assert.equal(page.$("board-task").hidden, true);
  assert.equal(page.$("board-overview").hidden, false);
});

/** The Board with its one task open. */
async function openTask(answers = {}) {
  const page = await open({ ...ONE_TASK, ...answers });
  page.$("nav-board").click();
  await page.settle();
  page.$("board-view").querySelector(".board-card").click();
  await page.settle();
  const changes = page.$("board-changes");
  const numbers = () => changes.querySelectorAll(".diff-number");
  const write = async (text) => {
    const form = changes.querySelector(".diff-write");
    form.querySelector("textarea").value = text;
    form.dispatchEvent(new Event("submit", { cancelable: true }));
    await page.settle();
  };
  return { ...page, changes, numbers, write };
}
const SAID = { id: "c-1", file_path: "src/price.mjs", line_num: 8, body: "Round down", resolved: false };

test("a comment stands at its line, with the number that this line has now", async () => {
  const said = [];
  const { asked, changes, numbers, write, document } = await openTask({
    "GET /api/changes/comments?target_id=thr-1": () => ({ comments: said }),
    "POST /api/changes/comments": () => { said.push(SAID); return { ok: true }; },
  });
  assert.deepEqual(numbers().map((one) => one.textContent), ["7", "", "8"], "a line that is gone has no number");
  numbers().at(-1).click();
  await write("Round down");
  const sent = asked.find((one) => one.what === "POST /api/changes/comments");
  assert.deepEqual({ ...sent.body }, { target_id: "thr-1", file_path: "src/price.mjs", line_num: 8, body: "Round down" });
  assert.equal(words(changes.querySelector(".diff-comment p")), "Round down");
  assert.match(words(changes.querySelector(".board-send")), /Send 1 comment to the agent/);
  assert.ok(document.activeElement === numbers().at(-1), "the cursor is back at the line, which was drawn again");
});

test("a comment that could not be kept or removed says why, where it is", async () => {
  const { changes, numbers, write, settle } = await openTask({
    "GET /api/changes/comments?target_id=thr-1": () => ({ comments: [SAID] }),
    "POST /api/changes/comments": () => ({ code: 500, message: "The disk is full." }),
    "DELETE /api/changes/comments/c-1": () => ({ code: 500, message: "The file is locked." }),
  });
  press(changes.querySelector(".diff-comment"), "Remove");
  await settle();
  assert.match(words(changes.querySelector(".diff-comment")), /Round down.*The file is locked\./);
  numbers()[0].click();
  await write("And here?");
  assert.match(words(changes.querySelector(".diff-write")), /The disk is full\./);
  assert.equal(changes.querySelector(".diff-write textarea").value, "And here?");
});

test("what is written on the Board stays when the agent goes on, and the rest comes afterwards", async () => {
  let files = CHANGES.files;
  let news;
  const stream = new ReadableStream({ start: (line) => { news = () => line.enqueue(new TextEncoder().encode("event: board\ndata: {}\n\n")); } });
  const { changes, numbers, settle } = await openTask({
    "GET /api/changes?worktree_id=thr-1": () => ({ files }), "GET /api/coordinator/stream": () => ({ stream }),
  });
  numbers()[0].click();
  changes.querySelector(".diff-write textarea").value = "Half a comm";
  files = [...CHANGES.files, { ...CHANGES.files[0], path: "src/tax.mjs" }];
  news();
  await settle();
  assert.equal(changes.querySelector(".diff-write textarea").value, "Half a comm");
  press(changes.querySelector(".diff-write"), "Cancel");
  await settle();
  assert.match(words(changes), /It changed 2 files.*src\/tax\.mjs/);
});

test("a comment on a file that is no longer changed is still there, under its name", async () => {
  const { changes } = await openTask({ "GET /api/changes/comments?target_id=thr-1": () => ({ comments: [{ ...SAID, file_path: "src/old.mjs" }] }) });
  const box = changes.querySelectorAll(".board-file").at(-1);
  assert.match(words(box), /^src\/old\.mjs.*as it was.*on line 8: Round down/);
});

test("the rest of a long change can be asked for on the Board", async () => {
  const [file] = CHANGES.files;
  const { changes, settle } = await openTask({
    "GET /api/changes?worktree_id=thr-1": () => ({ files: [{ ...file, truncated: true }] }),
    "GET /api/changes?worktree_id=thr-1&file=src%2Fprice.mjs": () => ({ files: [{ ...file, hunks: [...file.hunks, { header: "@@ -90 +90 @@", lines: ["+last of all"] }] }] }),
  });
  assert.doesNotMatch(words(changes), /last of all/);
  press(changes, "Show all of it");
  await settle();
  assert.match(words(changes), /last of all/);
});

test("what waits for the person has a button that leads there", async () => {
  const item = (kind, target_id) => ({ id: `${kind}:${target_id}`, kind, target_id, title: kind, detail: "" });
  const inbox = [item("walkaway_fuse", "wa-1"), item("field_blocker", "active"), item("plugin_grants", "p-1"), item("diff_comment", "thr-1"), item("worktree_review", "thr-1")];
  const page = await open({ "GET /api/coordinator/board": () => ({ cards: [], inbox }) });
  page.$("nav-board").click();
  await page.settle();
  for (const row of page.$("board-waiting").querySelectorAll(".board-waits")) {
    assert.ok(row.querySelectorAll("button").length > 0, words(row));
  }
  press(page.$("board-waiting").querySelectorAll(".board-waits")[1], "Go to the browser");
  await page.settle();
  assert.deepEqual(onScreen(page), ["field-view"]);
});

test("the Board says what went wrong", async () => {
  const page = await open({ "GET /api/coordinator/board": () => ({ code: 500, message: "The list could not be read." }) });
  page.$("nav-board").click();
  await page.settle();
  assert.equal(page.$("thread-feedback").hidden, false);
  assert.equal(words(page.$("thread-feedback")), "The list could not be read.");
});

test("Plugins is a screen, says how to get one, and shows what one asks for", async () => {
  const plugin = { id: "notes", enabled: false, bundle_sha_short: "ab12", needs_approval: true, manifest: { title: "Notes", version: "1.0.0" }, pending_capabilities: [{ name: "storage" }] };
  let plugins = [];
  const page = await open({ "GET /api/plugins": () => ({ plugins, offers: [] }) });
  page.load("plugins.js");
  page.page.loadPart = async () => {};
  page.$("nav-plugins").click();
  await page.settle();
  const screen = page.$("plugins-view");
  assert.equal(page.document.querySelector(".rc-plugins-backdrop"), null, "nothing lies over the page");
  assert.match(words(screen), /No plugins yet/);
  plugins = [plugin];
  page.page.switchView("session");
  page.page.switchView("plugins");
  await page.settle();
  assert.match(words(screen), /Notes.*storage/);
});

// The side bar, the chat, the panels and every screen, as they are before anything was opened.
test("the whole page writes its buttons, headings and hints the same way", async () => {
  const page = await open();
  assert.deepEqual(oddWords(page.document.body), []);
});

test("what is on or off looks the same on every screen", async () => {
  const page = await open();
  const odd = [];
  for (const { panel, label } of Object.values(page.of("getViewMap()"))) {
    for (const box of panel?.querySelectorAll('input[type="checkbox"]') ?? []) {
      if (!box.closest("label.tick")) odd.push(`${label}: ${box.id}`);
    }
  }
  assert.deepEqual(odd, []);
});

test("every tool is one click away, without a group inside the group", async () => {
  const page = await open();
  const tools = page.$("rail-tools-list");
  assert.deepEqual(tools.querySelectorAll('[aria-expanded]').map((node) => node.id), []);
  assert.equal(page.$("nav-labs").parentElement, tools);
  page.$("nav-labs").click();
  await page.settle();
  const panel = page.$("labs-view");
  assert.equal(panel.hidden, false);
  assert.deepEqual(panel.querySelectorAll("h1").map((node) => node.textContent), ["Labs"], "it is called what its entry is called");
  assert.deepEqual(panel.querySelectorAll('[role="tab"]').map((node) => node.textContent.trim()), ["Compare models", "Automations", "Shared features"]);
  page.$("orch-tab-shared").click();
  assert.equal(page.$("orch-panel-shared").hidden, false);
  assert.equal(page.$("orch-panel-arena").hidden, true);
  assert.ok(page.$("orch-panel-shared").contains(page.$("labs-switch")));
});
