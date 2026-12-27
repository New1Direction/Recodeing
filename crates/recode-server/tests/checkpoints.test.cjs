"use strict";

// What the page says after a checkpoint and after a rewind. The server's side is tested in
// crates/recode-server/src/changes_api/checkpoint_tests.rs.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { browserBuild } = require("./browser_build.cjs");
const { dashboardScript } = require("./page_script.cjs");

const ui = (name) => fs.readFileSync(path.join(__dirname, "../ui", name), "utf8");
const page = vm.createContext({});
vm.runInContext(ui("changes-panel.js"), page, { filename: "changes-panel.js" });

const safety = { id: "cp-2-9", label: 'Before going back to "good"' };

test("a rewind names the checkpoint that undoes it and what it left alone", () => {
  const data = {
    checkpoints: [safety, { id: "cp-1-9", label: "good" }],
    rewind: { restored: 2, not_in_checkpoint: 1, safety_checkpoint: "cp-2-9" },
  };
  assert.equal(
    page.rewindSummary(data),
    '2 files put back as at the checkpoint. Left alone, because the checkpoint does not have them: 1 file. To undo this, rewind to: Before going back to "good"',
  );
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
    '0 files put back as at the checkpoint. Removed, because the change right after it had brought them: 1 file. To undo this, rewind to: Before going back to "good"',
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

/** The source of one of the page's functions, whichever file has it. */
function sourceOf(name) {
  const source = [dashboardScript(), ui("changes-panel.js")].find((text) => text.includes(`\nasync function ${name}(`));
  const start = source.indexOf(`\nasync function ${name}(`);
  return source.slice(start, source.indexOf("\n}\n", start) + 2);
}

/** Run the page's own rewindToCheckpoint against a fake server and return what it did. */
async function rewound(fetch) {
  const did = [];
  const make = new Function(
    "fetch", "ui", "setBanner", "apiHeaders", "renderChangesUi", "rewindSummary", "loadChanges",
    `let pendingAction; ${sourceOf("rewindToCheckpoint")}; return rewindToCheckpoint;`,
  );
  await make(
    fetch, { "checkpoint-select": { value: "cp-1-9" } }, (_, text, kind) => did.push([kind, text]), () => ({}),
    () => did.push(["drawn"]), page.rewindSummary, async () => did.push(["loaded"]),
  )();
  return did.slice(1);
}

test("a rewind that stopped shows what it left on the list and says what happened", async () => {
  const message = "Going back stopped half way.";
  const refused = async () => ({ ok: false, json: async () => ({ error: "rewind_half_way", message }) });
  assert.deepEqual(await rewound(refused), [["loaded"], ["error", message]]);
  const lost = async () => {
    throw new TypeError("Failed to fetch");
  };
  const [loaded, [kind, said]] = await rewound(lost);
  assert.deepEqual([loaded, kind], [["loaded"], "error"]);
  assert.match(said, /may still have been done/);
});

test("the list says what is not known and which rewind never ended", () => {
  assert.equal(page.checkpointName({ label: "good", changed_count: 1 }), "good (1 file)");
  assert.equal(page.checkpointName({ label: "good", changed_count: null }), "good");
  assert.match(page.checkpointName({ ...safety, unfinished: true }), /^Going back stopped half way\./);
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
  assert.match(page.rewindSummary(done), /2 files put back .* To undo this, rewind to: Before going back to "first"$/);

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

/** Run the page's own createCheckpoint against a fake server and return what it was sent. */
async function sentBy(note) {
  const code = sourceOf("createCheckpoint");
  const sent = [];
  const fetch = async (url, request) => {
    sent.push({ url, body: JSON.parse(request.body) });
    return { ok: true, json: async () => ({ checkpoints: [{ left_out: 0 }] }) };
  };
  const make = new Function(
    "fetch", "ui", "setBanner", "apiHeaders", "renderChangesUi", "checkpointSummary",
    `let pendingAction; ${code}; return createCheckpoint;`,
  );
  await make(fetch, {}, () => {}, () => ({}), () => {}, page.checkpointSummary)(note);
  return sent;
}

test("the note after /checkpoint becomes its name", async () => {
  assert.deepEqual(await sentBy("before the refactor"), [
    { url: "/api/changes/checkpoint", body: { label: "before the refactor" } },
  ]);
  assert.deepEqual((await sentBy(undefined))[0].body, { label: null });
  assert.match(dashboardScript(), /case "checkpoint": \{\s*await createCheckpoint\(args\);/);
});
