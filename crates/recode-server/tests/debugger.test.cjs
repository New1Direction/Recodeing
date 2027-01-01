"use strict";
// The debugger of a chat in the page: that nothing of it is there before it is opened, what its keys and buttons do, and
// that looking at a chat changes nothing in it.
const test = require("node:test");
const assert = require("node:assert/strict");
const { system } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { MODEL, STEPS, at, line, recorded, step, withChat } = require("./debugger_page.cjs");
const { words } = require("./at_the_page.cjs");

test("nothing of the debugger is loaded, asked for or drawn before somebody opens it", async () => {
  const page = await withChat();
  page.line.keep(system("notice", { level: "info", text: "Still here" }));
  await page.pass(2_000);
  assert.deepEqual([page.loaded, page.asks, page.dock()], [[], [], null]);
});

test("it opens above the chat, and closes without leaving anything", async () => {
  const page = await withChat();
  const before = page.screen();
  page.$("prompt").focus();
  await page.toggle();
  assert.equal(page.$("session-view").firstElementChild, page.dock());
  assert.ok(page.dock().contains(page.document.activeElement), "its keys work at once");
  assert.deepEqual(page.steps(), [
    "You The total is wrong", "Turn The total is wrong 900 ms", "Sonnet 5.6 I look at the cart. 190 ms", "Read src/cart.mjs 20 ms",
    "Sonnet 5.6 Now the tests. 160 ms", "Ran node --test Failed, 190 ms", "Ran in the sandbox Failed, 170 ms", "Sonnet 5.6 It is rounded twice. 290 ms",
  ].map((row) => row.replace("Sonnet", "Claude Sonnet")));
  assert.equal(page.step(), "Claude Sonnet 5.6", "it begins at the end");

  await page.toggle();
  assert.equal(page.dock(), null);
  assert.equal(page.threads.tk_a.streams[0].isClosed, true);
  assert.equal(page.document.activeElement, page.$("prompt"));
  const asks = page.asks.length;
  await page.pass(5_000);
  assert.equal(page.asks.length, asks, "a closed debugger asks for nothing");
  assert.ok(page.screen() === before, "the page is as it was");
});

test("a chat that ended badly opens at what went wrong", async () => {
  const events = STEPS.slice(0, 7).map((event) => (event.kind === "turn" ? { ...event, state: "failed" } : event));
  const page = await withChat({ threads: { tk_a: recorded(events) } });
  await page.toggle();
  // The turn failed because the call did, and the command says the same as the call that ran it.
  assert.equal(page.step(), "Ran");
  assert.match(page.find(".dbg-rest").textContent, /It ended with exit code 1/);
});

test("stepping, jumping to failures and playing only read", async () => {
  const page = await withChat();
  const [sent, others] = [page.line.got.length, page.asked.length];
  await page.toggle();
  await page.press("Step back");
  await page.press("Step back");
  assert.equal(page.step(), "Ran");
  await page.key(page.dock(), "ArrowLeft");
  await page.key(page.dock(), "ArrowLeft");
  assert.equal(page.step(), "Read");
  await page.key(page.dock(), "]");
  assert.equal(page.step(), "Ran");
  await page.key(page.dock(), "]");
  assert.equal(page.step(), "Ran", "there is no failure after it");
  await page.key(page.dock(), "[");
  await page.key(page.dock(), "0");
  await page.press("Play");
  await page.pass(3_000);
  assert.equal(page.step(), "Claude Sonnet 5.6", "it played to the end");
  await page.press("Latest");

  assert.ok(page.asks.length > 4);
  assert.deepEqual(page.asks.filter((one) => !one.startsWith("GET ")), []);
  assert.equal(page.line.got.length, sent, "the agent was told nothing");
  assert.equal(page.asked.length, others, "and nothing else was asked of the server");
});

