"use strict";

// The Changes panel in a folder without a repository: the files that agents changed are listed and can be taken back,
// nothing on the page asks for git, and what belongs to commits is not there.
// The server's side is tested in crates/recode-server/tests/any_folder/changes.rs.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ui = path.join(__dirname, "../ui");
const source = fs.readFileSync(path.join(ui, "changes-panel.js"), "utf8");
/** The elements that the page looks up when it starts. `ui` has no other. */
const start = fs.readFileSync(path.join(ui, "dashboard/01-start.js"), "utf8");
const KNOWN = new Set([...start.matchAll(/^\s+"([\w-]+)",$/gm)].map(([, id]) => id));

/** An element that remembers what was put into it. */
function element() {
  const own = { hidden: false, disabled: false, textContent: "", className: "", children: [], listeners: {} };
  return Object.assign(own, {
    classList: { add() {}, remove() {} },
    append: (...more) => own.children.push(...more),
    replaceChildren: (...now) => (own.children = now),
    addEventListener: (kind, listener) => (own.listeners[kind] = listener),
  });
}

/** All the text in an element. */
const textOf = (at) => [at.textContent, at.title, ...at.children.map(textOf)].filter(Boolean).join(" ");

const IDS = [
  "changes-count-badge", "changes-commit-bar", "changes-commit-btn", "changes-push-btn", "changes-tidy-btn",
  "changes-pr-bar", "changes-branch-pill", "changes-file-list", "changes-diff-preview", "changes-feedback",
  "checkpoint-select", "checkpoint-rewind-btn",
];

function panel(answer = {}) {
  const elements = Object.fromEntries([...IDS, "changes-keep-bar", "changes-keep-btn"].map((id) => [id, element()]));
  elements["changes-keep-bar"].hidden = true;
  const did = { sent: [], said: [] };
  const page = vm.createContext({
    ui: Object.fromEntries(IDS.filter((id) => KNOWN.has(id)).map((id) => [id, elements[id]])),
    document: { createElement: element, getElementById: (id) => elements[id] ?? null },
    safe: String,
    standaloneBrowserOs: null,
    changesState: null,
    selectedDiffPath: null,
    diffPathPicked: false,
    pendingAction: null,
    workspaceFilesList: [],
    apiHeaders: () => ({}),
    getDiffCommentsForLine: () => [],
    setBanner: (_, text, kind) => did.said.push([kind, text]),
    loadChanges: async () => {},
    fetch: async (url) => {
      did.sent.push(url);
      return { ok: true, json: async () => answer };
    },
  });
  vm.runInContext(source, page, { filename: "changes-panel.js" });
  return { page, elements, did };
}

const hunk = { index: 0, header: "@@ -1 +1 @@", added: 1, removed: 1, lines: ["-old", "+new"] };
const file = { path: "list.txt", status: "M", untracked: false, added: 1, removed: 1, diff: "", shown: "s", hunks: [hunk] };
const plain = { is_git_repo: false, branch: null, files: [file], checkpoints: [], notes: [] };

test("what agents changed in a folder without a repository is listed", () => {
  const { page, elements } = panel();
  page.renderChangesUi({ ...plain, notes: ["Also changed: `large.bin`."] });
  const list = textOf(elements["changes-file-list"]);
  assert.match(list, /M list\.txt \(\+1\/-1\)/);
  assert.match(list, /Also changed: `large\.bin`\./);
  assert.match(textOf(elements["changes-diff-preview"]), /\+new/);
  assert.match(textOf(elements["changes-diff-preview"]), /Revert hunk/);
});

test("nothing there belongs to commits, and a repository has all of it", () => {
  const shown = (data) => {
    const { page, elements } = panel();
    page.renderChangesUi(data);
    return {
      commit: !elements["changes-commit-bar"].hidden,
      keep: !elements["changes-keep-bar"].hidden,
      stage: /Stage/.test(textOf(elements["changes-diff-preview"])),
    };
  };
  assert.deepEqual(shown(plain), { commit: false, keep: true, stage: false });
  assert.deepEqual(shown({ ...plain, is_git_repo: true, branch: "main" }), { commit: true, keep: false, stage: true });
});

test("the panel takes from `ui` only what the page looks up", () => {
  for (const part of ["changes-panel.js", "change-review.js"]) {
    const code = fs.readFileSync(path.join(ui, part), "utf8");
    const taken = [...code.matchAll(/\bui\["([\w-]+)"\]/g)].map(([, id]) => id);
    assert.deepEqual(taken.filter((id) => !KNOWN.has(id)), [], part);
  }
});

test("no text of the panel asks for git in a folder without a repository", () => {
  for (const files of [[], [file]]) {
    const { page, elements } = panel();
    page.renderChangesUi({ ...plain, files });
    const all = Object.values(elements).filter((element) => !element.hidden).map(textOf).join(" ");
    assert.doesNotMatch(all, /\bgit\b|repository|working tree|uncommitted/i);
  }
  const html = fs.readFileSync(path.join(ui, "index.html"), "utf8");
  const everything = [source, html, fs.readFileSync(path.join(ui, "work-receipt.js"), "utf8")].join("\n");
  assert.doesNotMatch(everything, /not a git repo|git init|requires? a (`?\.?git`?|git) /i);
});

test("one button makes the present state the new start", async () => {
  const { page, elements, did } = panel({ ...plain, files: [] });
  page.renderChangesUi(plain);
  assert.equal(elements["changes-keep-btn"].disabled, false);
  elements["changes-keep-btn"].onclick();
  await page.pendingAction;
  assert.deepEqual(did.sent, ["/api/changes/keep"]);
  assert.match(did.said.at(-1)[1], /^Kept\./);
  assert.equal(elements["changes-keep-btn"].disabled, true, "nothing is left to keep");
  assert.match(textOf(elements["changes-file-list"]), /No agent has changed anything here/);
});

test("a file that was taken back can be brought back with undo", () => {
  const { page } = panel();
  const said = page.revertSummary({ revert: { safety_checkpoint: null, undo: true } }, "Reverted list.txt.");
  assert.equal(said, "Reverted list.txt. Undo brings it back.");
});

test("a checkpoint says what it does not have", () => {
  const { page } = panel();
  const checkpoints = [{ id: "cp-1", label: "one", left_out: 2, unreadable: { count: 0, names: [] } }];
  const said = page.checkpointSummary({ is_git_repo: false, checkpoints });
  assert.match(said, /Not in it: 2 files that look private/);
  assert.match(said, /node_modules/);
  assert.doesNotMatch(said, /git/i);
});
