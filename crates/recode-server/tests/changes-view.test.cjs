"use strict";
// The Changes panel: the files that are different, their lines, and what can be done with them. What the server does with
// each request is tested in src/changes_api/checkpoint_tests and tests/any_folder.
const assert = require("node:assert/strict");
const test = require("node:test");
const { allInSight, isInSight, refused, words, held } = require("./at_the_page.cjs");
const { DOC, IN_GIT, PLAIN, SRC, TEST, changedFile, hunk, newFile, withChanges } = require("./changes_page.cjs");
const { messages } = require("./whole_page.cjs");
const { oddWords } = require("./writing.cjs");

const inSight = (scope, what) => scope.querySelectorAll(what).filter(isInSight);
const linesOf = (rows) => rows.map((row) => row.querySelector(".diff-text").textContent);

test("the panel names the files by group and shows the first one's lines", async () => {
  const { panel, names, picked, rows } = await withChanges();
  assert.equal(panel.hidden, false);
  assert.equal(words(panel.querySelector(".changes-sum")), "3 files, +6 −2 on fix/limits");
  assert.deepEqual(names(), ["src/limit.mjs", "tests/limit.test.mjs", "docs/limit.md"]);
  assert.deepEqual(panel.querySelectorAll(".changes-group").map(words), ["Code", "Tests", "Docs"]);
  assert.equal(picked(), "src/limit.mjs");
  assert.deepEqual(linesOf(rows()), ["a", "old", "new", "c", "x", "y", "z"]);
});

test("a press on a file shows it, and so do the arrow keys", async () => {
  const { files, pick, picked, rows, key, document } = await withChanges();
  await pick("docs/limit.md");
  assert.equal(picked(), "docs/limit.md");
  assert.deepEqual(linesOf(rows()), ["# Limits", "", "One."], "a new file has lines too");
  files()[2].focus();
  await key(files()[2], "ArrowUp");
  assert.equal(picked(), "tests/limit.test.mjs");
  assert.equal(document.activeElement, files()[1]);
  await key(files()[1], "ArrowDown");
  assert.equal(picked(), "docs/limit.md");
});

test("what is on the screen stays when the files are read again and it is the same", async () => {
  const { page, server, rows, main, settle, pick } = await withChanges();
  await pick("tests/limit.test.mjs");
  const [row] = rows();
  main().scrollTop = 240;
  server.view = { ...IN_GIT, files: [changedFile("src/limit.mjs"), { ...TEST }, DOC] };
  await page.loadChanges();
  await settle();
  assert.equal(rows()[0], row, "only another file changed");
  assert.equal(main().scrollTop, 240);
  server.view = { ...IN_GIT, files: [SRC, changedFile("tests/limit.test.mjs", [hunk("@@ -1,1 +1,1 @@", "-a", "+b")]), DOC] };
  await page.loadChanges();
  await settle();
  assert.deepEqual(linesOf(rows()), ["a", "b"]);
  assert.equal(main().scrollTop, 240, "it is still read at the same place");
});

test("the arrow keys go on from the file that was pressed", async () => {
  const { files, key, picked, document } = await withChanges();
  files()[0].focus();
  files()[1].click();
  assert.equal(document.activeElement.title, "tests/limit.test.mjs", "a screen reader presses without moving the focus");
  await key(document.activeElement, "ArrowDown");
  assert.equal(picked(), "docs/limit.md");
});

test("that nothing has changed is said once", async () => {
  const { panel, press } = await withChanges({ ...IN_GIT, files: [] });
  const said = () => inSight(panel, "*").filter((one) => one.children.length === 0 && /^Nothing has changed/.test(words(one))).length;
  assert.equal(said(), 1);
  await press("Checkpoints");
  assert.equal(said(), 1, "at the top, where there is no list that says it");
});

test("nothing is drawn while the panel is closed", async () => {
  const { page, server, rows, press, open, panel, settle, $ } = await withChanges();
  await press("Close");
  assert.equal(panel.hidden, true);
  const before = rows().length + panel.querySelectorAll(".diff-row").length;
  server.view = { ...IN_GIT, files: [TEST] };
  await page.loadChanges();
  await settle();
  assert.equal(panel.querySelectorAll(".diff-row").length, before);
  assert.equal($("changes-count-badge").textContent, "1", "the number at the button is right all the same");
  await open();
  assert.deepEqual(linesOf(rows()), ["a", "old", "new", "c"]);
});

