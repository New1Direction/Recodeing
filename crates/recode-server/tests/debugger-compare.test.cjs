"use strict";
// Two branches of a chat beside each other: what they were told, what came of it, how they went about it, and their files.
const test = require("node:test");
const assert = require("node:assert/strict");
const { STEPS, line, recorded } = require("./debugger_page.cjs");
const { MADE, branch, files, group, opened, totals, verdict, working } = require("./debugger_branches.cjs");
const { words } = require("./at_the_page.cjs");

const TWO = () => [
  branch(1, { instruction: "Fix it.\n\nBy hand", totals: totals({ cost_micro_usd: 30_000 }) }),
  branch(2, { instruction: "Fix it.\n\nWith a library", model: "gemini/gemini-4-neon", without: ["patch"], totals: totals({ cost_micro_usd: 9_000, failures: 2 }), files: files({ added: 9, tests: ["test/cart.test.mjs"], changed: 2 }) }),
  branch(3, { verdict: verdict("failed", { text: "1 of 4 fails: 11.89" }) }),
];
const CHANGES = {
  "GET /changes": ({ against }, { n }) => ({ files: [
    { path: "src/cart.mjs", what: "changed", added: 2, removed: 1, is_test: false }, ...(n === 2 || against ? [{ path: "src/library.mjs", what: "added", added: 7, removed: 0, is_test: false }] : []),
  ], count: n === 2 || against ? 2 : 1 }),
};

/** The sheet, open for the two best. */
async function compared(branches = TWO(), more = {}, group_ = {}) {
  const own = (n) => recorded(STEPS.map((event) => ({ ...event, start: (MADE + 1000) * 1000 + event.id * 100_000, end: (MADE + 1000) * 1000 + event.id * 100_000 + 50_000 })), { "": () => ({ n }) });
  const page = await opened([group(branches, group_)], { ...CHANGES, ...more }, { threads: { tk_b1: own(1), tk_b2: own(2), tk_b3: own(3) } });
  await page.press("Compare…");
  const sides = () => page.sheet().querySelectorAll("select").slice(0, 2);
  /** The lines of the table, each with what is said of the one and of the other. */
  const table = () => Object.fromEntries(page.sheet().querySelectorAll(".dbg-beside tbody tr").map((row) => row.children.map(words)).map(([name, ...rest]) => [name, rest]));
  const names = () => page.sheet().querySelectorAll(".dbg-change summary").map(line);
  const openFile = async (at_) => {
    const it = page.sheet().querySelectorAll(".dbg-change")[at_];
    it.open = true;
    it.dispatchEvent(new (require("./small_dom.cjs").Event)("toggle"));
    await page.pass(200);
    return it;
  };
  return { ...page, sides, table, names, openFile };
}

test("the two best stand beside each other, and any two can be chosen", async () => {
  const page = await compared([...TWO().slice(0, 2).map((one) => ({ ...one, files: files() })), TWO()[2]]);
  assert.deepEqual(page.sides().map((one) => one.value), ["2", "1"], "both passed, and the second cost less");
  assert.deepEqual(page.table().Check, ["Passed", "Passed"]);
  await page.choose(page.sides()[1], "3");
  assert.deepEqual(page.table().Check, ["Passed", "Failed"]);
  assert.match(words(page.sheet()), /1 of 4 fails: 11\.89/);
});

test("a branch that is looked at is compared with the best of the others", async () => {
  const page = await opened([group(TWO())], CHANGES);
  page.rows().at(-1).querySelector("button").click();
  await page.pass(200);
  assert.equal(page.step(), "3 Way 3");
  await page.press("Compare…");
  assert.deepEqual(page.sheet().querySelectorAll("select").slice(0, 2).map((one) => one.value), ["3", "1"]);
});

test("it stays a table for those who hear it, also where a narrow page lays it out anew", async () => {
  const page = await compared();
  const node = page.sheet().querySelector(".dbg-beside");
  const roles = (which) => [...new Set(node.querySelectorAll(which).map((one) => one.getAttribute("role")))];
  assert.equal(node.getAttribute("role"), "table");
  assert.deepEqual([roles("tr"), roles("thead th"), roles("tbody th"), roles("tbody td")], [["row"], ["columnheader"], ["rowheader"], ["cell"]]);
});

test("the one cannot be compared with itself", async () => {
  const page = await compared();
  const [first, second] = page.sides();
  await page.choose(second, first.value);
  assert.notEqual(page.sides()[0].value, page.sides()[1].value, "they change places");
});

test("what both were told stands once, and what differs beside each other", async () => {
  const page = await compared();
  assert.match(words(page.sheet()), /Both begin at step 5 and were told: Fix it\./);
  assert.deepEqual(page.table()["Told"], ["By hand", "With a library"]);
  assert.deepEqual(page.table()["Model"], ["As in the chat", "Gemini 4 Neon"]);
  assert.deepEqual(page.table()["Tools"], ["As in the chat", "Without patch"]);
  assert.equal(page.table()["Effort"], undefined, "what is the same for both and not set needs no line");
});