test("a failure takes one question, and its step is there before its neighbours are", async () => {
  const more = (id) => ({ name: "read_file", label: `src/${id}.mjs`, parent: null, of: `call_${id}`, ...(id === 340 && { state: "failed" }) });
  const events = Array.from({ length: 700 }, (_, n) => step(n + 1, "tool", "tools", [n * 10, n * 10 + 5], more(n + 1)));
  const long = recorded(events);
  const { "/window": window, "/events": list } = long.answers;
  long.answers["/window"] = () => ({ ...window(), shown: [], crowds: [[4, 0, at(0), at(7000), 700, 1, 3_500_000]] });
  let isHeld = false;
  let letGo;
  const goes = new Promise((done) => { letGo = done; });
  long.answers["/events"] = async (query) => {
    if (isHeld) await goes;
    const said = list(query);
    return { ...said, events: said.events.slice(0, Number(query.limit)) };
  };
  const page = await withChat({ threads: { tk_a: long } });
  await page.toggle();
  isHeld = true;
  const before = page.asks.length;
  await page.key(page.dock(), "[");
  const asked = page.asks.slice(before).filter((one) => one.includes("/jump"));
  assert.deepEqual(asked, ["GET /jump?from=700&to=previous_failure"]);
  assert.equal(line(page.find(".dbg-step.is-picked")), "Read src/340.mjs Failed, 5 ms");
  assert.equal(page.find(".dbg-step.is-picked").getAttribute("aria-posinset"), "340");
  assert.ok(page.dock().querySelectorAll(".dbg-step.is-waiting").length > 5, "what is around it is on its way");
  letGo();
  await page.pass(100);
  assert.equal(page.dock().querySelectorAll(".dbg-step.is-waiting").length, 0);
  assert.equal(line(page.find(".dbg-step.is-picked")), "Read src/340.mjs Failed, 5 ms");
});

test("playing goes from step to step in the time they took", async () => {
  const page = await withChat();
  await page.toggle();
  for (let presses = 0; presses < 7; presses += 1) await page.press("Step back");
  assert.equal(page.step(), "You");
  await page.key(page.dock(), " ", { wait: 0 });
  const seen = new Set([page.find(".dbg-step.is-picked .dbg-step-about").textContent]);
  for (let passed = 0; passed < 1_100; passed += 20) {
    await page.pass(20);
    seen.add(page.find(".dbg-step.is-picked .dbg-step-about").textContent);
  }
  assert.deepEqual([...seen], ["The total is wrong", "I look at the cart.", "src/cart.mjs", "Now the tests.", "node --test", "", "It is rounded twice."]);
});

const MINUTE = 60_000;
/** A chat with a turn of three minutes and one of ten, seven minutes later. All of it is told roughly, and a part of it as it is. */
function twoTurns() {
  const chat = recorded([
    step(1, "message", "you", [0, 0], { label: "First", turn: 2, parent: null }),
    step(2, "turn", "agent", [0, 3 * MINUTE], { label: "First", parent: 1 }),
    step(3, "tool", "tools", [2 * MINUTE, 3 * MINUTE], { name: "execute_command", label: "node --test", parent: 2, turn: 2, of: "call_2", state: "failed" }),
    step(4, "message", "you", [10 * MINUTE, 10 * MINUTE], { label: "Again", turn: 5, parent: null }),
    step(5, "turn", "agent", [10 * MINUTE, 20 * MINUTE], { label: "Again", parent: 4 }),
    step(6, "request", "models", [10 * MINUTE + 5_000, 20 * MINUTE], { name: MODEL, parent: 5, turn: 5 }),
  ]);
  const window = chat.answers["/window"];
  chat.answers["/window"] = ({ from, until = Infinity }) => {
    const { shown, ...said } = window();
    if (from === undefined) return { ...said, shown: shown.filter(([id]) => id > 3), crowds: [[1, 0, at(0), at(3 * MINUTE), 1, 0, 3 * MINUTE * 1000], [4, 0, at(2 * MINUTE), at(3 * MINUTE), 1, 1, MINUTE * 1000]] };
    return { ...said, shown: shown.filter((slim) => slim[6] <= until && (slim[7] ?? Infinity) >= from) };
  };
  return chat;
}