test("a file that is gone from the list leaves its place to the next one", async () => {
  const { page, server, pick, picked, settle } = await withChanges();
  await pick("tests/limit.test.mjs");
  server.view = { ...IN_GIT, files: [SRC, DOC] };
  await page.loadChanges();
  await settle();
  assert.equal(picked(), "docs/limit.md");
});

test("a file that was asked for and has not changed is not mistaken for another one", async () => {
  const { page, pass, said, picked } = await withChanges(IN_GIT, {}, { isClosed: true });
  page.showChange("src/other.mjs");
  await pass(50);
  assert.equal(said(), "src/other.mjs is as in the last commit, so there is nothing to show of it.");
  assert.equal(picked(), "src/limit.mjs");
  page.showChange("docs/limit.md");
  await pass(50);
  assert.equal(picked(), "docs/limit.md");
  assert.equal(said(), "");
});

test("lines that the list does not have are read when the file is opened", async () => {
  const far = changedFile("src/far.mjs", [], { added: 2, removed: 0, truncated: true });
  const rest = held();
  const { pick, rows, main, asked, settle } = await withChanges({ ...IN_GIT, files: [SRC, far] }, { "GET /api/changes?file=src%2Ffar.mjs": rest.answer });
  assert.equal(asked.filter(({ what }) => what.includes("?file=")).length, 0);
  await pick("src/far.mjs");
  assert.match(words(main()), /Reading the lines…/);
  rest.give({ ...IN_GIT, files: [changedFile("src/far.mjs", [hunk("@@ -1,0 +1,2 @@", "+one", "+two")])] });
  await settle();
  assert.deepEqual(linesOf(rows()), ["one", "two"]);
});

test("lines that cannot be read say why, and can be asked for again", async () => {
  const far = changedFile("src/far.mjs", [], { added: 2, removed: 0, truncated: true });
  const { pick, main, press, asked } = await withChanges({ ...IN_GIT, files: [SRC, far] }, { "GET /api/changes?file=src%2Ffar.mjs": refused("Git did not answer.", 500) });
  await pick("src/far.mjs");
  assert.match(words(main()), /Git did not answer\./);
  await press("Try again");
  assert.equal(asked.filter(({ what }) => what.includes("?file=")).length, 2);
});

test("the rest of a long change comes when it is asked for, and stays while the file is the same", async () => {
  const long = { ...SRC, truncated: true };
  const all = changedFile("src/limit.mjs", [hunk("@@ -1,0 +1,3 @@", "+one", "+two", "+three")]);
  const { page, press, rows, settle, server, asked } = await withChanges({ ...IN_GIT, files: [long] }, { "GET /api/changes?file=src%2Flimit.mjs": () => ({ ...IN_GIT, files: [all] }) });
  await press("Show all of it");
  assert.deepEqual(linesOf(rows()), ["one", "two", "three"]);
  await page.loadChanges();
  await settle();
  assert.deepEqual(linesOf(rows()), ["one", "two", "three"]);
  assert.equal(asked.filter(({ what }) => what.includes("?file=")).length, 1);
  server.view = { ...IN_GIT, files: [{ ...long, shown: "another state" }] };
  await page.loadChanges();
  await settle();
  assert.equal(asked.filter(({ what }) => what.includes("?file=")).length, 2, "it changed, so it is read again");
});

test("more files than the list has are counted, and so is what changed around the folder", async () => {
  const { panel } = await withChanges({ ...IN_GIT, more: 12, outside: { count: 1, names: ["api/a.txt"] }, notes: ["Also changed: `large.bin`."] });
  assert.equal(words(panel.querySelector(".changes-sum")), "15 files, at least +6 −2 on fix/limits");
  const list = words(panel.querySelector(".changes-side"));
  assert.match(list, /12 more files have changed\. That is too many to list them here\./);
  assert.match(list, /1 file changed outside this folder, in the same repository: api\/a\.txt\. A commit takes it along\./);
  assert.match(list, /Also changed: large\.bin\./);
  assert.deepEqual(panel.querySelectorAll(".changes-notes code").map(words), ["api/a.txt", "large.bin"]);
});

