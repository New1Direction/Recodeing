"use strict";

// What the page says after a checkpoint and after a rewind. The server's side is tested in
// crates/recode-server/src/changes_api/checkpoint_tests.rs.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { isInSight, refused, words } = require("./at_the_page.cjs");
const { browserBuild } = require("./browser_build.cjs");
const { IN_GIT, withChanges } = require("./changes_page.cjs");

const ui = (name) => fs.readFileSync(path.join(__dirname, "../ui", name), "utf8");
const page = vm.createContext({});
vm.runInContext(ui("changes-panel.js"), page, { filename: "changes-panel.js" });

const safety = { id: "cp-2-9", label: 'Before going back to "good"' };

test("a rewind says what it left alone, and Undo beside it goes to the copy that it made", async () => {
  const data = {
    checkpoints: [safety, { id: "cp-1-9", label: "good" }],
    rewind: { restored: 2, not_in_checkpoint: 1, safety_checkpoint: "cp-2-9" },
  };
  assert.equal(
    page.rewindSummary(data),
    "2 files put back as at the checkpoint. Left alone, because the checkpoint does not have them: 1 file.",
  );
  const { press, said, sent } = await withChanges({ ...IN_GIT, checkpoints: data.checkpoints.slice(1) }, { "POST /api/changes/rewind": () => ({ ...IN_GIT, ...data }) });
  await press("Checkpoints");
  await press("Go back to it");
  assert.match(said(), /^2 files put back .*: 1 file\. ?Undo$/);
  await press("Undo");
  assert.deepEqual(sent("POST /api/changes/rewind"), [{ checkpoint_id: "cp-1-9" }, { checkpoint_id: "cp-2-9" }]);
});

test("a rewind that had nothing to do speaks only of the files the checkpoint has", () => {
  // A file Git ignores can differ: it is not in the checkpoint, and nobody looked at it.
  const data = { checkpoints: [], rewind: { restored: 0, not_in_checkpoint: 0, safety_checkpoint: null } };
  assert.equal(
    page.rewindSummary(data),
    "Nothing to change: the files the checkpoint has are as they were then.",
  );
});

test("a number of files that is not known is said to be unknown", () => {
  for (const restored of [0, 2]) {
    const data = { checkpoints: [safety], rewind: { restored, not_in_checkpoint: null, safety_checkpoint: "cp-2-9" } };
    assert.match(page.rewindSummary(data), /How many there are is not known\./);
  }
});

test("going back to the copy a rewind made says which files were removed again", () => {
  const data = {
    checkpoints: [safety],
    rewind: { restored: 0, removed: 1, not_in_checkpoint: 0, safety_checkpoint: "cp-2-9" },
  };
  assert.equal(
    page.rewindSummary(data),
    "0 files put back as at the checkpoint. Removed, because the change right after it had brought them: 1 file.",
  );
});

test("a checkpoint says how many new files are not in it", () => {
  assert.equal(page.checkpointSummary({ checkpoints: [{ left_out: 0 }] }), "Checkpoint saved.");
  assert.match(page.checkpointSummary({ checkpoints: [{ left_out: 3 }] }), /Not in it: 3 files/);
  assert.match(page.checkpointSummary({ checkpoints: null }), /it is not known whether files are missing/);
});

test("what cannot be read is named after a checkpoint and after a rewind", () => {
  const unreadable = { count: 1, names: ["db.lock"] };
  assert.equal(
    page.checkpointSummary({ checkpoints: [{ left_out: 0, unreadable }] }),
    "Checkpoint saved. Not in it, because it cannot be read: `db.lock`.",
  );
  const rewind = { restored: 1, not_in_checkpoint: 0, safety_checkpoint: null, unreadable };
  assert.equal(
    page.rewindSummary({ checkpoints: [], rewind }),
    "1 file put back as at the checkpoint. Left as it is, because it cannot be read: `db.lock`.",
  );
  // Whether that file is as it was then is not known.
  assert.equal(
    page.rewindSummary({ checkpoints: [], rewind: { ...rewind, restored: 0 } }),
    "Nothing to change: the files the checkpoint has and that can be read are as they were then. Left as it is, because it cannot be read: `db.lock`.",
  );
  const many = { count: 12, names: ["a", "b"] };
  assert.match(page.checkpointSummary({ checkpoints: [{ unreadable: many }] }), /: `a`, `b` and 10 more\.$/);
});

