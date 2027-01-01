"use strict";
// What one step in the debugger leads to: the totals of the time it took, and a copy of what it answered.
const test = require("node:test");
const assert = require("node:assert/strict");
const { MODEL, STEPS, profile, recorded, step, withChat } = require("./debugger_page.cjs");
const { plan, price } = require("./debugger_branches.cjs");
const { words } = require("./at_the_page.cjs");

/** What the server says of a step that nothing belongs to. */
const detail = (id, more) => ({ event: STEPS[id - 1], led: [], parts: [], has_more_parts: false, files: [], files_count: 0, ...more });

test("the totals of a turn are one press away, and are those of the turn alone", async () => {
  const later = { turn: 10, parent: 10 };
  const events = [
    ...STEPS, step(9, "message", "you", [2000, 2000], { name: "normal", label: "And now?", turn: null, parent: null }),
    step(10, "turn", "agent", [2000, 2500], { label: "And now?", parent: 9 }), step(11, "request", "models", [2010, 2400], { name: MODEL, ...later }),
  ];
  const thread = recorded(events, { "/profile": ({ from, until }) => profile({ from: Number(from), until: Number(until) }) });
  const page = await withChat({ threads: { tk_a: thread } });
  await page.toggle();
  // A part of the turn after it is marked already.
  await page.key(page.dock(), "r");
  for (let back = 0; back < 9; back += 1) await page.press("Step back");
  await page.press("Its totals");
  const asked = page.asks.filter((one) => one.startsWith("GET /profile"));
  const [turn] = STEPS.filter(({ kind }) => kind === "turn");
  assert.deepEqual(asked, [`GET /profile?from=${turn.start}&until=${turn.end}`]);
  assert.equal(page.find(".dbg-tabs .active").textContent, "Profile");
});

test("only a step with others in it has totals", async () => {
  const page = await withChat();
  await page.toggle();
  assert.doesNotMatch(words(page.dock()), /Its totals/);
});

test("where an agent can go on is marked, and at another step a fork begins before it", async () => {
  const page = await withChat({ threads: { tk_a: recorded(STEPS, { "/profile": () => profile(), "/fork/": (query, id) => (id.endsWith("/price") ? price() : plan()) }) }, answers: { "GET /api/providers": () => ({ providers: [], models: [], available_models: [] }) } });
  await page.toggle();
  const tag = () => page.dock().querySelectorAll(".dbg-head .bots-pill").map(words);
  const forks = () => page.dock().querySelectorAll(".dbg-head button").map(words).filter((name) => /^Fork/.test(name));
  assert.deepEqual([tag(), forks()], [["Checkpoint"], ["Fork from here…"]], "a request of the agent");
  await page.press("Step back");
  assert.deepEqual([tag(), forks()], [["Failed"], ["Fork before this…"]], "a command");
  await page.press("Fork before this…");
  assert.match(words(page.document.querySelector(".sheet")), /^Fork before this/);
  const rows = page.dock().querySelectorAll(".dbg-step").filter((row) => !row.hidden && row.event);
  const marked = rows.filter((row) => row.classList.contains("is-checkpoint"));
  assert.deepEqual(marked.map(({ event }) => event.kind), ["message", "request", "request", "request"]);
  // Those who do not see its shape are told.
  assert.ok(marked.every((row) => row.getAttribute("aria-description") === "Checkpoint"));
  assert.ok(rows.every((row) => marked.includes(row) || !row.hasAttribute("aria-description")));
});

test("an answer can be copied, and says when that is only its beginning", async () => {
  const copied = [];
  const says = { output: { text: "1 of 4 failed", bytes: 13, is_error: true, pictures: 0 } };
  const page = await withChat({ threads: { tk_a: recorded(STEPS, { "/events/": (query, id) => detail(Number(id), says) }) } });
  page.page.navigator.clipboard = { writeText: async (text) => { copied.push(text); } };
  await page.toggle();
  await page.press("Copy");
  assert.deepEqual(copied, ["1 of 4 failed"]);
  says.output = { text: "the beginning", bytes: 90_000, is_error: false, pictures: 0 };
  await page.press("Step back");
  await page.press("Copy the beginning");
  assert.deepEqual(copied.at(-1), "the beginning");
});

test("what a failure came from is asked for together with the step, and before the chat goes to its row", async () => {
  let arrive;
  const chat = recorded();
  const says = chat.answers["/events/"];
  chat.answers["/events/"] = async (query, id) => {
    if (id === "7") await new Promise((done) => { arrive = done; });
    return says(query, id);
  };
  chat.answers["/trail/"] = () => ({ led: [], inside: [], first: null, later: [STEPS[5]], later_count: 1, again: [], suspects: null });
  const page = await withChat({ threads: { tk_a: chat } });
  await page.toggle();
  page.asks.length = 0;
  let askedBefore = null;
  page.page.Element.prototype.scrollIntoView = function () { askedBefore ??= [...page.asks]; };
  await page.key(page.dock(), "ArrowLeft");
  assert.deepEqual(page.asks, ["GET /events/7", "GET /trail/7"], "both are on their way at once");
  assert.deepEqual(askedBefore, page.asks, "they are before the chat moves");
  assert.doesNotMatch(page.said(), /What it came from/, "nothing is said of it before the step is there");
  arrive();
  await page.pass(200);
  assert.match(page.said(), /What it came from ?Failed after this/);
  assert.deepEqual(page.asks, ["GET /events/7", "GET /trail/7"], "it is asked for once");
});

test("a step that fails while it is looked at says what it came from as soon as it has ended", async () => {
  const chat = recorded(STEPS.slice(0, 5).concat(step(6, "tool", "tools", [6, null], { parent: 5, of: "call_2", name: "execute_command", label: "node --test", state: "open" })));
  chat.isOpen = true;
  const page = await withChat({ threads: { tk_a: chat } });
  await page.toggle();
  assert.ok(!page.asks.some((one) => one.startsWith("GET /trail/")), "a step that goes on has not failed");
  chat.goesOn(STEPS[5]);
  await page.pass(400);
  assert.equal(page.asks.filter((one) => one === "GET /trail/6").length, 1);
});

test("a step that has failed says what it came from, also when the page has not heard of it yet", async () => {
  const chat = recorded(STEPS.slice(0, 5).concat(step(6, "tool", "tools", [6, null], { parent: 5, of: "call_2", name: "execute_command", label: "node --test", state: "open" })));
  chat.isOpen = true;
  const page = await withChat({ threads: { tk_a: chat } });
  await page.toggle();
  await page.key(page.dock(), "ArrowLeft");
  page.asks.length = 0;
  chat.events[5] = STEPS[5];
  await page.key(page.dock(), "ArrowRight");
  assert.deepEqual(page.asks, ["GET /events/6", "GET /trail/6"]);
  assert.match(words(page.find(".dbg-head")), /Failed/);
});

test("a request that was stopped says so in words, and not that it failed", async () => {
  const cut = step(6, "request", "models", [6, 40], { parent: 5, name: MODEL, label: "", state: "stopped" });
  const request = { code: "cancelled", step: 2, usage: {}, cost: null, context: null, stop: null };
  const chat = recorded(STEPS.slice(0, 5).concat(cut), { "/events/": () => detail(6, { event: cut, request }) });
  const page = await withChat({ threads: { tk_a: chat } });
  await page.toggle();
  assert.match(words(page.find(".dbg-head")), /Stopped/);
  assert.equal(words(page.find(".dbg-why")), "It was stopped before it was done.");
});
