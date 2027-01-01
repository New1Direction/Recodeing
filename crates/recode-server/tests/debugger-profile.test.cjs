"use strict";
// Where the time and the money of a chat went, in the debugger: that sums say what they leave out, that what nobody reported is
// not known, and that a part of the time has its own sums.
const test = require("node:test");
const assert = require("node:assert/strict");
const { STEPS, at, line, profile, recorded, share, withChat } = require("./debugger_page.cjs");
const { words } = require("./at_the_page.cjs");

/** The chat with the profile tab open. `more` replaces parts of what the server says of it. */
async function openProfile(more = {}, answers = {}) {
  const say = ({ from, until }) => profile(from ? { from: Number(from), until: Number(until), ...more } : more);
  const page = await withChat({ threads: { tk_a: recorded(STEPS, { "/profile": say, ...answers }) } });
  await page.toggle();
  await page.press("Profile");
  return page;
}
const asked = (page) => page.asks.filter((one) => one.startsWith("GET /profile"));
const facts = (page) => Object.fromEntries(page.find(".dbg-profile .dbg-facts").children.map((one) => one.children.map(words)));
const table = (page, name) => page.part(name).querySelectorAll("tr").map((row) => row.children.map(line));

test("the profile says where the time and the money went", async () => {
  const page = await openProfile();
  assert.deepEqual(asked(page), ["GET /profile"]);
  assert.deepEqual(facts(page), {
    "Time it worked": "900 ms", Cost: "$0.0296", "Model requests": "3", "Read, new": "3,000 tokens", "Read from the cache": "24.0k tokens",
    "Written to the cache": "not known", Wrote: "250 tokens", "Of that, thinking": "not known", Processor: "110 ms", "Most memory": "64 MB",
  });
  assert.match(page.said(), /The cost is worked out from the price list and the tokens that were reported\. No provider says what it charged\./);
  assert.deepEqual(table(page, "How fast the replies came"), [
    ["Name", "Half of them", "95 of 100", "Together"], ["To the first word", "60 ms", "90 ms", "210 ms"], ["From there to the end", "120 ms", "200 ms", "430 ms"],
  ]);
  assert.deepEqual(table(page, "Models"), [["Name", "Requests", "Time", "Read", "Wrote", "Cost"], ["Claude Sonnet 5.6", "3", "640 ms", "27.0k", "250", "$0.0296"]]);
  assert.deepEqual(table(page, "Tools"), [["Name", "Calls", "Each", "Time"], ["Ran execute_command, 1 failed", "1", "190 ms", "190 ms"], ["Read read_file", "1", "20 ms", "20 ms"]]);
});

test("a sum says what it leaves out", async () => {
  const { totals } = profile().profile;
  const page = await openProfile({ totals: { ...totals, without_cost: 1, without_tokens: 2 } });
  assert.equal(facts(page).Cost, "$0.0296 or more");
  assert.equal(facts(page).Wrote, "250 tokens or more");
  assert.match(page.said(), /1 of the 3 requests has no known cost\. 2 of the 3 requests did not say how many tokens they used\. The sums are without them\./);
  const all = await openProfile({ totals: { ...totals, cache_read: 0, cost: 0 } });
  assert.deepEqual([facts(all)["Read from the cache"], facts(all).Cost], ["0 tokens", "$0.0000"]);
  // One request was refused and cost nothing. What the other two cost is not known, and neither is the sum.
  const refused = share("Claude Sonnet 5.6", { count: 3, cost: 0, without_cost: 2 });
  const none = await openProfile({ totals: { ...totals, cache_read: 0, without_tokens: 1, cost: 0, without_cost: 2 }, models: [refused] });
  assert.deepEqual([facts(none)["Read from the cache"], facts(none).Cost], ["not known", "not known"]);
  assert.equal(table(none, "Models")[1].at(-1), "not known");
  const nothing = await openProfile({ totals: { ...totals, cost: null, input: null, output: null, cache_read: null, without_cost: 3, without_tokens: 3 } });
  assert.equal(facts(nothing).Cost, "not known");
  assert.equal(facts(nothing)["Read, new"], "not known");
});

