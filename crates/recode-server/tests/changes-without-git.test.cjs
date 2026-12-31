"use strict";

// The Changes panel in a folder without a repository: the files that agents changed are listed and can be taken back,
// nothing on the page asks for git, and what belongs to commits is not there.
// The server's side is tested in crates/recode-server/tests/any_folder/changes.rs.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { allInSight, isInSight, words } = require("./at_the_page.cjs");
const { PLAIN, changedFile, hunk, withChanges } = require("./changes_page.cjs");

const ui = path.join(__dirname, "../ui");
const read = (name) => fs.readFileSync(path.join(ui, name), "utf8");

const FILE = changedFile("list.txt", [hunk("@@ -1 +1 @@", "-old", "+new")]);
const plain = { ...PLAIN, files: [FILE] };
const inSight = (scope, what) => scope.querySelectorAll(what).filter(isInSight);

test("what agents changed in a folder without a repository is listed", async () => {
  const { files, main, panel } = await withChanges({ ...plain, notes: ["Also changed: `large.bin`."] });
  const [row] = files();
  assert.equal(row.title, "list.txt");
  assert.match(words(row), /list\.txt.*\+1.*−1/);
  assert.match(words(panel), /Also changed: large\.bin\./);
  assert.deepEqual(inSight(main(), ".diff-text").map((one) => one.textContent), ["old", "new"]);
  assert.equal(inSight(main(), ".diff-head button").some((one) => words(one) === "Revert"), true);
});

test("nothing there belongs to commits, and a repository has all of it", async () => {
  const shown = async (view) => {
    const { named, panel } = await withChanges(view);
    return { commit: Boolean(named("Commit", panel)), keep: Boolean(named("Keep changes", panel)), stage: Boolean(named("Stage", panel)) };
  };
  assert.deepEqual(await shown(plain), { commit: false, keep: true, stage: false });
  assert.deepEqual(await shown({ ...plain, is_git_repo: true, branch: "main" }), { commit: true, keep: false, stage: true });
});

test("the panel takes from `ui` only what the page looks up", () => {
  /** The elements that the page looks up when it starts. `ui` has no other. */
  const known = new Set([...read("dashboard/01-start.js").matchAll(/^\s+"([\w-]+)",$/gm)].map(([, id]) => id));
  for (const part of ["changes-panel.js", "changes-view.js", "changes-tabs.js", "diff-view.js", "librarian.js", "change-review.js"]) {
    const taken = [...read(part).matchAll(/\bui\["([\w-]+)"\]/g)].map(([, id]) => id);
    assert.deepEqual(taken.filter((id) => !known.has(id)), [], part);
  }
});

test("no text of the panel asks for git in a folder without a repository", async () => {
  const answers = {
    "POST /api/changes/tour": () => ({ range: "working", range_label: "Changed by agents", overview: "1 file changed.", synthesized: false, steps: [{ ...FILE, step: 1, chapter: "Files", headline: "list.txt", narrative: "", symbols: [], risks: [], anchor_line: 1 }] }),
    "POST /api/changes/review": () => ({ summary: "Looked at 1 changed file.", findings: [] }),
  };
  for (const files of [[], [FILE]]) {
    const { panel, press } = await withChanges({ ...plain, files }, answers);
    for (const page of ["Files", "Step by step", "Problems", "Checkpoints"]) {
      await press(page);
      assert.doesNotMatch(allInSight(panel), /\bgit\b|repository|working tree|uncommitted|commit/i, page);
    }
  }
  const everything = ["changes-panel.js", "changes-view.js", "changes-tabs.js", "diff-view.js", "index.html", "work-receipt.js"].map(read).join("\n");
  assert.doesNotMatch(everything, /not a git repo|git init|requires? a (`?\.?git`?|git) /i);
});

test("one button makes the present state the new start", async () => {
  const { press, said, sent, panel, named } = await withChanges(plain, { "POST /api/changes/keep": () => ({ ...plain, files: [] }) });
  assert.ok(!named("Keep changes", panel).disabled);
  await press("Keep changes");
  assert.equal(sent("POST /api/changes/keep").length, 1);
  assert.match(said(), /^Kept\./);
  assert.equal(named("Keep changes", panel), undefined, "nothing is left to keep");
  assert.match(words(panel), /Nothing has changed/);
});

test("a file that was taken back can be brought back with undo", async () => {
  // The revert is a turn of its own there. Its id is what Undo sends.
  const { press, said, sent, server, names } = await withChanges(plain, {
    "POST /api/changes/revert-file": () => ({ ...plain, files: [], revert: { safety_checkpoint: null, undo: "20261230-4" } }),
    "POST /api/undo/apply": () => ({ ok: true }),
  });
  server.view = { ...plain, files: [] };
  await press("Revert");
  assert.match(said(), /^Reverted list\.txt\. ?Undo$/);
  assert.deepEqual(names(), []);
  server.view = plain;
  await press("Undo");
  assert.deepEqual(sent("POST /api/undo/apply"), [{ id: "20261230-4" }]);
  assert.match(said(), /^Undone\. The files are as they were before\./);
  assert.deepEqual(names(), ["list.txt"]);
});

test("a checkpoint says what it does not have", async () => {
  const checkpoints = [{ id: "cp-1", label: "one", left_out: 2, unreadable: { count: 0, names: [] } }];
  const { press, said } = await withChanges(plain, { "POST /api/changes/checkpoint": () => ({ ...plain, checkpoints }) });
  await press("Checkpoints");
  await press("Save a checkpoint");
  assert.match(said(), /Not in it: 2 files that look private/);
  assert.match(said(), /node_modules/);
  assert.doesNotMatch(said(), /git/i);
});
