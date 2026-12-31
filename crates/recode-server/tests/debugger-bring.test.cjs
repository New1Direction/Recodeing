"use strict";
// Bringing a branch into the folder: what it would change stands there first, nothing is replaced that something else changed
// unless the person says so twice, and it can be undone.
const test = require("node:test");
const assert = require("node:assert/strict");
const { line } = require("./debugger_page.cjs");
const { branch, checkpoint, files, group, opened, verdict } = require("./debugger_branches.cjs");
const { words } = require("./at_the_page.cjs");

const file = (path, what = "changed", state = "ready") => ({ path, what, state });
const review = (all, more = {}) => ({ files: all, count: all.length, touched_count: all.filter(({ state }) => state === "touched").length, back: [], back_count: 0, why_not: null, ...more });

/** The sheet for the first branch. */
async function bringing(more = {}, it = branch(1)) {
  const page = await opened([group([it])], more);
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  await page.press("Bring into the folder…");
  const rows = () => page.sheet().querySelectorAll(".dbg-back-file").map((row) => [line(row.querySelector("summary")), row.querySelector("input").checked]);
  return { ...page, fileRows: rows };
}

test("it says first what would change, and does nothing yet", async () => {
  const page = await bringing({ "GET /apply": () => review([file("src/cart.mjs"), file("src/tax.mjs", "added"), file("old.txt", "deleted"), file("same.txt", "changed", "same")]) });
  assert.match(words(page.sheet()), /Bring 1 Way 1 into the folder.*The files are saved as they are now first, so this can be undone\./);
  assert.deepEqual(page.fileRows(), [["src/cart.mjs Changes", true], ["src/tax.mjs Is added", true], ["old.txt Is deleted", true]]);
  assert.match(words(page.sheet()), /1 more file is already the same in the folder\./);
  assert.deepEqual(page.made.sent, []);
});

test("it is brought in and can be undone", async () => {
  const left = [{ path: "src/link", why: "It is a link now." }];
  const page = await bringing({ "POST /apply": (query, { body }) => ({ applied: 1, went_back: 0, paths: body.paths, left, checkpoint: checkpoint(), differs: { count: 1, paths: ["src/link"] } }) });
  await page.inSheet("Bring in 1 file");
  assert.deepEqual(page.made.sent, [["POST /apply", "br_1", 1, { with_back: false, paths: ["src/cart.mjs"], anyway: null }]]);
  assert.match(words(page.sheet()), /1 file of the branch is in the folder now\./);
  await page.inSheet("Undo");
  assert.deepEqual(page.undone, [{ checkpoint_id: "cp_9" }]);
  assert.match(words(page.sheet()), /Undone\. The files are as they were before\./);
  assert.doesNotMatch(words(page.sheet()), /src\/link|was checked|Undo$/, "what was said of the files before that is over");
});

test("what is brought in and what goes back are counted apart", async () => {
  const says = async (applied, went) => {
    const page = await bringing({ "POST /apply": () => ({ applied, went_back: went, paths: [], left: [], checkpoint: checkpoint(), differs: { count: 0, paths: [] } }) });
    await page.inSheet("Bring in 1 file");
    return words(page.sheet());
  };
  assert.match(await says(1, 1), /1 file of the branch is in the folder now, and 1 file is again as it was at that step\./);
  assert.match(await says(3, 2), /3 files of the branch are in the folder now, and 2 files are again as they were at that step\./);
});

test("what the change in a file is can be looked at before", async () => {
  const page = await bringing();
  const change = page.sheet().querySelector(".dbg-change");
  change.open = true;
  change.dispatchEvent(new (require("./small_dom.cjs").Event)("toggle"));
  await page.pass(200);
  assert.ok(page.asks.includes("GET /branches/br_1/1/change?path=src%2Fcart.mjs"));
  assert.match(words(change), /before.*after/);
});

test("what the chat did after the step goes back too, unless the person keeps it", async () => {
  const back = { back: [file("src/wrong.mjs"), file("src/half.mjs", "deleted")], back_count: 2 };
  const page = await bringing({ "GET /apply": () => review([file("src/cart.mjs")], back) });
  assert.match(words(page.sheet()), /After that step the chat went on and changed 2 files that this branch does not have\. They go back, so that the folder is what was checked\./);
  assert.match(words(page.sheet()), /src\/wrong\.mjs.*src\/half\.mjs/);
  await page.inSheet("Bring in 1 file");
  assert.equal(page.made.sent[0][3].with_back, true);
  const other = await bringing({ "GET /apply": () => review([file("src/cart.mjs")], back) });
  await other.tick(other.sheet().querySelector(".dbg-bring-back"), false);
  await other.inSheet("Bring in 1 file");
  assert.equal(other.made.sent[0][3].with_back, false);
});

