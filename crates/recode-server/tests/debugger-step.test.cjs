"use strict";
// What one step in the debugger leads to: the totals of the time it took, and a copy of what it answered.
const test = require("node:test");
const assert = require("node:assert/strict");
const { MODEL, STEPS, profile, recorded, step, withChat } = require("./debugger_page.cjs");
const { words } = require("./at_the_page.cjs");

/** What the server says of a step that nothing belongs to. */
const detail = (id, more) => ({ event: STEPS[id - 1], led: [], parts: [], has_more_parts: false, files: [], files_count: 0, ...more });

test("the totals of a turn are one press away, and are those of the turn alone", async () => {
  const later = { turn: 10, parent: 10 };
  const events = [
    ...STEPS, step(9, "message", "you", [2000, 2000], { name: "normal", label: "And now?", turn: null, parent: null }),
    step(10, "turn", "agent", [2000, 2500], { label: "And now?", turn: null, parent: 9 }), step(11, "request", "models", [2010, 2400], { name: MODEL, ...later }),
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
