"use strict";
// Comparing two models: what the sheet asks and sends, and what it says when one result is kept. The server's side is
// tested in crates/recode-server/src/changes_api/checkpoint_tests/winners.rs.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboard, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");

const MODELS = {
  orchestrator_provider: "claude-agent", orchestrator_model: "opus", providers: [{ id: "claude-agent", name: "Claude plan" }, { id: "gemini", name: "Gemini" }],
  models: [
    { provider: "claude-agent", model: "opus", label: "Opus 5.6", connected: true },
    { provider: "gemini", model: "gemini-4-neon", label: "Gemini 4 Neon", connected: true },
    { provider: "openai", model: "gpt-x", label: "Not connected", connected: false },
  ],
  available_models: [],
};

function bakeOff(id, more = {}) {
  const variant = (side) => ({ side, spec: { label: `${id} ${side}` }, status: "COMPLETED", branch: `bakeoff/${id}-${side}`, files_changed: ["a.txt"], insertions: 2, deletions: 1, duration_ms: 12500 });
  return { id, project_path: "/work/shop", is_of_open_project: true, applied_winner: null, variant_a: variant("a"), variant_b: variant("b"), ...more };
}

/** The sheet, open, with these comparisons. `apply` answers `[status, data]` when a result is to be kept. */
async function dialog(bakeOffs, apply = () => [200, {}]) {
  const kept = [];
  const answers = { "GET /api/bakeoff": () => ({ bakeoffs: bakeOffs }), "GET /api/providers": () => MODELS, "POST /api/bakeoff": () => ({ bakeoff: bakeOff("bake_9") }) };
  for (const bake of bakeOffs) {
    answers[`GET /api/bakeoff/${bake.id}`] = () => ({ bakeoff: bake });
    answers[`POST /api/bakeoff/${bake.id}/apply`] = ({ body }) => {
      kept.push(body);
      const [code, data] = apply(kept.length);
      return { code, ...data };
    };
  }
  const shown = openPage({ answers });
  await shown.settle();
  shown.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  shown.load("bakeoff.js");
  await shown.pass(50);
  shown.page.RecodeBakeoff.openModal();
  await shown.settle();
  const sheet = () => shown.document.querySelector(".sheet");
  const buttons = (name) => sheet().querySelectorAll("button").filter((node) => node.textContent.trim() === name);
  const click = async (name, at = 0) => {
    assert.ok(buttons(name)[at], `there is no "${name}" in "${sheet().textContent}"`);
    buttons(name)[at].click();
    await shown.settle();
  };
  const says = () => sheet().querySelector(".rc-bake-says").textContent;
  return { ...shown, kept, sheet, buttons, click, says, text: () => sheet().textContent };
}

test("both sides can have any model that is connected, and neither gets words that nobody wrote", async () => {
  const shown = await dialog([]);
  const [a, b] = shown.sheet().querySelectorAll("select");
  const names = (select) => select.querySelectorAll("option").map((option) => option.textContent);
  assert.deepEqual(names(a), ["The model of this chat", "Opus 5.6", "Gemini 4 Neon"]);
  assert.deepEqual([a.value, b.value], ["", "gemini::gemini-4-neon"], "the two differ from the start");
  shown.sheet().querySelector("textarea").value = "Make the page faster";
  shown.sheet().querySelector("form").dispatchEvent(new Event("submit", { cancelable: true }));
  await shown.settle();
  assert.equal(shown.sheet().querySelector(".sheet-wrong").textContent, "");
  const { body } = shown.asked.find((one) => one.what === "POST /api/bakeoff");
  assert.equal(body.prompt, "Make the page faster");
  assert.deepEqual({ ...body.variant_a }, { label: "The model of this chat", style_hint: "" });
  assert.deepEqual({ ...body.variant_b }, { label: "Gemini 4 Neon", provider: "gemini", model: "gemini-4-neon", style_hint: "" });
});

test("the changes of either side are shown step by step", async () => {
  const { page, click, document } = await dialog([bakeOff("bake_1")]);
  const opened = [];
  page.openChangesModal = (where, { range }) => opened.push([where, range]);
  await click("See the changes", 1);
  assert.deepEqual(opened, [["steps", "HEAD..bakeoff/bake_1-b"]]);
  assert.equal(document.querySelector(".sheet"), null, "the comparison is out of the way");
});

test("a comparison in another project offers no button to keep a result", async () => {
  const { buttons, text } = await dialog([bakeOff("bake_1", { is_of_open_project: false })]);
  assert.equal(buttons("Keep A").length, 0);
  assert.equal(buttons("See the changes").length, 2);
  assert.match(text(), /\/work\/shop/);
});

test("the sheet opens with the newest comparison of the open project", async () => {
  const listed = [bakeOff("bake_3", { is_of_open_project: false }), bakeOff("bake_2"), bakeOff("bake_1")];
  const { text, page, settle } = await dialog(listed);
  assert.ok(text().includes("bake_2 a") && !text().includes("bake_3 a"));
  // Also when it is opened once more, after another project was.
  [listed[0].is_of_open_project, listed[1].is_of_open_project] = [true, false];
  page.RecodeBakeoff.openModal();
  await settle();
  assert.ok(text().includes("bake_3 a") && !text().includes("bake_2 a"));
});

