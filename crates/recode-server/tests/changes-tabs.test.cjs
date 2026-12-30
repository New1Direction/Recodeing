"use strict";
// The other pages of the Changes panel: the changes step by step, the check for known problems, and the checkpoints.
const assert = require("node:assert/strict");
const test = require("node:test");
const { choose, isInSight, refused, words } = require("./at_the_page.cjs");
const { IN_GIT, PLAIN, SRC, changedFile, hunk, withChanges } = require("./changes_page.cjs");
const { Event } = require("./small_dom.cjs");
const { messages } = require("./whole_page.cjs");
const { oddWords } = require("./writing.cjs");

const inSight = (scope, what) => scope.querySelectorAll(what).filter(isInSight);

// ---- step by step ----

const step = (n, path, more) => ({
  ...changedFile(path, [hunk("@@ -7,1 +7,2 @@ fn total()", "-old", `+new in ${path}`, "+more")]), step: n, chapter: "The main code",
  headline: `${path.split("/").pop()}: total`, narrative: "What the change does.", symbols: ["total"], risks: ["Access"], anchor_line: 7, ...more,
});
const WALK = {
  range: "working", range_label: "Not committed yet, on main", overview: "2 files changed.", synthesized: false,
  steps: [step(1, "src/price.mjs"), step(2, "src/tax.mjs", { risks: [] })],
};
const PRESETS = { presets: [{ id: "working", label: "Not committed yet" }, { id: "main..HEAD", label: "What fix/limits adds to main" }] };

async function walk(answers = {}, view = IN_GIT, more = {}) {
  const page = await withChanges(view, { "GET /api/changes/tour/ranges": () => PRESETS, "POST /api/changes/tour": () => WALK, ...answers }, more);
  await page.press("Step by step");
  return { ...page, text: () => words(page.main()), asks: () => page.sent("POST /api/changes/tour") };
}

test("the steps stand on the left in the order of reading, and the first one's changes on the right", async () => {
  const { panel, text, rows } = await walk();
  assert.deepEqual(inSight(panel, ".changes-group").map(words), ["The main code"]);
  assert.deepEqual(inSight(panel, ".changes-file").map((row) => row.title), ["src/price.mjs", "src/tax.mjs"]);
  assert.match(text(), /1 of 2.*price\.mjs: total.*What the change does\..*Access.*total/);
  assert.deepEqual(rows().map((row) => row.querySelector(".diff-text").textContent), ["old", "new in src/price.mjs", "more"]);
  assert.deepEqual(oddWords(panel), []);
});

test("Next and Previous go from file to file, and so does a press on a step", async () => {
  const { press, text, named, panel } = await walk();
  assert.equal(named("Previous", panel).disabled, true);
  await press("Next");
  assert.match(text(), /2 of 2.*new in src\/tax\.mjs/);
  assert.equal(named("Next", panel).disabled, true);
  await press("Previous");
  assert.match(text(), /1 of 2.*new in src\/price\.mjs/);
  inSight(panel, ".changes-file")[1].click();
  assert.match(text(), /2 of 2/);
});

test("a step's file opens in the person's own editor, and here where there is none", async () => {
  let launched = true;
  const answers = { "POST /api/editor/open": () => ({ launched }), "POST /api/files/read": () => ({ path: "src/price.mjs", content: "a\nb\n" }) };
  const { press, panel, sent } = await walk(answers, IN_GIT, { files: ["studio-hub.js"] });
  const isRead = () => sent("POST /api/files/read").some((one) => one.path === "src/price.mjs");
  await press("Open in editor");
  assert.deepEqual(sent("POST /api/editor/open"), [{ path: "src/price.mjs", line: 7, column: 1 }], "at the first line that changed");
  assert.deepEqual([panel.hidden, isRead()], [false, false], "the steps are still there afterwards");
  launched = false;
  await press("Open in editor");
  assert.deepEqual([panel.hidden, isRead()], [true, true]);
});