test("each step of the long chat leads back to its own message", () => {
  const chat = twoTurns();
  // Check the links before asking the server to walk them.
  assert.deepEqual(chat.events.map((event) => event.parent), [null, 1, 2, null, 4, 5]);
  const parents = (id) => chat.answers["/events/"]({}, id).led.map((event) => event.id);
  assert.deepEqual(parents(3), [2, 1]);
  assert.deepEqual(parents(6), [5, 4]);
});

test("a place before the last turn is that of the step before it, also when that is not in the part that is looked at", async () => {
  const page = await withChat({ threads: { tk_a: twoTurns() } });
  await page.toggle();
  assert.equal(page.step(), "Claude Sonnet 5.6");
  // From the end it plays the part in sight again, which begins a little before the turn.
  await page.press("Latest");
  await page.press("Play");
  assert.equal(line(page.find(".dbg-step.is-picked")), "Ran node --test Failed, 1 min");
  await page.pass(20_000);
  assert.equal(page.step(), "Claude Sonnet 5.6");
});

test("when a key goes out of sight, what is there is asked for together with the step", async () => {
  const page = await withChat({ threads: { tk_a: twoTurns() } });
  await page.toggle();
  page.asks.length = 0;
  let askedBefore = null;
  page.page.Element.prototype.scrollIntoView = function () { askedBefore ??= [...page.asks]; };
  await page.key(page.dock(), "[");
  assert.equal(page.step(), "Ran");
  const [jump, ...others] = page.asks;
  assert.equal(jump, "GET /jump?from=6&to=previous_failure");
  assert.deepEqual(others.map((one) => one.replace(/\?.*/, "")).sort(), ["GET /events/3", "GET /trail/3", "GET /window"]);
  assert.deepEqual(askedBefore, page.asks, "all of it is on its way before the chat moves");
});

test("of a long chat its last turn is in sight first, also when it has too many turns to tell them one by one", async () => {
  // After its end the chat was shortened, which is in no turn.
  const shortened = step(7, "cut", "agent", [20 * MINUTE + 1_000, 20 * MINUTE + 1_000], { turn: null, parent: null });
  for (const [isTold, more] of [[true, []], [false, []], [true, [shortened]]]) {
    const chat = twoTurns();
    chat.events.push(...more);
    const window = chat.answers["/window"];
    chat.answers["/window"] = (query) => {
      const said = window(query);
      if (isTold || query.from !== undefined) return said;
      return { ...said, shown: [], crowds: [[1, 0, at(0), at(20 * MINUTE), 2, 0, 13 * MINUTE * 1000]] };
    };
    const page = await withChat({ threads: { tk_a: chat } });
    await page.toggle();
    const [part] = page.asks.filter((one) => one.startsWith("GET /window?from="));
    const from = (Number(part.match(/from=(\d+)/)[1]) - at(0)) / 1000 / MINUTE;
    // With half as much more before it.
    assert.ok(from > 4.5 && from < 5, `the part that is asked for begins after ${from} minutes`);
  }
});

test("of a short chat all is in sight first", async () => {
  const again = [
    step(9, "message", "you", [MINUTE, MINUTE], { name: "normal", label: "And now?", turn: 10, parent: null }), step(10, "turn", "agent", [MINUTE, MINUTE + 900], { label: "And now?", parent: 9 }),
    step(11, "request", "models", [MINUTE + 10, MINUTE + 900], { name: MODEL, turn: 10, parent: 10 }),
  ];
  const page = await withChat({ threads: { tk_a: recorded([...STEPS, ...again]) } });
  await page.toggle();
  await page.press("Latest");
  await page.press("Play");
  const played = Number(page.find(".dbg-step.is-picked").id.slice("dbg-step-".length));
  assert.ok(played < 4, `from the end it plays what is in sight, and that begins at step ${played}`);
});

