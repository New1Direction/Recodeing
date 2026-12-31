"use strict";
// What went wrong in a chat, in the debugger: that a call which failed again and again is one problem, which one came first,
// and that comparing shows what the model knew at one attempt and not at the other.
const test = require("node:test");
const assert = require("node:assert/strict");
const { MODEL, STEPS, difference, line, profile, recorded, request, step, withChat } = require("./debugger_page.cjs");
const { plan } = require("./debugger_branches.cjs");
const { words } = require("./at_the_page.cjs");

const asks = (id, from, more) => step(id, "request", "models", [from, from + 100], { name: MODEL, ...more });
const calls = (id, from, name, label, more) => step(id, "tool", "tools", [from, from + 90], { name, label, parent: id - 1, of: `call_${id}`, ...more });
/** The tests fail, the agent changes something, they fail again, it changes something else, and they pass. */
const TRIES = [
  STEPS[0], { ...STEPS[1], end: step(0, "", "", [0, 900]).end },
  asks(3, 10), calls(4, 110, "execute_command", "node --test", { state: "failed" }),
  asks(5, 210), calls(6, 310, "patch", "src/discount.mjs"),
  asks(7, 410), calls(8, 510, "execute_command", "node --test", { state: "failed" }),
  asks(9, 610), calls(10, 710, "execute_command", "node --test"),
];
const wrong = (id, kind, event, more = {}) => ({ id, wrong: kind, turn: 2, event, other: null, settled: null, amount: 1, ...more });

/** The chat with the problems tab open. */
async function openProblems(findings, { events = TRIES, answers = {}, thread } = {}) {
  const say = () => ({ findings, events: events.filter((event) => findings.some((one) => one.event === event.id || one.settled === event.id)), is_behind: false });
  const it = thread ?? recorded(events, { "/findings": say, ...answers });
  const page = await withChat({ threads: { tk_a: it }, answers: { "GET /api/providers": () => ({ providers: [], models: [], available_models: [] }) } });
  await page.toggle();
  await page.press("Problems");
  return page;
}
const problems = (page) => page.dock().querySelectorAll(".dbg-problem");
const named = (node, name) => node.querySelectorAll("button").find((one) => words(one) === name);
const asked = (page, what) => page.asks.filter((one) => one.startsWith(`GET ${what}`) && !one.includes("/messages"));

test("a check that failed twice and then passed is one problem", async () => {
  const page = await openProblems([wrong(1, "check", 4, { settled: 10, amount: 2 }), wrong(2, "repeated", 8, { other: 4, settled: 10, amount: 2 })]);
  assert.match(page.said(), /^1 problem/);
  const [only, ...more] = problems(page);
  assert.equal(more.length, 0);
  assert.equal(words(only.querySelector("h4")), "A check failed");
  assert.deepEqual(only.querySelectorAll(".dbg-row").map(line), ["Ran node --test Failed, 90 ms"]);
  assert.match(words(only), /It failed 2 times with the same input\. Later in this turn it went well\./);
});

test("comparing shows what the model knew when it went well, and not when it failed", async () => {
  const page = await openProblems([wrong(1, "check", 4, { settled: 10, amount: 2 })], {
    answers: { "/requests/": (query, rest) => (rest.includes("messages") ? { messages: [], count: 0 } : request(TRIES[Number(rest) - 1], { against: TRIES[Number(query.against ?? 3) - 1], difference: difference() })) },
  });
  named(problems(page)[0], "Compare").click();
  await page.pass(400);
  assert.deepEqual(asked(page, "/requests/9"), ["GET /requests/9?against=3"], "the request behind the attempt that passed, against the one behind the first");
  assert.match(words(page.dock().querySelector(".dbg-part")), /^New in this request/, "what differs comes first");
  // Another step is compared with the request before it again.
  await page.press("Step back");
  assert.equal(asked(page, "/requests/9").length, 2);
  assert.equal(asked(page, "/requests/9").at(-1), "GET /requests/9");
});

test("without a later success the last attempt is compared with the first", async () => {
  const page = await openProblems([wrong(1, "check", 4, { amount: 2 }), wrong(2, "repeated", 8, { other: 4, amount: 2 })], {
    answers: { "/requests/": (query, rest) => (rest.includes("messages") ? { messages: [], count: 0 } : request(TRIES[6])) },
  });
  named(problems(page)[0], "Compare").click();
  await page.pass(400);
  assert.deepEqual(asked(page, "/requests/7"), ["GET /requests/7?against=3"]);
});

test("looking at a problem opens its step", async () => {
  const page = await openProblems([wrong(1, "call", 6)]);
  named(problems(page)[0], "Inspect").click();
  await page.pass(400);
  assert.equal(line(page.find(".dbg-head-line")).startsWith("Edited"), true, line(page.find(".dbg-head-line")));
  assert.equal(page.find(".dbg-tabs .active").textContent, "Step");
});