test("a step whose file is gone offers no way to open it", async () => {
  const gone = { ...WALK, steps: [step(1, "src/old.mjs", { status: "D" })] };
  const { main } = await walk({ "POST /api/changes/tour": () => gone }, IN_GIT, { files: ["studio-hub.js"] });
  assert.deepEqual(inSight(main(), "header button").map(words), []);
});

test("other commits are asked for in a sheet, and a range that Git cannot read is refused there", async () => {
  let refuse = true;
  const { panel, press, sheet, asks, field, wrong } = await walk({
    "POST /api/changes/tour": ({ body }) => (refuse && body.range === "HEAD~3..HEAD" ? { code: 400, message: "Git cannot read HEAD~3..HEAD." } : { ...WALK, range: body.range }),
  });
  await press("Other commits");
  field("Commits").value = "HEAD~3..HEAD";
  await press("Show the changes", sheet());
  assert.equal(wrong(sheet()), "Git cannot read HEAD~3..HEAD.");
  refuse = false;
  await press("Show the changes", sheet());
  assert.equal(sheet(), null);
  assert.equal(asks().at(-1).range, "HEAD~3..HEAD");
  const ranges = inSight(panel, "select")[0];
  assert.equal(ranges.value, "HEAD~3..HEAD");
  choose(ranges, "main..HEAD");
  await new Promise((done) => setImmediate(done));
  assert.equal(asks().at(-1).range, "main..HEAD");
});

test("a sheet over the changes leaves them open, and nothing behind it can be reached", async () => {
  const { panel, press, sheet, document, of } = await walk({}, IN_GIT, { files: ["agent-ready.js"] });
  await press("Other commits");
  assert.deepEqual([panel.inert, of("appShell").inert], [true, true]);
  sheet().querySelector("input").click();
  assert.equal(panel.hidden, false, "a press in the sheet is not one beside the changes");
  document.dispatchEvent(new Event("keydown", { key: "Escape", cancelable: true }));
  assert.equal(sheet(), null);
  assert.deepEqual([panel.hidden, panel.inert], [false, false], "Escape closes what is on top");
  document.dispatchEvent(new Event("keydown", { key: "Escape", cancelable: true }));
  assert.equal(panel.hidden, true);
});

test("a summary is asked of the model by a button only, and one that no model wrote says why", async () => {
  const { panel, press, asks } = await walk({
    "POST /api/changes/tour": ({ body }) => (body.synthesize ? { ...WALK, summary_error: "No model is connected." } : WALK),
  });
  assert.deepEqual(asks().map(({ synthesize }) => synthesize), [false]);
  await press("Summarize");
  assert.equal(asks().at(-1).synthesize, true);
  assert.match(words(panel), /There is no summary: No model is connected\./);
  assert.match(words(panel), /2 files changed\./);
});

test("a line can be commented on and taken back there too, and what was committed only commented on", async () => {
  const { panel, point, rows, press, sent, asks } = await walk({
    "POST /api/changes/revert-line": () => ({ ...IN_GIT, files: [SRC], revert: { safety_checkpoint: null, still_staged: null, staged_was_other: false } }),
    "POST /api/changes/tour": ({ body }) => (body.range === "working" ? WALK : { ...WALK, range: body.range, steps: WALK.steps.map((one) => ({ ...one, shown: null })) }),
  });
  rows()[1].querySelector(".diff-number").click();
  panel.querySelector(".diff-write textarea").value = "why this name?";
  await press("Comment", panel.querySelector(".diff-write"));
  assert.match(words(panel), /1 comment for the agent/);
  point(rows()[1]);
  await press("Revert", rows()[1]);
  assert.deepEqual(sent("POST /api/changes/revert-line"), [{ path: "src/price.mjs", shown: WALK.steps[0].shown, hunk_index: 0, line: 1 }]);
  assert.equal(asks().length, 2, "the steps are read again after that");
  choose(inSight(panel, "select")[0], "main..HEAD");
  await new Promise((done) => setImmediate(done));
  point(rows()[1]);
  assert.deepEqual(rows()[1].querySelectorAll(".diff-tools button").map(words), ["Comment", "Quote in chat"]);
  assert.deepEqual(inSight(panel, ".diff-head button").map(words), []);
});

