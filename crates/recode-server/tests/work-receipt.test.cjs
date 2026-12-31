"use strict";
// The card under an answer that changed files: what this answer did, and what a person does next.
const assert = require("node:assert/strict");
const test = require("node:test");
const { atWork, dashboard, openPage, reply, system } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

const CHANGED = {
  is_git_repo: true, checkpoints: [],
  files: [
    { path: "notes.md", added: 40, removed: 0, status: "M" }, { path: "src/limit.mjs", added: 3, removed: 1, status: "M" },
    { path: "tests/limit.test.mjs", added: 1, removed: 3, status: "M" },
  ],
};

/** A chat whose agent has just answered. `files` is what the answer changed. */
async function answered({ files = ["src/limit.mjs", "tests/limit.test.mjs"], missed = [], answers = {} } = {}) {
  const { page, a } = await atWork("Fix the limiter", {
    answers: { "GET /api/changes": () => CHANGED, "GET /api/undo": () => ({ newest: { files, missed } }), ...answers },
  });
  page.load("work-receipt.js");
  page.loadsParts("diff-view", "changes-view", "changes-tabs");
  a.say(system("notice", { level: "info", text: "Model response for step 1 is arriving." }));
  a.keep(reply("The window slides now."), system("turn_finished", { stop_reason: "end_turn" }), system("idle"));
  await page.pass(500);
  const card = () => page.$("timeline").querySelector(".wr-card");
  const press = async (name) => {
    const button = card().querySelectorAll("button").find((one) => one.textContent.trim() === name);
    assert.ok(button, `there is no "${name}" in "${card().textContent}"`);
    button.click();
    await page.pass(50);
  };
  return { ...page, card, press };
}

test("the card names the files that the answer changed, not all that is not committed", async () => {
  const { card } = await answered();
  assert.match(card().textContent, /2 files changed/);
  assert.deepEqual(card().querySelectorAll(".wr-file").map((row) => row.textContent), ["src/limit.mjs+3 -1", "tests/limit.test.mjs+1 -3"]);
});

test("a question that changed nothing gets no card, however much is not committed", async () => {
  const { card } = await answered({ files: [] });
  assert.ok(card() === null, card()?.textContent);
});

test("a press on a file shows its changes", async () => {
  const { $, card, load, pass } = await answered();
  card().querySelectorAll(".wr-file")[1].click();
  await pass(50);
  assert.equal($("changes-modal").hidden, false);
  assert.equal($("changes-modal").querySelector(".changes-file[aria-current]").title, "tests/limit.test.mjs");
});

test("Step by step opens the changes there, and not beside them", async () => {
  const { $, press, asked } = await answered({
    answers: { "GET /api/changes/tour/ranges": () => ({ presets: [] }), "POST /api/changes/tour": () => ({ range: "working", overview: "2 files changed.", steps: [] }) },
  });
  await press("More");
  await press("Step by step");
  assert.equal($("changes-modal").hidden, false);
  assert.equal($("changes-modal").querySelector("[role=tab][aria-selected=true]").textContent, "Step by step");
  assert.deepEqual(asked.filter((one) => one.what === "POST /api/changes/tour").map((one) => one.body.range), ["working"]);
});

test("the card has two buttons and the rest behind a third, written like the rest of the page", async () => {
  const { card, press } = await answered();
  const inSight = () => card().querySelectorAll("button").filter((one) => !one.classList.contains("wr-file") && !one.closest("[hidden]"));
  const names = () => inSight().map((one) => one.textContent.trim());
  assert.deepEqual(names(), ["See the changes", "Undo", "More"]);
  assert.deepEqual(oddWords(card()), []);
  await press("More");
  assert.deepEqual(names().slice(0, 5), ["See the changes", "Undo", "Less", "Step by step", "Save a checkpoint"]);
  assert.equal(inSight()[2].getAttribute("aria-expanded"), "true");
  await press("Less");
  assert.deepEqual(names(), ["See the changes", "Undo", "More"]);
});

test("an undo that was refused says why, and can be pressed again", async () => {
  let code = 409;
  const { card, press } = await answered({
    answers: { "POST /api/undo/apply": () => (code === 409 ? { code, message: "Nothing was undone: the agent is at work." } : { ok: true, outcome: { id: "turn-1" } }) },
  });
  await press("Undo");
  assert.match(card().textContent, /Nothing was undone: the agent is at work\./);
  code = 200;
  await press("Undo");
  assert.doesNotMatch(card().textContent, /Nothing was undone/);
  await press("Redo");
});

test("a checkpoint that was not saved says why", async () => {
  const { card, press } = await answered({ answers: { "POST /api/changes/checkpoint": () => ({ code: 500, message: "The disk is full." }) } });
  await press("Save a checkpoint");
  assert.match(card().textContent, /The disk is full\./);
});