test("a file that something else changed stays, unless the person says so twice", async () => {
  let isAsked = false;
  const page = await bringing({
    "GET /apply": () => review([file("src/cart.mjs"), file("src/mine.mjs", "changed", "touched")]),
    "POST /apply": (query, { body }) => {
      if (body.anyway === "d1") return { applied: 2, went_back: 0, paths: body.paths, left: [], checkpoint: checkpoint(), differs: { count: 0, paths: [] } };
      isAsked = true;
      return { code_: 409, said_: { error: "changed_since", message: "src/mine.mjs has changed since the branch began.", files: ["src/mine.mjs"], anyway: "d1" } };
    },
  });
  assert.deepEqual(page.fileRows(), [["src/cart.mjs Changes", true], ["src/mine.mjs Changed since by something else", false]]);
  await page.tick(page.sheet().querySelectorAll(".dbg-back-file")[1]);
  await page.inSheet("Bring in 2 files");
  assert.ok(isAsked);
  assert.match(words(page.sheet()), /src\/mine\.mjs has changed since the branch began\./);
  await page.inSheet("Replace them and bring in");
  assert.equal(page.made.sent.at(-1)[3].anyway, "d1");
  assert.match(words(page.sheet()), /2 files of the branch are in the folder now\./);
});

test("one that no check has passed says so before anything else", async () => {
  const says = async (more) => words((await bringing({}, branch(1, more))).sheet());
  assert.match(await says({ verdict: verdict("failed") }), /Its check failed\./);
  assert.match(await says({ verdict: null }), /Nothing has checked this\./);
  assert.match(await says({ files: files({ tests: ["test/cart.test.mjs"] }) }), /It changed test\/cart\.test\.mjs itself, so a check that passes says less\./);
  assert.doesNotMatch(await says({}), /check/);
});

test("what still differs from what was checked is said", async () => {
  const page = await bringing({ "POST /apply": (query, { body }) => ({ applied: 1, went_back: 0, paths: body.paths, left: [{ path: "src/link", why: "It is a link now." }], checkpoint: checkpoint(), differs: { count: 2, paths: ["notes.txt", "src/link"] } }) });
  await page.inSheet("Bring in 1 file");
  assert.match(words(page.sheet()), /Left as they are.*src\/link It is a link now\./);
  assert.match(words(page.sheet()), /The folder is not the same as what was checked: 2 files differ\. notes\.txt, src\/link/);
});

test("what cannot be brought in says why", async () => {
  const page = await bringing({ "GET /apply": () => review([], { why_not: "The agent of this chat is at work. Stop it first." }) });
  assert.match(words(page.sheet()), /The agent of this chat is at work\. Stop it first\./);
  assert.equal(page.sheet().querySelector("button[type=submit]"), null);
  const same = await bringing({ "GET /apply": () => review([file("same.txt", "changed", "same")]) });
  assert.match(words(same.sheet()), /The folder has everything that this branch changed\./);
});

test("with too many files to choose from, all of them are brought in", async () => {
  const page = await bringing({ "GET /apply": () => ({ ...review([file("a.txt"), file("b.txt")]), count: 900 }) });
  assert.match(words(page.sheet()), /The first 2 of 900\. All of them are brought in\./);
  await page.inSheet("Bring in 900 files");
  assert.equal(page.made.sent[0][3].paths, null);
});

test("a branch that was brought in says so", async () => {
  const page = await bringing();
  page.made.groups = [group([branch(1, { kept: { checkpoint: "cp_9", at_ms: 1_798_000_020_000 } })])];
  await page.inSheet("Bring in 1 file");
  await page.inSheet("Done");
  assert.match(page.said(), /Brought into the folder at \d+:\d+/);
  await page.press("All branches");
  assert.match(page.cells()[0][0], /1 Way 1 Brought in/);
});

test("a branch that changed nothing has nothing to bring", async () => {
  const page = await opened([group([branch(1, { files: files({ changed: 0, added: 0, removed: 0, paths: [] }) })])]);
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  assert.equal(page.button("Bring into the folder…", page.dock()), undefined);
});