test("a long chat that runs stays in sight, however long its last step takes", async () => {
  const chat = twoTurns();
  for (const event of chat.events.slice(4)) Object.assign(event, { end: null, state: "open" });
  chat.isOpen = true;
  const page = await withChat({ threads: { tk_a: chat } });
  await page.toggle();
  const clock = page.of("Date");
  const then = clock.now;
  clock.now = () => then() + 4 * MINUTE;
  await page.pass(2_000);
  await page.press("Play");
  assert.equal(page.find(".dbg-step.is-picked").id, "dbg-step-6", "what is in sight begins in that step now");
});

test("its keys do not answer a question of the agent", async () => {
  const page = await withChat();
  page.line.keep(system("ask", { id: "q1", question: { kind: "approval", title: "Run it?", options: [], allow_other: false } }));
  await page.pass(50);
  await page.toggle();
  const sent = page.line.got.length;
  for (const key of ["y", "n", "1", "2"]) await page.key(page.document.activeElement, key);
  assert.equal(page.line.got.length, sent);
  assert.ok(!page.$("question-panel")?.hidden, "the question is still open");
});

test("a step finds its row in the chat, and a row its step", async () => {
  const page = await withChat();
  await page.toggle();
  assert.deepEqual(page.marked(), [], "opening it does not move the chat");
  await page.key(page.dock(), "[");
  assert.equal(page.marked().length, 1);
  assert.match(page.marked()[0], /node --test/);
  await page.press("Step back");
  assert.match(page.marked()[0], /Now the tests/);

  const row = page.rows().find((one) => /cart\.mjs/.test(one.textContent) && one.classList.contains("tool")) ?? page.of("toolRowMap").get("call_1").row;
  row.click();
  await page.pass(200);
  assert.equal(page.step(), "Read");
  await page.toggle();
  assert.deepEqual(page.marked(), [], "nothing stays marked");
});

test("of calls with one id, the row in the chat is the last one of the chat's own agent", async () => {
  const again = (id, more) => step(id, "tool", "tools", [900 + id, 910 + id], { name: "read_file", label: "src/cart.mjs", parent: 8, turn: 2, of: "call_1", ...more });
  const events = [...STEPS, again(9), again(10, { by: 1, lane: "helpers" })];
  const long = recorded(events);
  const window = long.answers["/window"];
  // Of a long chat, only a part is told one by one.
  long.answers["/window"] = () => ({ ...window(), shown: window().shown.slice(0, STEPS.length), crowds: [[4, 0, at(905), at(925), 2, 0, 20_000]] });
  long.answers["/find"] = ({ of }) => events.find((event) => event.id === 9 && event.of === of) ?? null;
  for (const chat of [recorded(events), long]) {
    const page = await withChat({ threads: { tk_a: chat } });
    await page.toggle();
    page.of("toolRowMap").get("call_1").row.click();
    await page.pass(200);
    assert.equal(page.find(".dbg-step.is-picked").id, "dbg-step-9");
  }
});

test("a chat that goes on is followed until somebody looks at a step", async () => {
  const chat = recorded(STEPS.slice(0, 5).map((event) => (event.id === 2 || event.id === 5 ? { ...event, end: null, state: "open" } : event)));
  chat.isOpen = true;
  const page = await withChat({ threads: { tk_a: chat } });
  await page.toggle();
  assert.equal(page.find(".dbg-live").textContent, "Live");
  assert.equal(page.find(".dbg-live").getAttribute("aria-pressed"), "true");
  chat.goesOn(STEPS[4], { ...STEPS[5], end: null, state: "open" });
  await page.pass(200);
  assert.equal(page.step(), "Running");

  await page.press("Step back");
  assert.equal(page.step(), "Claude Sonnet 5.6");
  assert.equal(page.find(".dbg-live").textContent, "Go live");
  chat.goesOn(STEPS[5], STEPS[6]);
  await page.pass(200);
  assert.equal(page.step(), "Claude Sonnet 5.6", "it stays where the person is");
  assert.equal(page.steps().length, 7);

  await page.key(page.dock(), "l");
  assert.equal(page.step(), "Ran in the sandbox");
  chat.goesOn({ ...step(9, "request", "models", [700, null], { state: "open" }), id: 8, start: at(700) });
  await page.pass(200);
  assert.equal(page.steps().length, 8);
  assert.match(page.find(".dbg-step.is-picked").textContent, /so far|ms|s$/);
});