test("the time is made up of what the turns waited for, and the longest of it leads to its steps", async () => {
  const page = await openProfile();
  const box = page.part("What the time went into");
  assert.deepEqual(box.querySelectorAll(".dbg-legend li").map(line), [
    "Waiting for the first word 210 ms 23 %", "Writing the replies 430 ms 48 %", "Tools 210 ms 23 %", "Between them 50 ms 6 %",
  ]);
  assert.match(box.querySelector(".dbg-shares").getAttribute("aria-label"), /^What the time went into\. Waiting for the first word: 210 ms, 23 %; /);
  const [longest, next] = box.querySelectorAll(".dbg-row");
  assert.equal(line(longest), "Claude Sonnet 5.6 It is rounded twice. 200 ms of 290 ms");
  assert.equal(line(next), "Ran node --test Failed, 190 ms");
  next.click();
  await page.pass(200);
  await page.press("Step");
  assert.equal(page.step(), "Ran");
});

test("what is not there is not mentioned", async () => {
  const page = await openProfile();
  for (const name of ["Agents", "Waiting", "Side by side", "Done more than once"]) assert.equal(page.part(name), undefined, name);
  const long = await openProfile({ path: null });
  assert.match(page.said(), /What the time went into/);
  assert.match(long.said(), /There is too much in this part to say what the turns waited for\. Mark a shorter one\./);
});

test("waiting, working side by side and doing something again are told", async () => {
  const page = await openProfile({
    together: { groups: 2, calls: 5, work: 5_000_000, wall: 2_000_000, room: 8_000_000 },
    repeated: [{ tool: "read_file", label: "src/cart.mjs", count: 3, failed: 0, time: 40_000, first: 4, last: 6, is_same_answer: true }],
    waits: { questions: 1, question_time: 9_000_000, queued: 2, queue_time: 1_000_000 },
  });
  assert.match(words(page.part("Side by side")), /5 calls in 2 groups\. One by one they took 5 s, side by side 2 s, which is 2\.5 times as fast\. Each of them ran for 63 % of that time\./);
  assert.match(words(page.part("Waiting")), /1 question took 9 s to be answered\. ?2 calls waited 1 s for others\./);
  const [again] = page.part("Done more than once").querySelectorAll(".dbg-row");
  assert.equal(line(again), "Read src/cart.mjs 3 times, always the same answer, 40 ms");
  again.click();
  await page.pass(200);
  await page.press("Step");
  assert.equal(page.step(), "Read");
});

test("each agent has its own share, and a press on its name shows its steps", async () => {
  const agents = [share("", { by: 0, count: 3, cost: 20_000 }), share("Check the tax", { by: 7, count: 2, without_cost: 2 })];
  const page = await openProfile({ agents });
  assert.deepEqual(table(page, "Agents").slice(1), [["Main agent", "3", "20 ms", "not known", "not known", "$0.0200"], ["Helper 7 Check the tax", "2", "20 ms", "not known", "not known", "not known"]]);
  page.part("Tools").querySelectorAll(".dbg-link").find((one) => words(one) === "Read").click();
  await page.pass(400);
  assert.deepEqual(page.steps(), ["Read src/cart.mjs 20 ms"]);
});

test("of very many agents the longest are told one by one, and the others together", async () => {
  const agents = [share("Check the tax", { by: 7, count: 2, time: 90_000 }), share("", { by: 0, count: 3, cost: 20_000 })];
  const more_agents = { agents: 31, ...share("", { count: 40, time: 500_000, cost: 1_000, failed: 2 }) };
  const page = await openProfile({ agents, more_agents });
  assert.deepEqual(table(page, "Agents").at(-1), ["31 more helpers 2 failed", "40", "500 ms", "not known", "not known", "$0.0010"]);
  const rows = page.part("Agents").querySelectorAll("tr");
  assert.equal(rows.at(-1).querySelectorAll(".dbg-link").length, 0, "there is no list of only these");
  assert.equal(rows.at(-2).querySelectorAll(".dbg-link").length, 1);
});