test("an answer that ends in another chat is asked about under the name of that chat", async () => {
  const { page, a } = await atWork("Fix the limiter", {
    answers: { "GET /api/changes": () => CHANGED, "GET /api/undo": () => ({ newest: { files: ["src/limit.mjs"] } }) },
  });
  page.load("work-receipt.js");
  a.say(system("notice", { level: "info", text: "Model response for step 1 is arriving." }));
  page.$("rail-new-chat-btn").click();
  await page.settle();
  page.line().open({ chat: "chat-1" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  a.keep(reply("The window slides now."), system("turn_finished", { stop_reason: "end_turn" }), system("idle"));
  await page.pass(500);
  assert.deepEqual(page.asked.filter((one) => one.what === "GET /api/undo").map((one) => one.headers["x-recode-chat"]), ["chat-a"]);
  assert.ok(page.$("timeline").querySelector(".wr-card") === null, "the card is not in the chat on the screen");
});

test("files without a copy are named on the card, and get one of their own when there is nothing else", async () => {
  const { card } = await answered({ files: [], missed: ["big.bin", "pgdata/"] });
  assert.match(card().textContent, /1 file changed/);
  assert.match(card().textContent, /An undo cannot bring this back: big\.bin/);
  assert.match(card().textContent, /Could not be looked at, so what changed there is not known: pgdata\//);
  assert.equal(card().querySelectorAll("button").some((one) => one.textContent === "Undo"), false);
});

test("an undo names what it could not bring back, and a redo takes that away", async () => {
  for (const [missed, said] of [
    [["big.bin"], "Not put back, because there is no copy: big.bin"],
    [["pgdata/"], "Could not be looked at, so what changed there is not known: pgdata/"],
    [["big.bin", "pgdata/"], "there is no copy: big.bin. Could not be looked at"],
  ]) {
    const outcome = { id: "turn-1", files_changed: ["src/limit.mjs"], missed };
    const { card, press } = await answered({
      answers: { "POST /api/undo/apply": () => ({ ok: true, outcome }), "POST /api/undo/redo": () => ({ ok: true, outcome }) },
    });
    await press("Undo");
    assert.ok(card().textContent.includes(said), card().textContent);
    assert.ok(!card().textContent.includes("no copy: pgdata/"), card().textContent);
    await press("Redo");
    assert.ok(!card().textContent.includes(missed[0]), card().textContent);
  }
});

/** The sheet with what Recodeing remembers of the project. */
async function remembered(answers) {
  const shown = openPage({
    answers: {
      "GET /api/memory/lessons": () => ({ lessons: [{ id: "lsn_1", topic: "Build", lesson: "Use --locked." }] }),
      "GET /api/memory/bounce": () => ({ bounce: { enabled: true, threshold_percent: 80, mode: "llm" } }),
      ...answers,
    },
  });
  await shown.settle();
  shown.load("work-receipt.js");
  await shown.page.RecodeWorkReceipt.openLessonsModal();
  await shown.settle();
  const sheet = () => shown.document.querySelector(".sheet");
  const press = async (name) => {
    const button = sheet().querySelectorAll("button").find((one) => one.textContent.trim() === name);
    if (button.type === "submit") button.closest("form").dispatchEvent(new Event("submit", { cancelable: true }));
    else button.click();
    await shown.settle();
  };
  return { ...shown, sheet, press };
}
const wrong = { code: 500, message: "This file is damaged." };

test("a damaged file with what was learned does not hide the setting for long chats, nor the other way round", async () => {
  for (const failing of [null, "GET /api/memory/lessons", "GET /api/memory/bounce"]) {
    const { sheet } = await remembered(failing ? { [failing]: () => wrong } : {});
    const text = sheet().textContent;
    assert.equal(text.includes(wrong.message), failing !== null, text);
    assert.equal(text.includes("Shorten it"), failing !== "GET /api/memory/bounce", text);
    assert.equal(text.includes("Use --locked."), failing !== "GET /api/memory/lessons", text);
    assert.ok(!text.includes("Nothing yet"), "what cannot be read is not nothing");
  }
});

test("a setting for long chats that was not saved says why, and one that was says so", async () => {
  let answer = wrong;
  const { asked, sheet, press } = await remembered({ "POST /api/memory/bounce": () => answer });
  await press("Save");
  assert.ok(sheet().textContent.includes(wrong.message));
  const saved = () => sheet().querySelectorAll("p").some((one) => !one.hidden && one.textContent.startsWith("Saved."));
  assert.equal(saved(), false);
  answer = { ok: true };
  await press("Save");
  assert.equal(saved(), true);
  assert.deepEqual({ ...asked.at(-1).body }, { enabled: true, threshold_percent: 80, mode: "llm" });
});

test("something can be remembered and forgotten, and a refusal is not passed over", async () => {
  let refuse = true;
  const { asked, sheet, press } = await remembered({
    "POST /api/memory/lessons": () => (refuse ? wrong : { ok: true }), "DELETE /api/memory/lessons/lsn_1": () => (refuse ? wrong : { ok: true }),
  });
  const [topic, lesson] = sheet().querySelectorAll("input");
  topic.value = " Tests ";
  lesson.value = " Run them alone ";
  await press("Remember");
  assert.ok(sheet().textContent.includes(wrong.message));
  assert.equal(topic.value, " Tests ", "what was typed is still there");
  await press("Forget");
  assert.equal(sheet().querySelectorAll(".sheet-wrong").filter((one) => !one.hidden).length, 2);
  refuse = false;
  await press("Remember");
  assert.deepEqual({ ...asked.filter((one) => one.what === "POST /api/memory/lessons").at(-1).body }, { topic: "Tests", lesson: "Run them alone" });
  await press("Forget");
  assert.equal(asked.filter((one) => one.what.startsWith("DELETE")).length, 2);
});