test("a chat that begins while the debugger is open is followed, and leaves its room to the chat before that", async () => {
  const chat = recorded([]);
  const page = await withChat({ threads: { tk_a: chat } });
  await page.toggle();
  assert.match(page.find(".dbg-state").textContent, /Nothing has happened yet/);
  assert.equal(page.dock().style.height, "", "only as high as what it says");
  chat.isOpen = true;
  chat.goesOn(STEPS[0], { ...STEPS[1], end: null, state: "open" });
  await page.pass(200);
  assert.match(page.dock().style.height, /^\d+px$/);
  assert.equal(page.find(".dbg-live").textContent, "Live");
  chat.goesOn({ ...STEPS[2], end: null, state: "open" });
  await page.pass(200);
  assert.equal(page.step(), "Claude Sonnet 5.6");
});

test("the next turn is followed as long as nobody looked at a step of their own choice", async () => {
  const next = step(9, "turn", "agent", [2000, null], { state: "open", parent: null });
  for (const isChosen of [false, true]) {
    const chat = recorded();
    const page = await withChat({ threads: { tk_a: chat } });
    await page.toggle();
    if (isChosen) await page.press("Step back");
    const before = page.step();
    chat.isOpen = true;
    chat.goesOn(next);
    await page.pass(200);
    assert.equal(page.find(".dbg-live").textContent, isChosen ? "Go live" : "Live");
    assert.equal(page.step() === before, isChosen);
  }
});

test("a chat that is not saved says so, and one that could not be read can be asked for again", async () => {
  const unsaved = await withChat({ take: null });
  await unsaved.toggle();
  assert.match(unsaved.find(".dbg-state").textContent, /Nothing to look at yet/);
  assert.equal(unsaved.find(".dbg-body").hidden, true);
  await unsaved.toggle();
  assert.equal(unsaved.dock(), null);

  const chat = recorded();
  chat.refuses = { status: 500, said: { error: "index_failed", message: "The disk is full." } };
  const page = await withChat({ threads: { tk_a: chat } });
  await page.toggle();
  assert.match(page.find(".dbg-state").textContent, /This could not be read.*The disk is full/);
  chat.refuses = null;
  await page.press("Try again");
  assert.equal(page.steps().length, 8);
});

test("a draft stays as it is, with the words that are marked in it", async () => {
  const page = await withChat();
  page.type("half a correction");
  page.$("prompt").setSelectionRange(5, 6);
  await page.toggle();
  await page.key(page.dock(), "[");
  await page.key(page.dock(), " ");
  await page.pass(300);
  await page.key(page.dock(), "Escape");
  const box = page.$("prompt");
  assert.equal(page.document.activeElement, box);
  assert.deepEqual([box.value, box.selectionStart, box.selectionEnd], ["half a correction", 5, 6]);
});

