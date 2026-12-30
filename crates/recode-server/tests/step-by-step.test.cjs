"use strict";
// Changes, step by step: one file at a time, in the order they build on each other.
const assert = require("node:assert/strict");
const test = require("node:test");
const { dashboard, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

const step = (n, path, more) => ({
  step: n, path, chapter: "The main code", headline: `${path.split("/").pop()}: total`, narrative: "What the change does.",
  symbols: ["total"], risks: ["Access"], anchor_line: 8, added: 3, removed: 1, diff: `diff --git a/${path} b/${path}\n@@ -7,1 +7,2 @@\n-old\n+new`, ...more,
});
const WALK = {
  range: "working", range_label: "Not committed yet, on main", overview: "2 files changed.", synthesized: false,
  steps: [step(1, "src/price.mjs"), step(2, "src/tax.mjs", { risks: [] })],
};
const PRESETS = { presets: [{ id: "working", label: "Not committed yet" }, { id: "main..HEAD", label: "This branch against main" }] };

async function open(answers = {}) {
  const shown = openPage({
    answers: { "GET /api/changes/tour/ranges": () => PRESETS, "POST /api/changes/tour": () => WALK, "GET /api/multiplayer/rooms": () => ({ rooms: [] }), ...answers },
  });
  await shown.settle();
  shown.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  shown.load("multiplayer.js");
  shown.load("file-tour.js");
  await shown.pass(50);
  shown.page.RecodeFileTour.open();
  await shown.settle();
  const panel = shown.$("changes-tour-panel");
  const press = async (name, where = panel) => {
    const button = where.querySelectorAll("button").find((one) => one.textContent === name);
    assert.ok(button, `there is no "${name}" in "${where.textContent}"`);
    button.click();
    await shown.settle();
  };
  const sheet = () => shown.document.querySelector(".sheet");
  return { ...shown, panel, press, sheet, sent: () => shown.asked.filter((one) => one.what === "POST /api/changes/tour").map((one) => one.body) };
}

test("the walk is written like the rest of the page, and its button says what it does", async () => {
  const { $, panel } = await open();
  assert.equal($("changes-tour-btn").textContent.trim(), "Step by step");
  assert.deepEqual(oddWords(panel), []);
  assert.deepEqual(oddWords($("changes-diff-preview")), []);
  assert.match(panel.textContent, /1 of 2/);
});

test("Next and Previous go from file to file, with the changes of that file", async () => {
  const { $, panel, press } = await open();
  await press("Next");
  assert.match(panel.textContent, /2 of 2/);
  assert.match($("changes-diff-preview").textContent, /src\/tax\.mjs/);
  await press("Previous");
  assert.match($("changes-diff-preview").textContent, /src\/price\.mjs/);
});

test("other commits are asked for in a sheet, and a range that Git cannot read is refused there", async () => {
  let refuse = true;
  const { panel, press, sheet, sent, settle } = await open({
    "POST /api/changes/tour": ({ body }) => (refuse && body.range === "HEAD~3..HEAD" ? { code: 400, message: "Git cannot read HEAD~3..HEAD." } : { ...WALK, range: body.range }),
  });
  await press("Other commits");
  const field = sheet().querySelector("input");
  field.value = "HEAD~3..HEAD";
  const send = async () => {
    sheet().querySelector("form").dispatchEvent(new Event("submit", { cancelable: true }));
    await settle();
  };
  await send();
  assert.equal(sheet().querySelector(".sheet-wrong").textContent, "Git cannot read HEAD~3..HEAD.");
  refuse = false;
  await send();
  assert.equal(sheet(), null);
  assert.equal(sent().at(-1).range, "HEAD~3..HEAD");
  assert.equal(panel.querySelector("select").value, "HEAD~3..HEAD");
});

test("a summary that no model wrote says why", async () => {
  const { panel, press } = await open({
    "POST /api/changes/tour": ({ body }) => (body.synthesize ? { ...WALK, summary_error: "No model is connected." } : WALK),
  });
  await press("Summarize");
  assert.match(panel.textContent, /No model is connected\./);
  assert.match(panel.textContent, /2 files changed\./);
});

test("a comment is about the file and the line on the screen", async () => {
  const { $, press, sheet } = await open();
  await press("Next");
  await press("Comment", $("changes-diff-preview"));
  assert.match(sheet().textContent, /src\/tax\.mjs, line 8/);
});

test("an answer about another repository is written like the rest of the page, and so is a failure", async () => {
  const found = { repo: "tokio-rs/axum", commit: "1a2b3c", files_indexed: 40, engine: "llm", summary: "It joins the routes.", matches: [{ path: "src/lib.rs", line: 3, snippet: "fn merge()" }] };
  for (const answer of [() => found, () => ({ code: 502, message: "Git could not get tokio-rs/axum." })]) {
    const shown = await open({ "POST /api/librarian/external": answer });
    shown.type("/librarian tokio-rs/axum how does merge work?");
    shown.$("composer").dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));
    await shown.pass(50);
    const card = shown.$("timeline").querySelector(".ft-lib-entry");
    assert.deepEqual(oddWords(card), []);
    assert.doesNotMatch(card.textContent, /\berror\b|\b0 files/);
    assert.match(card.textContent, /joins the routes|could not get/);
  }
});