test("a rewind that stopped shows what it left on the list and says what happened", async () => {
  const lost = () => {
    throw new TypeError("Failed to fetch");
  };
  const good = { id: "cp-1-9", label: "good", changed_count: 1 };
  for (const [answer, why] of [
    [refused("Going back stopped half way.", 500), /^Going back stopped half way\.$/],
    [lost, /may still have been done/],
  ]) {
    const { server, press, said, panel } = await withChanges({ ...IN_GIT, checkpoints: [good] }, { "POST /api/changes/rewind": answer });
    await press("Checkpoints");
    // The copy is made before anything is put back, so it is there also when that stopped.
    server.view = { ...IN_GIT, checkpoints: [{ ...safety, unfinished: true }, good] };
    await press("Go back to it");
    assert.match(said(), why);
    const cards = panel.querySelectorAll(".changes-checkpoint").filter(isInSight).map(words);
    assert.equal(cards.length, 2);
    assert.match(cards[0], /Going back stopped half way/);
    assert.match(cards[1], /^good.*1 file(?!s)/);
  }
});

test("in the browser build a rewind goes to the checkpoint that was chosen, and can be undone", async (t) => {
  const call = await browserBuild(t);
  const write = (path, content) => call("/api/files/write", { path, content });
  const read = async (path) => (await call("/api/files/read", { path })).content;
  await write("a.txt", "one");
  const first = (await call("/api/changes/checkpoint", { label: "first" })).checkpoints[0];
  assert.equal(first.label, "first");
  await write("a.txt", "two");
  await write("later.txt", "keep me");
  await call("/api/files/delete", { path: "main.py" });
  const second = (await call("/api/changes/checkpoint", { label: "second" })).checkpoints[0];
  assert.equal(second.label, "second", "the newest is the first in the list");

  const done = await call("/api/changes/rewind", { checkpoint_id: first.id });
  assert.equal(await read("a.txt"), "one");
  assert.equal(await read("later.txt"), "keep me", "a file made later is left alone");
  const { safety_checkpoint: copy, ...counts } = done.rewind;
  assert.deepEqual(counts, { restored: 2, removed: 0, not_in_checkpoint: 1 });
  assert.match(page.rewindSummary(done), /^2 files put back /);
  assert.equal(done.checkpoints.find((one) => one.id === copy).label, 'Before going back to "first"');

  const undone = await call("/api/changes/rewind", { checkpoint_id: copy });
  assert.equal(await read("a.txt"), "two");
  assert.equal(await read("main.py"), undefined, "a file that rewind had brought");
  assert.equal(undone.rewind.removed, 1);

  const again = await call("/api/changes/rewind", { checkpoint_id: second.id });
  assert.deepEqual(again.rewind, { restored: 0, removed: 0, not_in_checkpoint: 0, safety_checkpoint: null });
  const unknown = await call("/api/changes/rewind", { checkpoint_id: "wasm-cp-99" });
  assert.deepEqual([unknown.status, unknown.error], [404, "checkpoint_not_found"]);
  assert.equal(await read("a.txt"), "two");
});

test("the note after /checkpoint becomes its name", async () => {
  const { page, settle, sent } = await withChanges(IN_GIT, { "POST /api/changes/checkpoint": () => ({ ...IN_GIT, checkpoints: [{ left_out: 0 }] }) }, { isClosed: true });
  for (const args of ["before the refactor", ""]) {
    await page.executeSlashCommand({ name: "checkpoint", args });
    await settle();
  }
  assert.deepEqual(sent("POST /api/changes/checkpoint"), [{ label: "before the refactor" }, { label: null }]);
});