test("what is taken back is named, and Undo beside it brings it back", async () => {
  const copy = { id: "cp-3-9", label: "Before reverting src/limit.mjs", created_unix: 1 };
  const after = { ...IN_GIT, files: [TEST, DOC], checkpoints: [copy], revert: { safety_checkpoint: copy.id, still_staged: null, staged_was_other: false } };
  const back = { ...IN_GIT, checkpoints: [copy], rewind: { restored: 1, removed: 0, not_in_checkpoint: 0, only_these: true, safety_checkpoint: null } };
  const { press, said, sent, names } = await withChanges(IN_GIT, { "POST /api/changes/revert-file": () => after, "POST /api/changes/rewind": () => back });
  await press("Revert", undefined);
  assert.deepEqual(sent("POST /api/changes/revert-file"), [{ path: SRC.path, shown: SRC.shown }]);
  assert.match(said(), /^Reverted src\/limit\.mjs\./);
  assert.deepEqual(names(), ["tests/limit.test.mjs", "docs/limit.md"]);
  await press("Undo");
  assert.deepEqual(sent("POST /api/changes/rewind"), [{ checkpoint_id: "cp-3-9" }]);
  assert.deepEqual(names(), ["src/limit.mjs", "tests/limit.test.mjs", "docs/limit.md"]);
});

test("a group of lines and one line can be taken back or staged, each with the state that is shown", async () => {
  const done = { ...IN_GIT, revert: { safety_checkpoint: null, still_staged: null, staged_was_other: false } };
  const { press, panel, rows, point, sent, said } = await withChanges(IN_GIT, {
    "POST /api/changes/revert-hunk": () => done, "POST /api/changes/revert-line": () => done, "POST /api/changes/stage-hunk": () => IN_GIT,
  });
  const second = panel.querySelectorAll(".diff-head")[1];
  await press("Stage", second);
  assert.deepEqual(sent("POST /api/changes/stage-hunk"), [{ path: SRC.path, shown: SRC.shown, hunk_index: 1 }]);
  assert.match(said(), /^Staged line 21 of src\/limit\.mjs\./);
  await press("Revert", panel.querySelectorAll(".diff-head")[1]);
  assert.deepEqual(sent("POST /api/changes/revert-hunk"), [{ path: SRC.path, shown: SRC.shown, hunk_index: 1 }]);
  assert.match(said(), /^Reverted line 21 of src\/limit\.mjs\./);
  point(rows()[1]);
  await press("Revert", rows()[1]);
  assert.deepEqual(sent("POST /api/changes/revert-line"), [{ path: SRC.path, shown: SRC.shown, hunk_index: 0, line: 1 }]);
  point(rows()[0]);
  assert.deepEqual(rows()[0].querySelectorAll(".diff-tools button").map(words), ["Comment", "Quote in chat"], "a line that did not change has nothing to take back");
});

test("a new file can be deleted, and one that is gone brought back", async () => {
  const gone = changedFile("src/old.mjs", [hunk("@@ -1,2 +0,0 @@", "-a", "-b")], { status: "D" });
  const { pick, main } = await withChanges({ ...IN_GIT, files: [gone, DOC] });
  assert.deepEqual(inSight(main(), "header button").map(words), ["Bring back"]);
  await pick("docs/limit.md");
  assert.deepEqual(inSight(main(), "header button").map(words), ["Open", "Delete"]);
});

test("a line goes into the message box, and the panel makes room for it", async () => {
  const { rows, point, press, panel, $, type, key } = await withChanges();
  type("Look at this:");
  point(rows()[2]);
  await press("Quote in chat", rows()[2]);
  assert.equal($("prompt").value, "Look at this: @src/limit.mjs:4 (`new`) ");
  assert.equal(panel.hidden, true);
});