test("each chat has its own place in the debugger", async () => {
  const other = recorded([{ ...STEPS[0], label: "How do I run it?", of: "msg_9" }]);
  const page = await withChat({ threads: { tk_a: recorded(), tk_b: other } });
  await page.toggle();
  await page.key(page.dock(), "[");
  assert.equal(page.step(), "Ran");

  page.$("rail-new-chat-btn").click();
  await page.pass(200);
  assert.match(page.find(".dbg-state").textContent, /Nothing to look at yet/);
  assert.equal(page.threads.tk_a.streams.at(-1).isClosed, true, "only the chat on the screen is followed");
  const b = page.lines.at(-1);
  b.open({ chat: "chat-1", take_id: "tk_b" }, { type: "dashboard", subtype: "caught_up", working: false });
  await page.pass(300);
  assert.deepEqual(page.steps(), ["You How do I run it?"]);

  const entry = page.list().find((one) => one.textContent.includes("The total is wrong"));
  entry.click();
  await page.pass(300);
  assert.equal(page.step(), "Ran");
  assert.equal(page.steps().length, 8);
});

test("the steps of a helper stand below it and say whose they are", async () => {
  const mine = { by: 1, turn: 2 };
  const events = [
    ...STEPS.slice(0, 6), step(7, "helper", "helpers", [420, 590], { ...mine, name: "code", label: "Check the tax", parent: 6 }),
    step(8, "request", "models", [430, 500], { ...mine, name: MODEL, label: "I read it.", parent: 7 }), step(9, "tool", "tools", [510, 520], { ...mine, name: "read_file", label: "src/tax.mjs", parent: 8 }),
  ];
  const page = await withChat({ threads: { tk_a: recorded(events) } });
  await page.toggle();
  assert.deepEqual(page.steps().slice(6), ["Helper 1 Check the tax 170 ms", "Claude Sonnet 5.6 I read it. Helper 1, 70 ms", "Read src/tax.mjs Helper 1, 10 ms"]);
  const depths = page.dock().querySelectorAll(".dbg-step").slice(5, 9).map((row) => Number(/depth-(\d)/.exec(row.className)[1]));
  assert.deepEqual(depths, [2, 3, 4, 5]);
});

test("search and filter narrow the list, and say how many are left", async () => {
  const page = await withChat();
  await page.toggle();
  const search = page.find(".dbg-search");
  search.value = "cart";
  search.dispatchEvent(new Event("input", { bubbles: true }));
  await page.pass(400);
  assert.deepEqual(page.steps(), ["Claude Sonnet 5.6 I look at the cart. 190 ms", "Read src/cart.mjs 20 ms"]);
  assert.equal(page.find(".dbg-count").textContent, "2 steps");
  await page.key(search, "Escape");
  await page.pass(300);
  assert.equal(page.steps().length, 8);

  await page.press("Filter");
  const failed = page.dock().querySelectorAll(".dbg-filter-menu label").find((one) => one.textContent.startsWith("Failed"));
  failed.querySelector("input").checked = true;
  failed.querySelector("input").dispatchEvent(new Event("change", { bubbles: true }));
  await page.pass(300);
  assert.deepEqual(page.steps(), ["Ran node --test Failed, 190 ms", "Ran in the sandbox Failed, 170 ms"]);
});

test("the filter names the helpers in the order in which they began, each with all that it was told", async () => {
  const chat = recorded();
  // The server gives the last ones first.
  chat.helpers = [2, 1].map((by) => ({ by, event: by + 3, kind: "code", label: `Read src/cart.mjs and say ${"very ".repeat(20)}much about it, ${by}`, state: "done" }));
  const page = await withChat({ threads: { tk_a: chat } });
  await page.toggle();
  await page.press("Filter");
  const names = page.dock().querySelectorAll(".dbg-filter-menu label").map((one) => one.title).filter(Boolean);
  assert.deepEqual(names, [1, 2].map((by) => `Helper ${by}: Read src/cart.mjs and say ${"very ".repeat(20)}much about it, ${by}`));
});