test("from before a problem the person goes on in other ways, or once more as it was", async () => {
  const findings = [wrong(1, "check", 4, { amount: 2 }), wrong(2, "repeated", 8, { other: 4, amount: 2 })];
  const answers = { "/fork/": () => plan({ event: 3, instruction: "" }), "/profile": () => profile() };
  const page = await openProblems(findings, { answers });
  const sheet = () => page.document.querySelector(".sheet");
  named(problems(page)[0], "Fork before this…").click();
  await page.pass(300);
  assert.deepEqual(asked(page, "/fork/"), ["GET /fork/4"], "before the first of the two failures");
  assert.match(words(sheet()), /^Fork before this/);
  assert.equal(sheet().querySelector("textarea").value, "");
  const other = await openProblems(findings, { answers });
  named(problems(other)[0], "Retry in a copy…").click();
  await other.pass(300);
  const again = other.document.querySelector(".sheet");
  assert.match(words(again), /^Retry in a copy/);
  assert.equal(again.querySelector("textarea").value, "Go on.");
  assert.deepEqual(other.asks.filter((one) => one.startsWith("POST")), [], "nothing runs by itself");
});

test("a failure at the end of a row is retried from its beginning", async () => {
  const page = await openProblems([wrong(1, "in_a_row", 8, { other: 4, amount: 3 })], { answers: { "/fork/": () => plan({ event: 3 }), "/profile": () => profile() } });
  named(problems(page)[0], "Fork before this…").click();
  await page.pass(300);
  assert.deepEqual(asked(page, "/fork/"), ["GET /fork/4"]);
});

test("what went well later in the turn is not retried", async () => {
  const page = await openProblems([wrong(1, "check", 4, { settled: 10, amount: 2 })]);
  assert.equal(named(problems(page)[0], "Retry in a copy…"), undefined);
  assert.ok(named(problems(page)[0], "Fork before this…"));
});

test("problems stand by turn, and the first of a turn is marked when there are more", async () => {
  const events = [...TRIES, step(11, "message", "you", [2000, 2000], { name: "normal", label: "Still wrong", turn: null, parent: null }), step(12, "turn", "agent", [2000, 2900], { label: "Still wrong", turn: null, parent: 11 }), asks(13, 2010, { turn: 12, state: "failed", label: "overloaded" })];
  const page = await openProblems([wrong(1, "check", 4), wrong(2, "conflict", 6), wrong(3, "request", 13, { turn: 12 })], { events });
  assert.match(page.said(), /^3 problems in 2 turns/);
  assert.deepEqual(page.dock().querySelectorAll(".dbg-turn").map((one) => words(one.querySelector("summary")).replace(/^.*\d\d:\d\d:\d\d: /, "")), ["The total is wrong", "Still wrong"]);
  assert.deepEqual(problems(page).map((one) => /The first of this turn/.test(words(one))), [true, false, false]);
  assert.match(words(problems(page)[1]), /An edit was refused.*The file had changed after the agent read it\. Nothing was overwritten\./);
  assert.match(words(problems(page)[2]), /A request to the model failed.*Overloaded/);
});

test("each sort of problem says what is known of it", async () => {
  const said = async (kind, event, amount, more) => words(problems(await openProblems([wrong(1, kind, event, { amount, ...more })]))[0]);
  assert.match(await said("stalled", 3, 75_000_000), /It took very long.*Nothing came for 1 min 15 s\./);
  assert.match(await said("stalled", 6, 700_000_000), /It took very long.*It ran for 11 min 40 s\./);
  assert.match(await said("forgotten", 7, 3, { other: 5 }), /Messages were forgotten.*3 messages of the request before are not in this one, and no summary stands in their place\./);
  assert.match(await said("no_result", 6, 1), /Nobody knows how it ended.*It can have done its work, or a part of it\. Look at what is there before it runs again\./);
  assert.match(await said("cost", 7, 400_000), /An expensive request.*It cost \$0\.4000, at least five times what is usual in this chat\./);
  assert.match(await said("interrupted", 2, 1), /The turn was interrupted.*It ended before the agent was done\./);
  assert.match(await said("in_a_row", 8, 4, { other: 4 }), /The same tool failed again and again.*4 times in a row, not always with the same input\./);
  assert.match(await said("helper", 6, 1), /A helper failed/);
});

test("when nothing went wrong it says what a recording cannot tell", async () => {
  const page = await openProblems([]);
  assert.match(page.said(), /Nothing went wrong that was recorded\. Whether an answer is right is not something that a recording can tell\./);
});

test("a tab shows that something failed before it is opened", async () => {
  const page = await withChat();
  await page.toggle();
  const tab = page.find('[data-tab="problems"]');
  assert.equal(tab.getAttribute("aria-label"), "Problems, something failed");
  const fine = await withChat({ threads: { tk_a: recorded(STEPS.slice(0, 4)) } });
  await fine.toggle();
  assert.equal(fine.find('[data-tab="problems"]').getAttribute("aria-label"), null);
});

test("a long list comes piece by piece, and an unfinished search goes on", async () => {
  let isBehind = true;
  const all = Array.from({ length: 205 }, (_, n) => wrong(n + 1, "call", 6));
  const say = ({ limit, after = 0 }) => ({ findings: isBehind ? all.slice(0, 1) : all.filter((one) => one.id > Number(after)).slice(0, Number(limit)), events: TRIES, is_behind: isBehind });
  const page = await openProblems([], { answers: { "/findings": say } });
  assert.match(page.said(), /Still searching/);
  isBehind = false;
  await page.pass(2_500);
  assert.match(page.said(), /^200 problems, and there are more/);
  assert.doesNotMatch(page.said(), /Still searching/);
  await page.press("Show more");
  assert.equal(problems(page).length, 205);
  assert.equal(asked(page, "/findings").at(-1), "GET /findings?limit=200&after=200");
  assert.ok(!named(page.dock(), "Show more"), "that was all");
});
