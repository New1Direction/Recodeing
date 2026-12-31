"use strict";
// Two branches of a chat beside each other: what they were told, what came of it, how they went about it, and their files.
const test = require("node:test");
const assert = require("node:assert/strict");
const { STEPS, difference, line, message, recorded, request, saying } = require("./debugger_page.cjs");
const { MADE, branch, files, group, opened, totals, verdict, working } = require("./debugger_branches.cjs");
const { words } = require("./at_the_page.cjs");
const { Event } = require("./small_dom.cjs");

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

/** The sheet, open for the two best. `asks(n)` answers what is asked of the chat of a branch. */
async function compared(branches = TWO(), more = {}, group_ = {}, asks = () => ({})) {
  const own = (n) => recorded(STEPS.map((event) => ({ ...event, start: (MADE + 1000) * 1000 + event.id * 100_000, end: (MADE + 1000) * 1000 + event.id * 100_000 + 50_000 })), asks(n));
  const page = await opened([group(branches, group_)], { ...CHANGES, ...more }, { threads: { tk_b1: own(1), tk_b2: own(2), tk_b3: own(3) } });
  await page.press("Compare…");
  const sides = () => page.sheet().querySelectorAll("select").slice(0, 2);
  /** The lines of the table, each with what is said of the one and of the other. */
  const table = () => Object.fromEntries(page.sheet().querySelectorAll(".dbg-beside tbody tr").map((row) => row.children.map(words)).map(([name, ...rest]) => [name, rest]));
  const names = () => page.sheet().querySelectorAll(".dbg-change summary").map(line);
  const openFile = async (at_) => {
    const it = page.sheet().querySelectorAll(".dbg-change")[at_];
    return unfold(page, it);
  };
  return { ...page, sides, table, names, openFile };
}