test("comments are kept under their lines and go to the chat together", async () => {
  const { rows, press, panel, line, pick, settle, key } = await withChanges();
  const comment = async (row, text) => {
    row.querySelector(".diff-number").click();
    panel.querySelector(".diff-write textarea").value = text;
    await key(panel.querySelector(".diff-write textarea"), "Enter");
  };
  await comment(rows()[2], "keep the old name");
  assert.match(words(panel), /1 comment for the agent/);
  await pick("tests/limit.test.mjs");
  await comment(rows()[2], "test the edge");
  assert.match(words(panel), /2 comments for the agent/);
  await pick("src/limit.mjs");
  assert.match(words(rows()[2].nextSibling), /keep the old name/);
  await press("Send to the chat");
  await settle();
  assert.equal(panel.hidden, true);
  assert.deepEqual(messages(line()), ["Please address these inline diff review comments:\n- `src/limit.mjs:4` (`+new`): keep the old name\n- `tests/limit.test.mjs:4` (`+new`): test the edge"]);
});

test("a comment that is being written is not lost when the file changes under it", async () => {
  const { page, rows, panel, server, settle, press, key } = await withChanges();
  rows()[2].querySelector(".diff-number").click();
  const field = panel.querySelector(".diff-write textarea");
  field.value = "keep the old";
  server.view = { ...IN_GIT, files: [changedFile("src/limit.mjs", [hunk("@@ -1,1 +1,1 @@", "-a", "+b")]), TEST, DOC] };
  await page.loadChanges();
  await settle();
  assert.equal(panel.querySelector(".diff-write textarea"), field);
  assert.equal(field.value, "keep the old");
  assert.match(words(panel), /This file has changed since\. Its new lines come when your comment is done\./);
  await key(field, "Escape");
  assert.equal(panel.hidden, false);
  assert.deepEqual(linesOf(rows()), ["a", "b"]);
});

test("a commit needs a message, and says what it made", async () => {
  const { press, said, sent, panel, names } = await withChanges(IN_GIT, {
    "POST /api/changes/commit": () => ({ ...IN_GIT, files: [], commit_sha: "1a2b3c4", left_out: "" }),
  });
  await press("Commit");
  assert.equal(said(), "Write what these changes do first.");
  const field = panel.querySelectorAll("input").find((one) => one.getAttribute("aria-label") === "Message of the commit");
  field.value = "Count the first request too";
  await press("Commit");
  assert.deepEqual(sent("POST /api/changes/commit"), [{ message: "Count the first request too" }]);
  assert.equal(said(), "Committed as 1a2b3c4: Count the first request too");
  assert.equal(field.value, "");
  assert.deepEqual(names(), []);
  assert.match(words(panel), /Nothing has changed/);
});

test("nothing belongs to commits in a folder without a repository, and a repository has all of it", async () => {
  const shown = async (view) => {
    const { panel, rows, point } = await withChanges(view);
    point(rows()[2]);
    return inSight(panel, "button").map(words).filter((name) => /Commit|Push|Tidy|Stage|Keep/.test(name));
  };
  assert.deepEqual(await shown(PLAIN), ["Keep changes"]);
  assert.deepEqual([...new Set(await shown(IN_GIT))], ["Stage", "Commit", "Push", "Tidy into commits"]);
});

test("no text of the panel asks for git in a folder without a repository", async () => {
  for (const files of [[], IN_GIT.files]) {
    const { panel } = await withChanges({ ...PLAIN, files });
    assert.doesNotMatch(allInSight(panel), /\bgit\b|repository|working tree|commit/i);
  }
});

test("one button makes the present state the new start", async () => {
  const { press, said, panel, asked, named } = await withChanges(PLAIN, { "POST /api/changes/keep": () => ({ ...PLAIN, files: [] }) });
  await press("Keep changes");
  assert.equal(asked.filter(({ what }) => what === "POST /api/changes/keep").length, 1);
  assert.match(said(), /^Kept\./);
  assert.match(words(panel), /Nothing has changed/);
  assert.equal(named("Keep changes", panel), undefined, "nothing is left to keep");
});

