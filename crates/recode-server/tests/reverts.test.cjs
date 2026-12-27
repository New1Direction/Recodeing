"use strict";

// What the Changes panel sends when a file, hunk or line is reverted or staged, and what it says then.
// The server's side is tested in crates/recode-server/src/changes_api/checkpoint_tests/reverts.rs.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const source = fs.readFileSync(path.join(__dirname, "../ui/changes-panel.js"), "utf8");
const file = { path: "src/a.txt", shown: "the state on the page", untracked: false };
const copy = { id: "cp-3-9", label: "Before reverting src/a.txt" };
const reverted = { checkpoints: [copy], revert: { safety_checkpoint: copy.id, still_staged: null, staged_was_other: false } };

/** The panel's own functions against a fake server, with what they did. */
function panel(answer) {
  const did = { sent: [], said: [], drawn: [], loaded: 0, opened: [] };
  const page = vm.createContext({
    ui: {},
    pendingAction: "busy",
    currentEditorPath: file.path,
    apiHeaders: () => ({}),
    setBanner: (_, text, kind) => did.said.push([kind, text]),
    loadChanges: async () => (did.loaded += 1),
    openEditorFile: (name) => did.opened.push(name),
    fetch: async (url, request) => {
      did.sent.push([url, JSON.parse(request.body)]);
      return answer();
    },
  });
  vm.runInContext(source, page, { filename: "changes-panel.js" });
  page.renderChangesUi = (data) => did.drawn.push(data);
  return { page, did };
}

const ok = (data) => () => ({ ok: true, json: async () => data });

test("each request says which state of the file the page shows", async () => {
  const shown = { path: file.path, shown: file.shown };
  const calls = [
    ["revertChangedFile", [file], "/api/changes/revert-file", shown],
    ["revertChangedHunk", [file, 1], "/api/changes/revert-hunk", { ...shown, hunk_index: 1 }],
    ["revertSingleDiffLine", [file, 1, 4, 27], "/api/changes/revert-line", { ...shown, hunk_index: 1, line: 4 }],
    ["stageChangedHunk", [file, 1], "/api/changes/stage-hunk", { ...shown, hunk_index: 1 }],
  ];
  for (const [name, args, url, body] of calls) {
    const { page, did } = panel(ok(reverted));
    await page[name](...args);
    assert.deepEqual(did.sent, [[url, body]], name);
    assert.deepEqual(did.drawn, [reverted], name);
    assert.equal(page.pendingAction, null, name);
    // The editor has the file open.
    assert.deepEqual(did.opened, name === "stageChangedHunk" ? [] : [file.path], name);
  }
});

test("a project that is a folder of a repository says what else a commit takes along", () => {
  const { page } = panel(ok({}));
  assert.equal(page.outsideSummary({ count: 0, names: [] }), "");
  assert.equal(page.outsideSummary(undefined), "");
  assert.equal(
    page.outsideSummary({ count: 1, names: ["api/a.txt"] }),
    "1 file changed outside this folder, in the same repository: `api/a.txt`. A commit takes it along.",
  );
  const many = page.outsideSummary({ count: 5, names: ["a", "b", "c"] });
  assert.match(many, /: `a`, `b`, `c` and 2 more\. A commit takes them along\.$/);
});

test("a revert says how to undo it, and what no copy has", async () => {
  const said = async (data, of = file) => {
    const { page, did } = panel(ok(data));
    await page.revertChangedFile(of);
    return did.said.at(-1);
  };
  assert.deepEqual(await said(reverted), ["ok", "Reverted src/a.txt. To undo this, rewind to: Before reverting src/a.txt"]);
  const deleted = await said(reverted, { ...file, untracked: true });
  assert.match(deleted[1], /^Deleted src\/a\.txt\. To undo this/);
  const other = { ...reverted, revert: { ...reverted.revert, staged_was_other: true } };
  assert.match((await said(other))[1], /something else was staged of it, and that is not in the copy/i);
  const locked = { ...reverted, revert: { ...reverted.revert, still_staged: "index.lock exists" } };
  assert.match((await said(locked))[1], /still staged.*index\.lock exists/);
  const onlyStaged = { checkpoints: [], revert: { safety_checkpoint: null, still_staged: null, staged_was_other: true } };
  assert.match((await said(onlyStaged))[1], /The file itself was as in the last commit\./);
  assert.match((await said({ checkpoints: [] }))[1], /cannot be undone/, "a build that keeps no copy");
});

test("a revert that was refused shows the file as it is now, then why", async () => {
  const message = "`src/a.txt` has changed since the page showed it. Nothing was done.";
  const refused = () => ({ ok: false, json: async () => ({ error: "changed_since_shown", message }) });
  for (const name of ["revertChangedFile", "revertChangedHunk", "revertSingleDiffLine", "stageChangedHunk"]) {
    const { page, did } = panel(refused);
    await page[name](file, 0, 0, 1);
    assert.equal(did.loaded, 1, name);
    assert.deepEqual(did.said.at(-1), ["error", message], name);
    assert.deepEqual(did.opened, [], name);
  }
  const lost = panel(() => {
    throw new TypeError("Failed to fetch");
  });
  await lost.page.revertChangedFile(file);
  assert.match(lost.did.said.at(-1)[1], /may still have been done/);
});

test("going back to the copy of a revert says that only its file changed", () => {
  const { page } = panel(ok({}));
  const rewind = { restored: 1, removed: 0, not_in_checkpoint: 41, only_these: true, safety_checkpoint: null };
  assert.equal(
    page.rewindSummary({ checkpoints: [], rewind }),
    "1 file put back as at the checkpoint. It has only what that revert changed: every other file was left as it is.",
  );
});