/** Opens what is folded, as a browser does. */
async function unfold(page, it) {
  it.querySelector("summary").dispatchEvent(new Event("click", { bubbles: true }));
  it.open = true;
  it.dispatchEvent(new Event("toggle"));
  await page.pass(200);
  return it;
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

test("what is new of a branch takes nothing away from who compares it", async () => {
  const at = (label, cost) => working(4, { doing: { kind: "tool", name: "execute_command", label }, totals: totals({ cost_micro_usd: cost }) });
  const page = await compared([...TWO(), at("npm test", 1000)], {}, { state: "working" });
  await page.choose(page.sides()[1], "4");
  const parts = () => [...page.sides(), page.button("Bring 1 into the folder…"), page.sheet().querySelectorAll(".dbg-part").at(-1)];
  const before = parts();
  before[2].focus();
  const asked = page.asks.length;
  page.made.goesOn(group([...TWO(), at("npm run lint", 2000)], { state: "working" }));
  await page.pass(200);
  assert.deepEqual(page.table().Check, ["Passed", "Running npm run lint"]);
  assert.deepEqual(page.table().Cost, ["$0.0300", "$0.0020"]);
  assert.deepEqual(parts().map((one, which) => one === before[which]), [true, true, true, true]);
  assert.ok(page.document.activeElement === before[2]);
  assert.deepEqual(page.asks.slice(asked).filter((one) => one.includes("changes")), [], "their files are not read anew for that");
});

test("their files stay as they are while another branch works, and a line that says nothing of either is not there", async () => {
  const plain = (n) => branch(n, { instruction: "Fix it.", said: "", verdict: null });
  const page = await compared([plain(1), plain(2), working(3)], {}, { state: "working", check: null });
  const file = () => page.sheet().querySelector(".dbg-change");
  const before = file();
  assert.ok(before);
  const asked = page.asks.length;
  page.made.goesOn(group([plain(1), plain(2), branch(3)], { check: null }));
  await page.pass(200);
  assert.ok(file() === before);
  assert.deepEqual(page.asks.slice(asked).filter((one) => one.includes("changes")), []);
  const lines = Object.keys(page.table());
  for (const name of ["Told", "What the check said", "What they say themselves"]) assert.ok(!lines.includes(name), name);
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

// ---- what their models were given ----

const result = (place, event, text) => message(place, "results", [{ piece: "result", id: `call_${event}`, event, tool: "read_file", is_error: false, is_cut: false, text, bytes: text.length, pictures: 0 }]);
/** What each had after the two messages of the chat. Both read the same file, each by itself, and only the first ran something. */
const LISTS = {
  1: [message(2, "you", [saying("By hand")]), result(3, 4, "1 line"), result(4, 6, "1 failed")],
  2: [message(2, "you", [saying("With a library")]), result(3, 4, "1 line")],
};
const DIFFERENT = {
  same: 2, alike: [[3, 3]], gone: [2, 4], added: [2], tools: [["patch", "added"], ["browse", "gone"]], settings: [["effort", "high", "low"]], instructions: [["project_root", "changed"]],
};

/** The sheet, with that part of it open. `says(n, id)` takes the place of what a request of that branch is answered with. */
async function withGiven({ says = () => undefined, branches, more = {} } = {}) {
  const asked = [];
  const page = await compared(branches, {}, branches ? { state: "working" } : {}, (n) => ({
    "/requests/": (query, rest) => {
      const [id, part] = rest.split("/");
      asked.push([n, rest, query]);
      if (part) return { messages: LISTS[n].filter(({ place }) => place >= Number(query.from)).slice(0, Number(query.limit)), count: 5 };
      return says(n, Number(id)) ?? request(STEPS[Number(id) - 1], { messages: 7 - n, ...(query.of ? { against: STEPS[Number(query.against) - 1], difference: difference(DIFFERENT) } : {}) });
    },
    ...more,
  }));
  const part = () => page.sheet().querySelectorAll(".dbg-part").find((one) => /^What they were given/.test(words(one.querySelector("summary"))));
  const requests = () => asked.filter(([, rest]) => !rest.includes("/"));
  const rows = () => Object.fromEntries(part().querySelectorAll("tbody tr").map((row) => [words(row.children[0]), row.children.slice(1)]));
  return { ...page, asked, part, requests, rows, open: () => unfold(page, part()) };
}

test("what their models were given is compared once somebody wants to see it", async () => {
  const page = await withGiven();
  assert.deepEqual(page.asked, [], "nobody asked for it yet");
  await page.open();
  assert.deepEqual(page.requests(), [[1, "8", {}], [2, "8", { against: "8", of: "tk_b1" }]], "the last request of each");
  assert.match(words(page.part()), /Both had the same 2 messages, and 1 more says the same in both\./);
  assert.match(words(page.part()), /Instructions that differ: Where the project is\./);
  const rows = page.rows();
  const said = (name) => rows[name].map(words);
  assert.deepEqual(said("Read"), ["9,200 tokens, 5 % of 200k", "9,200 tokens, 5 % of 200k"]);
  assert.deepEqual(said("Messages"), ["6", "5"]);
  assert.deepEqual(said("Effort"), ["High", "Low"]);
  assert.deepEqual(said("Tools"), ["Also browse", "Also patch"]);
  const own = rows["Only it had"].map((cell) => cell.querySelectorAll(".dbg-message summary").map(line));
  assert.deepEqual(own, [["You By hand 400 B", "1 result Ran node --test 400 B"], ["You With a library 400 B"]]);
});

test("their first requests can be compared too, and the keys stay where they were", async () => {
  const page = await withGiven();
  await page.open();
  page.asked.length = 0;
  // Somebody who came to it with the keys presses it.
  const byKeys = async (name) => {
    page.button(name).focus();
    await page.inSheet(name);
    assert.equal(words(page.document.activeElement), name);
    assert.equal(page.button(name).getAttribute("aria-pressed"), "true");
  };
  await byKeys("At the start");
  assert.deepEqual(page.requests(), [[1, "3", {}], [2, "3", { against: "3", of: "tk_b1" }]]);
  assert.equal(page.button("At the end").getAttribute("aria-pressed"), "false");
  await byKeys("One column");
  await byKeys("What 1 changed");
});

test("an answer that comes late does not take the place of what is asked for now", async () => {
  let late;
  const page = await withGiven({ says: (n, id) => (n === 1 && id === 8 ? new Promise((done) => { late = () => done(request(STEPS[7], { messages: 88 })); }) : undefined) });
  await page.open();
  await page.inSheet("At the start");
  assert.deepEqual(page.rows()["Messages"].map(words), ["6", "5"]);
  late();
  await page.pass(200);
  assert.deepEqual(page.rows()["Messages"].map(words), ["6", "5"]);
});

test("a message opens to its words, and a step in it leads to that step of the branch", async () => {
  const page = await withGiven();
  await page.open();
  const [, ran] = page.rows()["Only it had"][0].querySelectorAll(".dbg-message");
  await unfold(page, ran);
  assert.match(words(ran), /1 failed/);
  ran.querySelector(".dbg-link").click();
  await page.pass(300);
  assert.equal(page.sheet(), null, "the sheet is closed");
  assert.match(words(page.find(".dbg-visit")), /Branch 1, Way 1/);
  assert.equal(page.step(), "Ran");
});

test("when both were given the same there is nothing more to show", async () => {
  const page = await withGiven({ says: () => request(STEPS[7], { against: STEPS[7], difference: difference({ same: 3, added: [], changed: [[1, 1]] }) }) });
  await page.open();
  const said = words(page.part());
  assert.match(said, /Both had the same 4 messages\./);
  assert.match(said, /1 message went to one of them in another form\./);
  assert.deepEqual(page.rows()["Only it had"].map(words), ["Nothing more", "Nothing more"]);
  assert.doesNotMatch(said, /Instructions|Tools|Effort/);
});

test("where there is no recording of a request that is said, and what is not known is not said to be the same", async () => {
  const page = await withGiven({ says: (n) => (n === 2 ? request(STEPS[7], { is_recorded: false, numbers: null, against: STEPS[7], difference: difference() }) : undefined) });
  await page.open();
  assert.match(words(page.part()), /There is no recording of what 2 Way 2 was given\. Its instructions, tools and settings are not known\./);
  assert.deepEqual(page.rows()["Read"].map(words), ["9,200 tokens, 5 % of 200k", "Tokens not known"]);
});

test("one that sent no request says so, and what cannot be read is said there", async () => {
  const without = await withGiven({ more: { "/jump": () => null } });
  await without.open();
  assert.match(words(without.part()), /1 Way 1 sent no request to a model\./);
  const broken = await withGiven({ says: (n) => (n === 2 ? { code_: 500, said_: { error: "store", message: "The disk is full." } } : undefined) });
  await broken.open();
  assert.match(words(broken.part()), /What they were given could not be read\. The disk is full\./);
});

test("what one was given that is still at work is not compared yet", async () => {
  const page = await withGiven({ branches: [...TWO(), working(4)] });
  await page.choose(page.sides()[1], "4");
  await page.open();
  assert.deepEqual(page.asked, []);
  assert.match(words(page.part()), /4 Way 4 is still at work, so this is not compared yet\./);
});

test("from here either of them can be brought into the folder", async () => {
  const page = await compared();
  await page.inSheet("Bring 1 into the folder…");
  assert.match(words(page.sheet()), /Bring 1 Way 1 into the folder/);
  assert.deepEqual(page.made.sent, []);
});