test("a kept result says what came, what did not, and how to undo it", async () => {
  const answer = {
    applied: true, files_applied: 2, files_removed: 1, not_applied: { count: 3, names: ["dist/", "run.log"] },
    safety_checkpoint: "cp-1-9", safety_label: "Before keeping variant A",
  };
  const { kept, says, click } = await dialog([bakeOff("bake_1")], () => [200, answer]);
  await click("Keep A");
  assert.deepEqual(kept, [{ winner: "a" }]);
  assert.equal(
    says(),
    "A is in your project now: 2 files written, 1 file deleted. Not taken over: dist/, run.log and 1 more. To undo this, go back to the checkpoint \"Before keeping variant A\".",
  );
  const same = await dialog([bakeOff("bake_1")], () => [200, { applied: true, files_applied: 0, files_removed: 0, safety_checkpoint: null }]);
  await same.click("Keep A");
  assert.equal(same.says(), "A is in your project now: your files had all that it changed already.");
});

test("files that changed since are named, and replaced only after another click", async () => {
  const message = "These files changed in your project since the comparison started: `a.txt`. Nothing was changed.";
  const { kept, says, buttons, click } = await dialog([bakeOff("bake_1")], (time) =>
    time === 1
      ? [409, { error: "changed_since_bakeoff", message, files: ["a.txt"], anyway: "these versions" }]
      : [200, { applied: true, files_applied: 1, files_removed: 0, safety_checkpoint: "cp-1-9", safety_label: "Before keeping variant B" }]);
  await click("Keep B");
  assert.ok(says().includes(message));
  assert.equal(kept.length, 1);
  await click("Replace them");
  assert.deepEqual(kept[1], { winner: "b", anyway: "these versions" });
  assert.match(says(), /^B is in your project now: 1 file written\./);
  assert.equal(buttons("Replace them").length, 0);
});

test("other refusals offer no such button, and files that came are said to be there", async () => {
  const running = await dialog([bakeOff("bake_1")], () => [409, { error: "turn_running", message: "Wait for the agent." }]);
  await running.click("Keep A");
  assert.equal(running.says(), "A was not kept: Wait for the agent.");
  assert.equal(running.buttons("Replace them").length, 0);
  assert.equal(running.buttons("Keep A")[0].disabled, false);

  const noted = { error: "state_file_busy", message: "It is being changed.", applied: true, files_applied: 1, files_removed: 0, safety_checkpoint: "cp-1-9" };
  const written = await dialog([bakeOff("bake_1")], () => [500, noted]);
  await written.click("Keep A");
  assert.match(written.says(), /^A is in your project now: 1 file written\..*checkpoint "cp-1-9".*could not be noted: It is being changed\./);
});

test("a comparison says what is not in the copies", async () => {
  const note = "Not in the copy: 1 file over 8 MB.";
  const { sheet } = await dialog([bakeOff("bake_1", { note })]);
  assert.equal(sheet().querySelectorAll("p").filter((node) => !node.hidden && node.textContent === note).length, 1);
});

test("a result whose changes Git cannot tell says so", async () => {
  const bake = bakeOff("bake_1");
  Object.assign(bake.variant_a, { files_changed: [], changes_unknown: "index file corrupt" });
  const { text } = await dialog([bake]);
  assert.match(text(), /Git cannot tell what changed/);
  assert.match(text(), /index file corrupt/);
});

test("an agent that did not finish is not called done", async () => {
  const bake = bakeOff("bake_1");
  Object.assign(bake.variant_a, { status: "READY", verified: null });
  Object.assign(bake.variant_b, { verified: false });
  const { sheet } = await dialog([bake]);
  assert.deepEqual(sheet().querySelectorAll(".bots-pill").map((pill) => pill.textContent), ["Did not finish", "Its check failed"]);
});

test("a comparison that is at work is looked at again until both are done, and not after the sheet is closed", async () => {
  const bake = bakeOff("bake_1");
  bake.variant_a.status = "RUNNING";
  const shown = await dialog([bake]);
  const looks = () => shown.asked.filter((one) => one.what === "GET /api/bakeoff/bake_1").length;
  assert.equal(looks(), 1);
  await shown.pass(2000);
  assert.equal(looks(), 2);
  assert.match(shown.text(), /At work/);
  bake.variant_a.status = "COMPLETED";
  await shown.pass(2000);
  assert.doesNotMatch(shown.text(), /At work/);
  await shown.pass(6000);
  assert.equal(looks(), 3);
  bake.variant_a.status = "RUNNING";
  shown.page.RecodeBakeoff.openModal();
  await shown.settle();
  shown.page.closeSheet();
  await shown.pass(6000);
  assert.equal(looks(), 4);
});