test("their numbers stand beside each other", async () => {
  const page = await compared();
  const said = page.table();
  assert.deepEqual(said["Check"], ["Passed", "Passed, changed tests"]);
  assert.deepEqual(said["Cost"], ["$0.0300", "$0.0090"]);
  assert.deepEqual(said["Time"], ["1 s", "2 s"]);
  assert.deepEqual(said["Changed"], ["1 file, +2 −1", "2 files, +9 −1"]);
  assert.deepEqual(said["Failed calls"], ["0", "2"]);
  assert.deepEqual(said["Most memory"], ["60 MB", "60 MB"]);
});

test("how each went about it is drawn to the same scale", async () => {
  const page = await compared();
  const from = (MADE + 1000) * 1000;
  assert.ok(page.asks.includes(`GET /window?from=${from}&until=${from + 1_000_000}&most=150`));
  assert.ok(page.asks.includes(`GET /window?from=${from}&until=${from + 2_000_000}&most=150`));
  const strips = page.sheet().querySelectorAll(".dbg-strip-of");
  assert.deepEqual(strips.map((one) => one.style.width), ["50.0%", "100.0%"], "the first took half as long");
  assert.match(strips[0].getAttribute("aria-label"), /1 Way 1: \d+ steps in 1 s, \d+ failed/);
  assert.ok(strips[0].children.length > 0);
  assert.ok(strips[0].querySelectorAll(".look-bad").length > 0, "what failed can be seen");
});

test("the files are compared with each other first, and with the start when that is wanted", async () => {
  const page = await compared();
  assert.ok(page.asks.includes("GET /branches/br_1/2/changes?against=1"), "from the first to the second");
  assert.deepEqual(page.names(), ["src/cart.mjs +2 −1", "src/library.mjs New, +7 −0"]);
  const file = await page.openFile(0);
  assert.ok(page.asks.includes("GET /branches/br_1/2/change?path=src%2Fcart.mjs&against=1"));
  assert.equal(file.querySelectorAll(".diff-pair").length, 2);
  assert.deepEqual(file.querySelector(".diff-sides").children.map(words), ["1 Way 1", "2 Way 2"]);
  await page.inSheet("One column");
  const again = await page.openFile(0);
  assert.equal(again.querySelectorAll(".diff-pair").length, 0);
  assert.equal(again.querySelectorAll(".diff-row").length, 3);
  await page.inSheet("What 1 changed");
  assert.ok(page.asks.includes("GET /branches/br_1/1/changes"));
  assert.deepEqual(page.names(), ["src/cart.mjs +2 −1"]);
  await page.inSheet("Side by side");
  assert.deepEqual((await page.openFile(0)).querySelector(".diff-sides").children.map(words), ["At the start", "1 Way 1"]);
});

test("two that made the same say so", async () => {
  const page = await compared(TWO(), { "GET /changes": () => ({ files: [], count: 0 }) });
  assert.match(words(page.sheet()), /Their files are the same\./);
});

test("the words of each stand beside each other, after what was checked", async () => {
  const page = await compared();
  const said = words(page.sheet());
  assert.ok(said.indexOf("4 of 4 pass") < said.indexOf("I did it in way 1."), "a check says more than its own words");
  assert.match(said, /What they say themselves.*I did it in way 1\..*I did it in way 2\./);
});

test("one that is still at work can be compared, and its files are not", async () => {
  const page = await compared([...TWO(), working(4, { files: files() })], {}, { state: "working" });
  await page.choose(page.sides()[1], "4");
  assert.deepEqual(page.table().Check, ["Passed", "Running node --test"]);
  assert.match(words(page.sheet()), /4 Way 4 is still at work, so its files are not compared yet\./);
  assert.ok(page.button("Bring 1 into the folder…"));
  assert.equal(page.button("Bring 4 into the folder…"), undefined);
});

test("one that ends while it is compared is followed", async () => {
  const page = await compared([...TWO(), working(4)], {}, { state: "working" });
  await page.choose(page.sides()[1], "4");
  page.made.goesOn(group([...TWO(), branch(4)]));
  await page.pass(200);
  assert.deepEqual(page.sides().map((one) => one.value), ["1", "4"]);
  assert.deepEqual(page.table().Check, ["Passed", "Passed"]);
  assert.ok(page.asks.includes("GET /branches/br_1/4/changes?against=1"));
});

test("with less than two there is nothing to compare", async () => {
  const page = await opened([group([branch(1)])]);
  assert.equal(page.button("Compare…", page.dock()), undefined);
  const early = await opened([group([working(1), working(2)], { state: "working" })]);
  assert.equal(early.button("Compare…", early.dock()), undefined, "neither has come to an end");
});

test("what cannot be read is said where it would stand", async () => {
  const page = await compared(TWO(), { "GET /changes": () => ({ code_: 500, said_: { error: "store", message: "The disk is full." } }) });
  assert.match(words(page.sheet()), /What they changed could not be read\. The disk is full\./);
  assert.deepEqual(page.table().Cost, ["$0.0300", "$0.0090"], "the rest is there");
});

test("from here either of them can be brought into the folder", async () => {
  const page = await compared();
  await page.inSheet("Bring 1 into the folder…");
  assert.match(words(page.sheet()), /Bring 1 Way 1 into the folder/);
  assert.deepEqual(page.made.sent, []);
});