test("the steps follow the files, and stay at the file that is read", async () => {
  let now = WALK;
  const { page, server, press, text, asks, settle } = await walk({ "POST /api/changes/tour": () => now });
  await press("Next");
  await page.loadChanges();
  await settle();
  assert.equal(asks().length, 1, "nothing changed");
  now = { ...WALK, steps: [step(1, "src/new.mjs"), step(2, "src/price.mjs"), step(3, "src/tax.mjs")] };
  server.view = { ...IN_GIT, files: [SRC] };
  await page.loadChanges();
  await settle();
  assert.equal(asks().length, 2);
  assert.match(text(), /3 of 3.*src\/tax\.mjs/);
});

test("a summary that a model wrote is not thrown away when a file changes", async () => {
  const { page, server, press, panel, asks, settle } = await walk({
    "POST /api/changes/tour": ({ body }) => (body.synthesize ? { ...WALK, synthesized: true, overview: "The price now has a tax." } : WALK),
  });
  await press("Summarize");
  server.view = { ...IN_GIT, files: [SRC] };
  await page.loadChanges();
  await settle();
  assert.match(words(panel), /The price now has a tax\./);
  assert.match(words(panel), /The files have changed since\./);
  await press("Read them again");
  assert.equal(asks().at(-1).synthesize, false);
  assert.doesNotMatch(words(panel), /changed since/);
});

test("others can be asked only when chats can be shared, and about the line on the screen", async () => {
  const alone = await walk();
  assert.equal(alone.named("Share", alone.panel), undefined);
  const { press, sheet } = await walk({ "GET /api/multiplayer/rooms": () => ({ rooms: [] }) }, IN_GIT, { files: ["multiplayer.js"] });
  await press("Next");
  await press("Ask others");
  assert.match(words(sheet()), /src\/tax\.mjs, line 7/);
});

test("in a folder without a repository there are no commits to choose from", async () => {
  const { panel, main } = await walk({ "GET /api/changes/tour/ranges": () => ({ presets: [{ id: "working", label: "What agents changed" }] }) }, PLAIN);
  assert.equal(inSight(panel, "select").length, 0);
  assert.doesNotMatch(inSight(panel, "button").map((one) => `${words(one)} ${one.title}`).join(" "), /\bgit\b|commit|repository/i);
  assert.match(words(main()), /1 of 2/);
});

test("without a change there is no step, and what cannot be read says why", async () => {
  const none = await walk({ "POST /api/changes/tour": () => ({ ...WALK, overview: "Nothing has changed.", steps: [] }) });
  assert.match(words(none.main()), /Nothing has changed/);
  assert.equal(none.named("Next", none.panel), undefined);
  let isUp = false;
  const { main, press } = await walk({ "POST /api/changes/tour": () => (isUp ? WALK : { code: 500, message: "Git did not answer." }) });
  assert.match(words(main()), /Git did not answer\./);
  isUp = true;
  await press("Try again");
  assert.match(words(main()), /1 of 2/);
});

test("the steps of a range are opened by who names it", async () => {
  const { page, panel, sent, pass } = await withChanges(IN_GIT, { "GET /api/changes/tour/ranges": () => PRESETS, "POST /api/changes/tour": ({ body }) => ({ ...WALK, range: body.range }) }, { isClosed: true });
  page.openChangesModal("steps", { range: "HEAD..orb/1" });
  await pass(50);
  assert.equal(sent("POST /api/changes/tour").at(-1).range, "HEAD..orb/1");
  assert.equal(inSight(panel, "select")[0].value, "HEAD..orb/1");
});

// ---- problems ----

const FOUND = {
  ok: true, files_reviewed: 3, summary: "Looked at 3 changed files and found 2 possible problems.",
  findings: [
    { id: "rev-1", severity: "bug", path: "src/limit.mjs", line: 21, title: "A call that always fails", detail: "It has no body.", fix_prompt: "Fix @src/limit.mjs:21" },
    { id: "rev-2", severity: "suggestion", path: "docs/limit.md", line: 1, title: "Left from testing", detail: "It prints.", fix_prompt: "Fix @docs/limit.md:1" },
  ],
};