test("the row below says how the pull request stands", async () => {
  const about = async (answer) => {
    const { panel } = await withChanges(IN_GIT, { "GET /api/changes/pr-status": () => ({ is_git_repo: true, gh_available: true, branch: "fix/limits", ...answer }) });
    const row = inSight(panel, ".changes-pull")[0];
    return row ? [words(row.querySelector("p")), row.querySelectorAll("button, a").map(words)] : null;
  };
  const checks = [{ name: "build", conclusion: "SUCCESS" }, { name: "macos", conclusion: "FAILURE" }, { name: "docs", conclusion: "", state: "IN_PROGRESS" }];
  const pr = { number: 12, state: "OPEN", url: "https://github.com/a/b/pull/12", checks };
  assert.deepEqual(await about({ has_pr: true, pr }), ["Pull request 12 is open. 1 check passed, 1 is running, 1 failed: macos.", ["Look at it", "Fix what failed"]]);
  assert.deepEqual(await about({ has_pr: true, pr: { ...pr, checks: [] } }), ["Pull request 12 is open.", ["Look at it"]]);
  assert.deepEqual(await about({ has_pr: true, pr: { ...pr, state: "MERGED", checks: [] } }), ["Pull request 12 was merged.", ["Look at it", "Open another one"]]);
  assert.deepEqual(await about({ has_pr: false }), ["There is no pull request for fix/limits.", ["Open a pull request"]]);
  assert.deepEqual(await about({ has_pr: null, message: "gh is not signed in." }), ["It is not known whether there is a pull request for fix/limits. gh is not signed in.", ["Open a pull request"]]);
  assert.equal(await about({ has_pr: false, branch: "main" }), null);
  assert.equal(await about({ gh_available: false }), null);
});

test("what cannot be read says why, and what was there stays", async () => {
  const { page, server, said, names, settle } = await withChanges();
  server.view = { code: 500, message: "Git did not answer." };
  await page.loadChanges(true);
  await settle();
  assert.equal(said(), "Git did not answer.");
  assert.equal(names().length, 3);
});

test("the answer that was asked for last is the one that is shown", async () => {
  const slow = held();
  let calls = 0;
  const { page, names, settle } = await withChanges(IN_GIT, { "GET /api/changes": () => { calls += 1; return calls === 2 ? slow.answer() : { ...IN_GIT, files: calls === 1 ? [SRC] : [SRC, TEST] }; } });
  const first = page.loadChanges();
  await page.loadChanges();
  slow.give({ ...IN_GIT, files: [DOC] });
  await first;
  await settle();
  assert.deepEqual(names(), ["src/limit.mjs", "tests/limit.test.mjs"]);
});

test("the panel has one main button, and is written like the rest of the page", async () => {
  for (const view of [IN_GIT, PLAIN, { ...IN_GIT, files: [] }]) {
    const { panel, rows, point } = await withChanges(view, { "POST /api/changes/tour": () => ({ steps: [] }) });
    if (view.files.length) point(rows()[2]);
    assert.ok(inSight(panel, ".button.primary").length <= 1, inSight(panel, ".button.primary").map(words).join(", "));
    assert.deepEqual(oddWords(panel), []);
  }
});

test("lines that come after the last change is gone are not drawn", async () => {
  const lines = held();
  const { page, server, settle, main } = await withChanges(
    { ...IN_GIT, files: [{ ...SRC, hunks: [], truncated: true }] },
    { "GET /api/changes?file=src%2Flimit.mjs": lines.answer },
  );
  assert.match(words(main()), /Reading the lines/);
  server.view = { ...IN_GIT, files: [] };
  await page.loadChanges();
  await settle();
  lines.give({ ...IN_GIT, files: [SRC] });
  await settle();
  assert.match(words(main()), /Nothing has changed/);
});

test("a press on Revert that is still going on is not made twice", async () => {
  const answer = held();
  const { rows, point, sent, settle } = await withChanges(IN_GIT, { "POST /api/changes/revert-line": answer.answer });
  point(rows()[1]);
  const button = rows()[1].querySelectorAll(".diff-tools button").find((one) => words(one) === "Revert");
  button.click();
  button.click();
  await settle();
  assert.equal(sent("POST /api/changes/revert-line").length, 1);
  answer.give({ ...IN_GIT, revert: { safety_checkpoint: "cp-1" } });
  await settle();
  assert.equal(button.disabled, false);
});