test("a list that was hidden shows the step at hand once it is seen again", async () => {
  const many = Array.from({ length: 60 }, (_, at) => step(at + 1, "tool", "tools", [at * 10, at * 10 + 5], { name: "read_file", label: `src/${at + 1}.mjs`, parent: null, of: `call_${at + 1}` }));
  const page = await withChat({ threads: { tk_a: recorded(many) } });
  await page.toggle();
  const box = page.find(".dbg-rows");
  const isInSight = () => box.scrollTop <= 59 * 26 && box.scrollTop + 260 >= 60 * 26;
  assert.ok(isInSight(), "it opens at the last step");
  // A browser forgets where something was that has no room.
  page.sized(box, 0);
  box.scrollTop = 0;
  page.sized(box, 260);
  assert.ok(isInSight());
  assert.ok(page.steps().some((one) => one.includes("src/60.mjs")), "its rows are drawn");
  // More room alone does not move it.
  box.scrollTop = 0;
  page.sized(box, 300);
  assert.equal(box.scrollTop, 0);
});

test("the chat below has half of the height, and some of it however far the debugger is drawn", async () => {
  const page = await withChat();
  await page.toggle();
  const dock = page.dock();
  page.page.innerHeight = 2000;
  const height = async (column) => {
    dock.parentElement.clientHeight = column;
    await page.press("Show only the timeline");
    await page.press("Show the steps");
    return Number.parseInt(dock.style.height, 10);
  };
  assert.equal(await height(852), 426);
  assert.equal(await height(1600), 680, "more than that is of no use to it");
  assert.equal(await height(400), 260, "it can still be used in a low window");
  dock.parentElement.clientHeight = 852;
  const grip = dock.querySelector(".dbg-grip");
  for (let press = 0; press < 40; press += 1) {
    dock.offsetHeight = Number.parseInt(dock.style.height, 10);
    await page.key(grip, "ArrowDown", { wait: 0 });
  }
  assert.equal(Number.parseInt(dock.style.height, 10), 852 - 260, "the message box and a few lines stay");
});

test("in a low window the timeline leaves enough of the details to be read", async () => {
  const page = await withChat();
  await page.toggle();
  const dock = page.dock();
  const set = {};
  dock.style.setProperty = (name, value) => { set[name] = value; };
  /** The part of the timeline when the chat has this height. */
  const share = async (height) => {
    dock.parentElement.clientHeight = height;
    await page.press("Show only the timeline");
    await page.press("Show the steps");
    return set["--dbg-lanes"];
  };
  assert.equal(await share(800), "46.0%");
  assert.equal(await share(570), "32.4%", "165 of 244 pixels are for what is below it");
});

test("the keys of the debugger go on after something in the details was pressed that is not there any more", async () => {
  const page = await withChat();
  await page.toggle();
  const button = page.dock().querySelectorAll(".dbg-chain button").at(-1);
  const name = words(button);
  button.focus();
  button.click();
  await page.pass(200);
  assert.ok(!button.isConnected, "another step has other details");
  page.changed(page.dock());
  assert.ok(page.dock().contains(page.document.activeElement));
  const before = page.step();
  assert.ok(before.startsWith(name));
  await page.key(page.document.activeElement, "ArrowRight");
  assert.notEqual(page.step(), before);
});

test("what is drawn anew has the keys again, and nobody is given them who has them elsewhere", async () => {
  const page = await withChat();
  await page.toggle();
  const button = () => page.dock().querySelectorAll("button").find((one) => words(one) === "Go back…");
  const first = button();
  first.focus();
  const again = first.cloneNode(true);
  first.replaceWith(again);
  page.changed(page.dock());
  assert.ok(page.document.activeElement === again);
  again.replaceWith(first);
  page.$("prompt").focus();
  page.changed(page.dock());
  assert.ok(page.document.activeElement === page.$("prompt"));
  // Somebody pressed a place of the page that takes no keys. They did not mean the debugger any more.
  first.focus();
  first.blur();
  await page.settle();
  first.replaceWith(again);
  page.changed(page.dock());
  assert.ok(page.document.activeElement === page.document.body);
});