test("the check runs when its page is opened, and names each problem in words", async () => {
  const { press, panel, sent } = await withChanges(IN_GIT, { "POST /api/changes/review": () => FOUND });
  assert.equal(sent("POST /api/changes/review").length, 0);
  await press("Problems");
  assert.equal(sent("POST /api/changes/review").length, 1);
  const cards = inSight(panel, ".changes-problem").map(words);
  assert.match(cards[0], /^Problem.*A call that always fails.*It has no body\./);
  assert.match(cards[1], /^Note.*Left from testing/);
  assert.match(words(panel), /found 2 possible problems\./);
  assert.deepEqual(oddWords(panel), []);
});

test("a problem leads to its line, and to the agent when the person sends it", async () => {
  const { press, panel, picked, $, line, page } = await withChanges(IN_GIT, { "POST /api/changes/review": () => FOUND });
  await press("Problems");
  await press("src/limit.mjs, line 21");
  assert.equal(picked(), "src/limit.mjs");
  assert.equal(isInSight(panel.querySelector(".changes-list")), true);
  await press("Problems");
  await press("Ask the agent to fix it", inSight(panel, ".changes-problem")[1]);
  assert.equal(panel.hidden, true);
  assert.equal($("prompt").value, "Fix @docs/limit.md:1");
  assert.deepEqual(messages(line()), [], "nothing was sent");
});

test("the check is made again after the files changed, and not before", async () => {
  const { page, server, press, sent, settle } = await withChanges(IN_GIT, { "POST /api/changes/review": () => FOUND });
  const checks = () => sent("POST /api/changes/review").length;
  await press("Problems");
  await press("Files");
  await press("Problems");
  assert.equal(checks(), 1);
  server.view = { ...IN_GIT, files: [SRC] };
  await page.loadChanges();
  await settle();
  assert.equal(checks(), 2);
});

test("/review looks at one file when it is named, and a check that failed says why", async () => {
  const { page, $, sent, pass, panel } = await withChanges(IN_GIT, { "POST /api/changes/review": refused("Nothing was reviewed: Git did not answer.", 500) }, { isClosed: true });
  await page.executeSlashCommand({ name: "review", args: "src/limit.mjs" });
  await pass(50);
  assert.deepEqual(sent("POST /api/changes/review"), [{ path: "src/limit.mjs" }]);
  assert.match(words(panel), /Nothing was reviewed: Git did not answer\./);
});

// ---- checkpoints ----

const NOW = Date.now() / 1000;
const SAVED = [
  { id: "cp-3", label: "Before reverting src/limit.mjs", created_unix: NOW - 60, changed_count: 1, part: true, safety: true },
  { id: "cp-2", label: "before the refactor", created_unix: NOW - 7200, changed_count: 3, left_out: 2, unreadable: { count: 1, names: ["db.lock"] } },
  { id: "cp-1", label: "Checkpoint 1", created_unix: NOW - 90000, changed_count: null, unfinished: true },
];

test("each checkpoint says what it is, when it was saved and what it does not have", async () => {
  const { press, panel } = await withChanges({ ...IN_GIT, checkpoints: SAVED });
  await press("Checkpoints");
  const cards = inSight(panel, ".changes-checkpoint").map(words);
  assert.match(cards[0], /^Before reverting src\/limit\.mjs.*1m ago.*Only what that change touched/);
  assert.match(cards[1], /^before the refactor.*2h ago, 3 files.*Not in it: 2 files.*cannot be read: db\.lock\./);
  assert.match(cards[2], /^Checkpoint 1.*Going back stopped half way/);
  assert.doesNotMatch(cards[2], /0 files|null/, "a number that is not known is not said");
  assert.deepEqual(oddWords(panel), []);
});