test("a part of the time that is marked has its own sums, with the keys too", async () => {
  const page = await openProfile();
  await page.press("Step back");
  await page.press("Step back");
  await page.press("Step back");
  await page.key(page.dock(), "r");
  assert.equal(asked(page).at(-1), `GET /profile?from=${at(240)}&until=${at(400)}`, "the time of the second request");
  assert.match(page.said(), /160 ms of the chat/);
  await page.press("Step back");
  await page.press("Step back");
  await page.key(page.dock(), "r");
  assert.equal(asked(page).at(-1), `GET /profile?from=${at(10)}&until=${at(400)}`, "it grew to the first request");
  assert.equal(page.part("On this computer"), undefined, "that is about the whole chat");
  await page.press("Whole chat");
  assert.equal(asked(page).at(-1), "GET /profile");
  await page.key(page.dock(), "r");
  await page.key(page.dock(), "Escape");
  assert.equal(asked(page).at(-1), "GET /profile");
});

test("while the agent works the sums follow it, and not at every step", async () => {
  const thread = recorded(STEPS.slice(0, 5), { "/profile": () => profile() });
  thread.isOpen = true;
  const page = await withChat({ threads: { tk_a: thread } });
  await page.toggle();
  await page.press("Profile");
  assert.equal(asked(page).length, 1);
  for (const event of STEPS.slice(5)) {
    thread.goesOn(event);
    await page.pass(200);
  }
  await page.pass(3_000);
  assert.equal(asked(page).length, 2, "three steps in a moment are one question");
  await page.pass(10_000);
  assert.equal(asked(page).length, 2, "nothing new, nothing to ask for");
});

test("while the agent works nothing is taken from under a press, and nothing that is selected", async () => {
  const thread = recorded(STEPS.slice(0, 5), { "/profile": () => profile() });
  thread.isOpen = true;
  const page = await withChat({ threads: { tk_a: thread } });
  await page.toggle();
  await page.press("Profile");
  const tab = page.find(".dbg-profile");
  /** Something new happens while the person does something with the tab, and it is shown when they are done. */
  const goesOn = async (event, begin, end) => {
    await page.pass(3000);
    const button = tab.querySelector("button");
    const before = asked(page).length;
    begin(button);
    thread.goesOn(event);
    await page.pass(3000);
    assert.equal(asked(page).length, before);
    assert.ok(tab.querySelector("button") === button);
    end(button);
    await page.pass(500);
    assert.equal(asked(page).length, before + 1);
    assert.ok(tab.querySelector("button") !== button);
  };
  const select = (marked) => { page.page.getSelection = () => marked; };
  await goesOn(STEPS[5], (button) => { button.isPressed = true; }, (button) => { button.isPressed = false; });
  await goesOn(STEPS[6], () => select({ isCollapsed: false, anchorNode: tab.querySelector("dd").firstChild }), () => select({ isCollapsed: true, anchorNode: null }));
});

test("what somebody presses while the sums are on their way is not taken away either", async () => {
  let answer = Promise.resolve();
  const thread = recorded(STEPS.slice(0, 5), { "/profile": async () => (await answer, profile()) });
  thread.isOpen = true;
  const page = await withChat({ threads: { tk_a: thread } });
  await page.toggle();
  await page.press("Profile");
  await page.pass(3000);
  const button = page.find(".dbg-profile").querySelector("button");
  let arrive;
  answer = new Promise((resolve) => { arrive = resolve; });
  thread.goesOn(STEPS[5]);
  await page.pass(100);
  assert.equal(asked(page).length, 2);
  button.isPressed = true;
  arrive();
  await page.pass(100);
  assert.ok(button.isConnected);
  button.isPressed = false;
  await page.pass(3000);
  assert.ok(!button.isConnected, "it is read again for that");
});

test("how much room all of this takes is told", async () => {
  const page = await openProfile();
  assert.deepEqual(page.part("On this computer").querySelectorAll(".dbg-facts > div").map(line), ["Recording 4.0 kB", "Instructions and texts 2.0 kB", "Versions of files 0 B", "Index 9.0 kB"]);
});

test("a profile that could not be read says so, and is asked for again", async () => {
  let isBroken = true;
  const page = await openProfile({}, { "/profile": () => (isBroken ? { code_: 500, said_: { error: "broken", message: "The index is damaged." } } : profile()) });
  assert.match(page.said(), /This could not be read\. The index is damaged\./);
  isBroken = false;
  await page.press("Step");
  await page.press("Profile");
  assert.equal(facts(page).Cost, "$0.0296");
});