test("going back to one says what was done, and Undo takes that back", async () => {
  const back = (data) => () => ({ ...IN_GIT, checkpoints: SAVED, rewind: { restored: 2, removed: 0, not_in_checkpoint: 0, ...data } });
  const answers = [back({ safety_checkpoint: "cp-4" }), back({ safety_checkpoint: "cp-5" })];
  const { press, panel, said, sent, named } = await withChanges({ ...IN_GIT, checkpoints: SAVED }, { "POST /api/changes/rewind": () => answers.shift()() });
  await press("Checkpoints");
  await press("Go back to it", inSight(panel, ".changes-checkpoint")[1]);
  assert.match(said(), /^2 files put back as at the checkpoint\./);
  await press("Undo");
  assert.deepEqual(sent("POST /api/changes/rewind"), [{ checkpoint_id: "cp-2" }, { checkpoint_id: "cp-4" }]);
  assert.match(said(), /^Undone\. The files are as they were before\./);
  assert.equal(named("Undo", panel), undefined);
});

test("a checkpoint is saved under the name that is written, and is the first in the list then", async () => {
  const { press, panel, said, sent, field } = await withChanges(IN_GIT, {
    "POST /api/changes/checkpoint": () => ({ ...IN_GIT, checkpoints: [{ id: "cp-9", label: "it works", created_unix: NOW, changed_count: 3, left_out: 0 }] }),
  });
  await press("Checkpoints");
  assert.match(words(panel), /No checkpoint was saved yet/);
  field("Name", panel).value = "it works";
  await press("Save a checkpoint");
  assert.deepEqual(sent("POST /api/changes/checkpoint"), [{ label: "it works" }]);
  assert.equal(said(), "Checkpoint saved.");
  assert.match(words(inSight(panel, ".changes-checkpoint")[0]), /^it works/);
  assert.equal(field("Name", panel).value, "");
});

test("a name that is being written stays while the agent changes files", async () => {
  const { page, server, press, panel, settle, field } = await withChanges({ ...IN_GIT, checkpoints: SAVED });
  await press("Checkpoints");
  const name = field("Name", panel);
  name.value = "before the";
  server.view = { ...IN_GIT, files: [SRC], checkpoints: SAVED.slice(1) };
  await page.loadChanges();
  await settle();
  assert.equal(field("Name", panel), name);
  assert.equal(name.value, "before the");
  assert.equal(inSight(panel, ".changes-checkpoint").length, 2);
});

test("a list of checkpoints that cannot be read is not an empty one", async () => {
  const { press, panel } = await withChanges({ ...IN_GIT, checkpoints: null });
  await press("Checkpoints");
  assert.match(words(panel), /The checkpoints could not be read/);
  assert.doesNotMatch(words(panel), /No checkpoint was saved/);
});

test("/checkpoint and /rewind answer in the chat when the panel is closed", async () => {
  let checkpoints = [];
  const { page, thread, settle, sent } = await withChanges(IN_GIT, {
    "GET /api/changes": () => ({ ...IN_GIT, checkpoints }),
    "POST /api/changes/checkpoint": () => ({ ...IN_GIT, checkpoints: [{ id: "cp-9", label: "it works", left_out: 0 }] }),
    "POST /api/changes/rewind": () => ({ ...IN_GIT, checkpoints, rewind: { restored: 2, removed: 0, not_in_checkpoint: 0, safety_checkpoint: "cp-10" } }),
  }, { isClosed: true });
  const type = async (name, args = "") => {
    await page.executeSlashCommand({ name, args });
    await settle();
  };
  await type("rewind");
  assert.match(thread(), /No checkpoint was saved yet, so there is nothing to go back to\./);
  assert.equal(sent("POST /api/changes/rewind").length, 0);
  await type("checkpoint", "it works");
  assert.match(thread(), /Checkpoint saved\./);
  checkpoints = [{ id: "cp-9", label: "it works" }, { id: "cp-8", label: "older" }];
  await type("rewind");
  assert.deepEqual(sent("POST /api/changes/rewind"), [{ checkpoint_id: "cp-9" }]);
  assert.match(thread(), /2 files put back as at the checkpoint\. `?\/rewind`? again undoes this\./);
});
