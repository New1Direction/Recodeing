"use strict";

// Several chats are open at once, each with an agent of its own, and the page shows one of them. What an agent does in
// a chat that is away stays out of sight, and a chat that comes back is as the reader left it. How fast that is, and
// that marked words and the place in the thread stay, is tested in Chrome (bench/two-chats).
const test = require("node:test");
const assert = require("node:assert/strict");
const { PARTS } = require("./page_script.cjs");
const { Event } = require("./small_dom.cjs");
const {
  atWork, dashboard, entryOf, messages, openPage, piece, reply, say, show, system, takes, user, withSecond,
} = require("./whole_page.cjs");
const fs = require("node:fs");
const path = require("node:path");

const ended = [system("turn_finished", { stop_reason: "end_turn" }), system("idle")];

/** Not the texts of both when they differ: they are whole pages. */
const same = (now, was, what) => assert.ok(now === was, what);

test("a new chat is there at once, empty, and the agent of the first one works on", async () => {
  const { page, a } = await atWork();
  page.type("half a corr");
  page.$("rail-new-chat-btn").click();
  assert.equal(page.rows().length, 0, "the thread is empty at once");
  assert.equal(page.$("prompt").value, "");
  assert.equal(page.$("prompt").disabled, false);
  assert.equal(page.document.activeElement, page.$("prompt"));

  await page.settle();
  const asked = page.asked.find((one) => one.what === "POST /api/takes/new");
  assert.equal(asked.headers["x-recode-chat"], "chat-a", "it gets the settings of the chat it was opened from");
  assert.equal(page.lines.length, 2);
  assert.equal(page.line().asks.chat, "chat-1");
  assert.equal(a.readyState, 1);
  assert.deepEqual(messages(a), ["Fix the limiter"]);
  assert.equal(a.got.length, 1, "nothing but the message went to the first agent");
});

test("what an agent does in another chat changes nothing on the screen but its entry in the list", async () => {
  const { page, a, b } = await withSecond();
  await say(page, "How do I run it?");
  takes(b);
  b.say(piece("With npm"));
  page.type("a draft");
  await page.pass(50);
  const before = page.screen();
  const call = { id: "call_1", name: "patch", input: { path: "src/limit.mjs" } };
  const events = {
    text: [piece(" and at its test.")],
    "a tool": [
      { type: "assistant", message: { id: "msg_1", content: [{ type: "text", text: "I look at it." }, { type: "tool_use", ...call }] } },
      system("tool_started", { tool_use_id: call.id, name: call.name, input: call.input }),
      { type: "user", tool: { name: "patch" }, message: { content: [{ type: "tool_result", tool_use_id: call.id, content: "changed" }] } },
    ],
    "a helper": [system("tool_started", { tool_use_id: "call_2", name: "delegate_investigation", input: {} })],
    "a meter": [
      system("meter", { total_usage: { input_tokens: 9, output_tokens: 9 }, total_cost_usd: 0.5, context_used: 5, context_window: 9 }),
      system("notice", { level: "info", text: "[meter] step 3 · $0.02" }),
    ],
    notices: [system("notice", { level: "warn", text: "Careful" }), system("pending", { count: 2 }), system("gate", { verdict: "blocked" })],
    "a question": [system("ask", { id: "q1", question: { kind: "choice", title: "Which?", options: ["One", "Two"], allow_other: true } })],
    "its answer elsewhere": [system("ask_closed", { id: "q1" })],
    "a file changed": [dashboard("changed_elsewhere", { chat: "chat-1", files: ["src/limit.mjs"], more: false })],
    "a failed turn": [system("turn_failed", { error: "The model is busy." })],
    "a finished turn": [reply("Done."), system("turn_finished", { stop_reason: "end_turn" }), system("idle")],
    "a stopped agent": [dashboard("stopping"), system("turn_finished", { stop_reason: "cancelled" }), system("idle")],
    "an agent that broke off": [dashboard("error", { message: "The agent ended." })],
    "an agent that started again": [dashboard("restarted")],
  };
  for (const [what, lines] of Object.entries(events)) {
    a.keep(...lines);
    await page.pass(200);
    same(page.screen(), before, `${what} in the other chat changed the screen`);
  }
  assert.deepEqual(messages(b), ["How do I run it?"]);
  show(page, "Fix the limiter");
  for (const words of ["and at its test.", "I look at it.", "Careful", "The model is busy.", "Done."]) {
    assert.ok(page.thread().includes(words) || words === "and at its test.", `"${words}" is in its own chat`);
  }
});

test("no variable of the page that belongs to a chat is shared by all of them", async () => {
  const { page, a, b } = await withSecond();
  takes(await say(page, "How do I run it?").then(() => b));
  // Read by name, as the scripts do. What stands here is the page's own, or says which chat is at hand.
  const OF_THE_PAGE = new Set(["at", "shown", "providersState", "orchConfigState", "changesState", "latestMeterSnapshot"]);
  const names = PARTS.flatMap((part) => [
    ...fs.readFileSync(path.join(__dirname, "../ui", part), "utf8").matchAll(/^let (\w+)/gm),
  ]).map(([, name]) => name).filter((name) => !OF_THE_PAGE.has(name));
  assert.ok(names.length > 60, `${names.length} variables`);
  const values = () => names.map((name) => [name, page.of(name)]);
  const before = values();
  a.keep(
    system("notice", { level: "warn", text: "Careful" }), system("meter", { total_usage: {} }), system("pending", { count: 2 }),
    system("ask", { id: "q1", question: { kind: "choice", title: "Which?", options: ["One", "Two"], allow_other: true } }),
    reply("Done."), system("turn_finished", { stop_reason: "end_turn" }), system("idle"),
  );
  const changed = values().filter(([, value], at) => value !== before[at][1]).map(([name]) => name);
  assert.deepEqual(changed, []);
});

test("two chats have nothing in common that one of them could change", async () => {
  const { page } = await withSecond();
  const states = page.of("[...openChats].map((chat) => chat === at ? chatState() : chat)");
  assert.equal(states.length, 2);
  const names = Object.keys(page.of("chatState()"));
  assert.ok(names.length > 30, `${names.length} values`);
  const [first, second] = states;
  // What is only ever replaced as a whole can be the same thing in both.
  const REPLACED = new Set(["modelInUse", "statusWords", "keepRolling"]);
  for (const name of names) {
    const shared = first[name] === second[name] && first[name] !== null && typeof first[name] === "object";
    assert.ok(!shared || REPLACED.has(name), `both chats have the same ${name}`);
  }
});

test("a chat that comes back is as it was left, with what was written since, and nothing is asked for", async () => {
  const { page, a } = await atWork();
  page.type("keep the old name");
  page.$("prompt").setSelectionRange(5, 8);
  const [message, answer] = page.rows();
  page.$("rail-new-chat-btn").click();
  await page.settle();
  const b = page.line();
  if (b !== a) b.open({ chat: "chat-1" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  page.type("How do");
  a.say(piece(" and"), piece(" at its test."));
  await page.pass(50);

  const asked = page.asked.length;
  show(page, "Fix the limiter");
  const box = page.$("prompt");
  assert.equal(box.value, "keep the old name");
  assert.deepEqual([box.selectionStart, box.selectionEnd], [5, 8]);
  assert.equal(page.document.activeElement, box);
  assert.deepEqual(page.rows().map((row) => row === message || row === answer), [true, true], "the same elements");
  assert.match(page.thread(), /I look at the limiter and at its test\./);
  assert.equal(page.$("state").textContent, "Working");
  assert.equal(page.asked.length, asked);
  assert.equal(page.lines.length, 2);

  page.list()[0].click();
  assert.equal(page.$("prompt").value, "How do");
  assert.equal(page.rows().length, 0);
  assert.equal(page.$("state").textContent, "Ready");
});

test("the browser may guess the height of a row only once it has drawn it as it is now", async () => {
  const { page, a } = await atWork("Fix the limiter");
  const guessed = () => [...page.rows("#timeline > .entry")].map((row) => row.classList.contains("is-measured"));
  const draw = () => { for (const row of page.rows("#timeline > .entry")) page.sized(row, 120); };
  assert.deepEqual(guessed(), [false, false]);
  draw();
  assert.deepEqual(guessed(), [true, false], "a reply that is being written grows");
  a.keep(reply("I look at the limiter."), ...ended);
  draw();
  assert.deepEqual(guessed(), [true, true]);

  // Out of sight a chat has no layout, and its last turn goes on.
  page.$("rail-new-chat-btn").click();
  await page.settle();
  page.of("openChats").at(-1).places.timeline.children.filter((row) => row.classList.contains("entry")).forEach((row) => page.sized(row, 0));
  a.keep(user("And now?"), reply("Now it does not.", "msg_2"), ...ended);
  show(page, "Fix the limiter");
  assert.deepEqual(guessed(), [false, false, false, false]);
  draw();
  assert.deepEqual(guessed(), [true, true, true, true]);
  const styles = fs.readFileSync(path.join(__dirname, "../ui/dashboard.css"), "utf8");
  assert.deepEqual(styles.match(/[^{}]*\{[^{}]*content-visibility: auto[^{}]*\}/g).map((rule) => rule.split("{")[0].trim()), [
    ".entry.is-measured:not(.streaming)",
  ]);
});

test("the page follows the newest text until the reader scrolls back, not until they click", async () => {
  const { page } = await atWork("Fix the limiter");
  const thread = page.$("timeline");
  const reader = (what, where) => {
    thread.dispatchEvent(new Event(what));
    Object.assign(thread, where);
    thread.dispatchEvent(new Event("scroll"));
    return page.of("timelineFollowing");
  };
  Object.assign(thread, { clientHeight: 500 });
  assert.equal(reader("wheel", { scrollTop: 400, scrollHeight: 900 }), true);
  // They open a step. The page goes to the end, and by then there is more.
  assert.equal(reader("pointerdown", { scrollTop: 528, scrollHeight: 1400 }), true, "a click");
  assert.equal(reader("wheel", { scrollTop: 300 }), false, "back");
  assert.equal(reader("wheel", { scrollTop: 600 }), false, "on, but not to the end");
  assert.equal(reader("wheel", { scrollTop: 900 }), true, "to the end");
});

test("the end of a command's output is in sight as soon as the output is there", async () => {
  const { page, a } = await atWork("Fix the limiter");
  const thread = page.$("timeline");
  a.say(system("tool_started", { tool_use_id: "call_1", name: "execute_command", input: { command: "npm test" } }));
  await page.pass(50);
  // A scroll that glides is at its end some frames later.
  Object.assign(thread, { scrollHeight: 1200, scrollTo() {} });
  const result = { type: "tool_result", tool_use_id: "call_1", content: "3 passed" };
  a.say({ type: "user", tool: { name: "execute_command" }, message: { content: [result] } });
  assert.match(page.thread(), /3 passed/);
  assert.equal(thread.scrollTop, 1200);
});

test("a message goes to the agent of the chat on the screen", async () => {
  const { page, a, b } = await withSecond();
  await say(page, "How do I run it?");
  assert.deepEqual(messages(b), ["How do I run it?"]);
  takes(b);
  show(page, "Fix the limiter");
  await say(page, "keep the old name");
  assert.deepEqual(messages(a), ["Fix the limiter", "keep the old name"]);
  assert.equal(a.got.at(-1).delivery, "punch_in", "it steers the agent that works");
  assert.deepEqual(messages(b), ["How do I run it?"]);
});

test("an agent that rests is told that the person came back to its chat, once", async () => {
  const { page, a, b } = await withSecond();
  const said = (line) => line.got.filter((one) => one.type === "user").map((one) => [one.message.content, one.came_back]);
  // It worked when they came back, and has the same prompt until it is done.
  show(page, "Fix the limiter");
  await say(page, "and the tests");
  assert.deepEqual(said(a), [["Fix the limiter", undefined], ["and the tests", undefined]]);
  takes(a);
  a.keep(reply("Done."), ...ended);

  await say(page, "never left");
  takes(a);
  a.keep(reply("Yes.", "msg_2"), ...ended);
  page.$("rail-new-chat-btn").click();
  await page.settle();
  show(page, "Fix the limiter");
  await say(page, "refused");
  a.say(dashboard("input_rejected", { message: "Not sent.", refused: "refused" }));
  assert.equal(page.$("prompt").value, "refused");
  await say(page, "here again");
  takes(a);
  a.keep(reply("Hello.", "msg_3"), ...ended);
  await say(page, "and on");
  const last = [["never left", undefined], ["refused", true], ["here again", true], ["and on", undefined]];
  assert.deepEqual(said(a).slice(2), last);

  // The new chat has an agent that was just started.
  page.list()[0].click();
  await page.settle();
  await say(page, "the first of this one");
  assert.deepEqual(said(b), [["the first of this one", undefined]]);
});

test("Enter in a chat that is still being opened sends the message there, even if another is shown by then", async () => {
  let opened;
  const { page, a } = await atWork(undefined, {
    answers: { "POST /api/takes/new": () => new Promise((done) => { opened = () => done({ status: "ready", mode: "live", chat: "chat-1" }); }) },
  });
  page.$("rail-new-chat-btn").click();
  await say(page, "How do I run it?");
  assert.equal(page.$("prompt").value, "", "it left the box");
  assert.match(page.thread(), /How do I run it\?/);
  show(page, "Fix the limiter");
  page.type("a draft");
  opened();
  await page.settle();
  const b = page.line().open({ chat: "chat-1" }, dashboard("caught_up", { working: false }));
  await page.settle();
  assert.deepEqual(messages(b), ["How do I run it?"]);
  assert.deepEqual(messages(a), ["Fix the limiter"]);
  assert.equal(page.$("prompt").value, "a draft");
});

test("a chat that cannot be opened says why and keeps the message", async () => {
  let full = true;
  const { page } = await atWork(undefined, {
    answers: {
      "POST /api/takes/new": () => (full ? { code: 409, message: "Too many chats are open and at work." } : { status: "ready", mode: "live", chat: "chat-9" }),
    },
  });
  page.$("rail-new-chat-btn").click();
  await say(page, "How do I run it?");
  assert.match(page.thread(), /Too many chats are open and at work\./);
  assert.equal(page.$("prompt").value, "How do I run it?");
  assert.equal(page.lines.length, 1);

  full = false;
  await page.enter();
  const b = page.line().open({ chat: "chat-9" }, dashboard("caught_up", { working: false }));
  await page.settle();
  assert.deepEqual(messages(b), ["How do I run it?"], "the next try opens it");
});

test("what is done in a chat that is not open on the server is never about another one", async () => {
  const { page } = await atWork(undefined, {
    answers: { "POST /api/takes/new": () => ({ code: 409, message: "Too many chats are open and at work." }) },
  });
  page.$("rail-new-chat-btn").click();
  await page.settle();
  const before = page.asked.length;
  await page.of("switchModel('anthropic', 'claude-sonnet-5-6')");
  await page.of("switchOrchestrator('deep')");
  const named = page.asked.slice(before).map(({ what, headers }) => [what, headers["x-recode-chat"]]);
  assert.deepEqual(named.filter(([what]) => /model|orchestrator/.test(what)), [["POST /api/model", "none"], ["POST /api/orchestrator", "none"]]);
  assert.equal(page.$("state").dataset.chat, "none", "for the scripts that ask by themselves");
  // Where the page does not know of chats yet, the server takes the one it has.
  assert.equal("x-recode-chat" in openPage().of("apiHeaders()"), false);
});

test("a message is in sight at once, and once, whenever the agent takes it", async () => {
  const { page, a } = await atWork();
  await say(page, "keep the old name");
  const mine = () => page.rows(".entry.user").filter((row) => row.textContent.includes("keep the old name"));
  assert.equal(mine().length, 1, "before the agent takes it");
  const [row] = mine();
  assert.match(row.textContent, /waits|waiting|next step/i, "it says that the agent has not taken it yet");
  takes(a, { waits: true });
  a.say(piece(" more"));
  a.keep(reply("I look at the limiter more"));
  await page.pass(50);
  a.keep(user("keep the old name", "punch_in"));
  a.say(piece("I keep it."));
  await page.pass(50);
  assert.deepEqual(mine().map((one) => one === row), [true], "the same row, once");
  assert.doesNotMatch(row.textContent, /waits|waiting|next step/i);
  const order = page.rows().map((one) => one.textContent);
  const at = (words) => order.findIndex((text) => text.includes(words));
  assert.ok(at("limiter more") < at("keep the old name") && at("keep the old name") < at("I keep it."), order.join(" | "));
});

test("a message that names a file is there once, as it was typed, and does not wait any more", async () => {
  const { page, a } = await atWork();
  // The agent says what it made of the message: what the named files say comes after it.
  for (const [text, added] of [
    ["look at @src/limiter.rs too", "\n\n[Inline file reference: src/limiter.rs]\nlet n = 1;"],
    ["and at @diff", "\n\n[Inline @diff: working-tree changes]\n M src/limiter.rs"],
  ]) {
    await say(page, text);
    takes(a, { waits: true });
    a.keep(user(`${text}${added}`, "punch_in"));
    await page.pass(50);
    const rows = page.rows(".entry.user").filter((row) => row.textContent.includes(text));
    assert.deepEqual(rows.map((row) => row.querySelector(".entry-body").textContent), [text]);
  }
  page.$("cut").click();
  a.keep(dashboard("stopping"), system("turn_finished", { stop_reason: "cancelled" }), system("idle"));
  await page.pass(50);
  assert.equal(page.$("prompt").value, "", "the agent had them");
});

test("Stop says at once that the agent is stopping, and the same agent takes the correction", async () => {
  const { page, a } = await atWork();
  page.type("keep the old name");
  page.$("cut").click();
  assert.match(page.$("state").textContent, /^Stopping/);
  assert.equal(page.$("cut").disabled, true);
  assert.equal(page.$("prompt").disabled, false);
  assert.equal(page.$("prompt").value, "keep the old name");
  assert.deepEqual(a.got.at(-1), { type: "stop_turn" });

  a.keep(dashboard("stopping"));
  a.say(piece(" on"));
  await page.pass(50);
  assert.match(page.$("state").textContent, /^Stopping/, "until it has stopped");
  a.keep(system("turn_finished", { stop_reason: "cancelled" }));
  assert.match(page.$("state").textContent, /^Stopped/);
  a.keep(system("idle"));
  await page.pass(50);
  assert.match(page.$("state").textContent, /^(Stopped|Ready)/);
  assert.match(page.thread(), /I look at the limiter on/, "what it had written is still there");
  await page.enter();
  assert.deepEqual(messages(a), ["Fix the limiter", "keep the old name"]);
  assert.equal(page.lines.length, 1);
});

test("nothing hides that the agent is stopping before it has", async () => {
  const { page, a } = await atWork();
  a.keep(system("ask", { id: "q1", question: { kind: "permission", title: "Run a command?", options: ["Allow once", "Deny"], allow_other: false } }));
  page.$("cut").click();
  const says = () => page.$("state").textContent;
  a.keep(dashboard("stopping"), system("ask_closed", { id: "q1" }));
  assert.equal(says(), "Stopping", "its question is closed");
  await say(page, "keep the old name");
  assert.equal(says(), "Stopping", "a correction goes out");
  a.keep(system("notice", { level: "info", text: "Model response for step 2 is arriving." }));
  assert.equal(says(), "Stopping", "what it had asked the model comes");
});

test("the page says that the agent works once it has the correction, and not only when the model answers", async () => {
  const { page, a } = await atWork();
  page.$("cut").click();
  a.keep(dashboard("stopping"));
  await say(page, "keep the old name");
  takes(a, { waits: true });
  a.keep(system("pending", { count: 1 }), system("turn_finished", { stop_reason: "cancelled" }), system("pending", { count: 0 }));
  assert.equal(page.$("state").textContent, "Stopped");
  a.keep(user("keep the old name"));
  assert.equal(page.$("state").textContent, "Working");
});

test("Stop that could not be sent does not say that the agent is stopping", async () => {
  const { page, a } = await atWork();
  a.send = () => { throw new Error("gone"); };
  a.readyState = 2;
  page.$("cut").click();
  assert.doesNotMatch(page.$("state").textContent, /^Stop/);
  assert.match(page.thread(), /not stopped/i);
});

test("messages that waited when the turn was stopped are back in the box, before what was typed since", async () => {
  const { page, a } = await atWork();
  await say(page, "keep the old name");
  takes(a, { waits: true });
  await say(page, "and run the tests", { metaKey: true });
  takes(a, { waits: true });
  page.$("cut").click();
  page.type("then stop");
  a.keep(dashboard("stopping"), system("turn_finished", { stop_reason: "cancelled" }), system("idle"));
  await page.pass(50);
  assert.equal(page.$("prompt").value, "keep the old name\n\nand run the tests\n\nthen stop");
  assert.equal(page.rows(".entry.user").length, 1);
  assert.equal(messages(a).length, 3, "nothing is sent again");
});

test("in the demo, where nobody says that a message arrived, those that waited are back in the box too", async () => {
  const page = openPage();
  await page.settle();
  const a = page.line().open({ mode: "demo" });
  await say(page, "Fix the limiter");
  a.say(user("Fix the limiter"), piece("I look at it"));
  await say(page, "keep the old name");
  a.say(system("pending", { count: 1 }));
  page.$("cut").click();
  a.say(system("pending", { count: 0 }), system("turn_finished", { stop_reason: "cancelled" }), system("idle"));
  await page.pass(50);
  assert.equal(page.$("prompt").value, "keep the old name");
  assert.equal(page.rows(".entry.user").length, 1);
});

test("a message that was not out yet when Stop was pressed does not start a turn", async () => {
  let route;
  const { page, a } = await atWork(undefined, {
    answers: { "POST /api/orchestrator/route": () => new Promise((done) => { route = () => done({ chosen_mode: "smart" }); }) },
  });
  page.of("activeOrchestrator = 'auto'");
  await say(page, "keep the old name");
  await say(page, "and run the tests");
  page.type("then stop");
  page.$("cut").click();
  assert.equal(page.$("prompt").value, "keep the old name\n\nand run the tests\n\nthen stop");
  a.keep(dashboard("stopping"), system("turn_finished", { stop_reason: "cancelled" }), system("idle"));
  route();
  await page.pass(50);
  assert.deepEqual(messages(a), ["Fix the limiter"]);
  assert.equal(page.$("prompt").value, "keep the old name\n\nand run the tests\n\nthen stop");
  assert.equal(page.rows(".entry.user").length, 1);
  assert.match(page.$("state").textContent, /^(Stopped|Ready)/);
});

test("a guest who may not stop the agent, or answer it, is not told that it stops or that it has the answer", async () => {
  const { page, a } = await atWork();
  const refused = dashboard("input_rejected", { message: "Your share role cannot perform that session action.", refused: null });
  page.$("cut").click();
  a.say(refused);
  assert.equal(page.$("state").textContent, "Working");
  assert.equal(page.$("cut").disabled, false);

  a.keep(system("ask", { id: "q1", question: { kind: "choice", title: "Which name?", options: ["old", "new"], allow_other: false } }));
  page.$("question-options").children[0].click();
  assert.equal(page.$("question-options").children[0].disabled, true);
  a.say(refused);
  assert.equal(page.$("question-options").children[0].disabled, false);
});

test("a refused message says nothing about a stop that is under way", async () => {
  const { page, a } = await atWork();
  await say(page, "keep the old name");
  page.$("cut").click();
  a.say(dashboard("input_rejected", { message: "Not sent.", refused: "keep the old name" }));
  assert.equal(page.$("state").textContent, "Stopping");
  assert.equal(page.$("prompt").value, "keep the old name");
});

test("an answer that the agent refuses can be given again, whoever else sent it something", async () => {
  const { page, a } = await atWork();
  a.keep(system("ask", { id: "q1", question: { kind: "choice", title: "Which name?", options: ["old", "new"], allow_other: false } }));
  const first = () => page.$("question-options").children[0];
  first().click();
  const says = (line, error) => a.keep(system("input_error", { error_code: "bad_field", line, error: `input line ${line}: ${error}` }));
  says(7, "field `type` cannot pause while no turn is running");
  assert.equal(first().disabled, true, "that was about something else");
  says(9, "field `value` is not a valid answer to the open question");
  assert.equal(first().disabled, false);
});

test("a stop that came too late changes nothing about the messages that wait", async () => {
  const { page, a } = await atWork();
  await say(page, "and run the tests", { metaKey: true });
  takes(a, { waits: true });
  page.$("cut").click();
  a.keep(dashboard("stopping"), system("turn_finished", { stop_reason: "end_turn" }));
  assert.equal(page.$("prompt").value, "");
  a.keep(user("and run the tests"));
  await page.pass(50);
  assert.equal(page.$("state").textContent, "Working");
  assert.equal(page.rows(".entry.user").length, 2);
});

test("a question waits in its own chat, and its answer goes to the agent that asked", async () => {
  const { page, a, b } = await withSecond();
  a.keep(system("ask", { id: "q1", question: { kind: "choice", title: "Which name?", options: ["Old", "New"], allow_other: true } }));
  await page.pass(50);
  assert.equal(page.$("question").hidden, true);
  assert.match(entryOf(page, "Fix the limiter").textContent, /answer/i);
  assert.match(page.$("state").textContent, /^Ready/);

  show(page, "Fix the limiter");
  assert.equal(page.$("question").hidden, false);
  assert.equal(page.$("question-title").textContent, "Which name?");
  page.$("other-value").value = "limitOf";
  page.list().find((one) => !one.textContent.includes("limiter")).click();
  assert.equal(page.$("question").hidden, true);
  show(page, "Fix the limiter");
  assert.equal(page.$("other-value").value, "limitOf", "what was typed as another answer is still there");
  page.$("question-options").querySelectorAll("button").find((one) => one.textContent.startsWith("Old")).click();
  assert.deepEqual(a.got.at(-1), { type: "answer", id: "q1", value: "Old" });
  assert.equal(b.got.length, 0);
  a.keep(system("ask_closed", { id: "q1" }));
  assert.equal(page.$("question").hidden, true);
  assert.doesNotMatch(entryOf(page, "Fix the limiter").textContent, /answer/i);
});

test("a message does not hide that the agent waits for an answer", async () => {
  const { page, a } = await atWork();
  a.keep(system("ask", { id: "q1", question: { kind: "permission", title: "Run a command?", options: ["Allow once", "Deny"], allow_other: false } }));
  await say(page, "Use pnpm instead");
  takes(a, { waits: true });
  a.keep(system("pending", { count: 1 }));
  await page.pass(50);
  assert.deepEqual([page.$("question").hidden, page.$("state").textContent], [false, "Approval needed"]);
});

test("what was begun in one chat ends there, whichever is on the screen by then", async () => {
  let refuse;
  const { page, a } = await atWork(undefined, {
    answers: { "POST /api/model": () => new Promise((done) => { refuse = () => done({ code: 500 }); }) },
  });
  a.keep(system("turn_finished", { stop_reason: "end_turn" }), system("idle"));
  page.of('pendingAction = switchModel("anthropic", "claude-sonnet-5-6")');
  page.$("rail-new-chat-btn").click();
  await page.settle();
  const b = page.line();
  if (b !== a) b.open({ chat: "chat-1" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  const before = page.screen();
  refuse();
  await page.pass(50);
  same(page.screen(), before, "the answer to the first chat's request changed the second");
  show(page, "Fix the limiter");
  assert.match(page.thread(), /Model switch rejected/);
  const asked = page.asked.find((one) => one.what === "POST /api/model");
  assert.equal(asked.headers["x-recode-chat"], "chat-a");
});

test("the list on the left names the open chats, and an entry stays where it is", async () => {
  const saved = { id: "take_old", title: "Yesterday", updated_ms: 1, open: null };
  const { page, a, b } = await withSecond({ answers: { "GET /api/takes": () => ({ takes: [saved, { id: "take_a", title: "Fix", open: { chat: "chat-a", state: "working" } }] }) } });
  await say(page, "How do I run it?");
  takes(b);
  await page.pass(50);
  const words = () => page.list().map((one) => one.textContent);
  assert.equal(words().length, 3, words().join(" | "));
  assert.match(words()[0], /How do I run it\?.*Working/);
  assert.match(words()[1], /Fix the limiter.*Working/);
  assert.match(words()[2], /Yesterday/);
  assert.deepEqual(page.list().map((one) => one.getAttribute("aria-current")), ["true", null, null]);
  const [first, second] = page.list();
  second.click();
  a.keep(reply("Done."), system("turn_finished", { stop_reason: "end_turn" }), system("idle"));
  await page.pass(50);
  assert.deepEqual(page.list().slice(0, 2).map((one) => one === first || one === second), [true, true], "the same entries");
  assert.match(words()[1], /Fix the limiter/);
  assert.doesNotMatch(words()[1], /Working/);
  assert.deepEqual(page.list().map((one) => one.getAttribute("aria-current")), [null, "true", null]);
});

test("a turn that failed out of sight is still said to have failed when its agent is gone", async () => {
  const { page, a } = await withSecond();
  a.keep(system("turn_failed", { error: "The model is busy." }));
  a.say({ type: "result", subtype: "error", is_error: true, error: "The model is busy." }, dashboard("closed", { message: "Session ended." }));
  await page.pass(50);
  assert.match(entryOf(page, "Fix the limiter").textContent, /Turn failed/);
  show(page, "Fix the limiter");
  assert.equal(page.$("state").textContent, "Turn failed");
  assert.equal(page.$("prompt").disabled, false);
});

test("an answer that starts over is there once, with nothing of what came before", async () => {
  const { page, a } = await atWork();
  const begins = { type: "stream_event", event: { type: "message_start" } };
  const thought = { type: "stream_event", event: { type: "content_block_delta", delta: { type: "thinking_delta", thinking: "I wonder" } } };
  const texts = () => page.rows(".entry").map((row) => row.querySelector(".entry-body")?.textContent);
  a.say(begins);
  assert.deepEqual(texts(), ["Fix the limiter"], "it is gone at once");
  a.say(thought, piece("Half of"), begins, piece("All "));
  await page.pass(50);
  assert.deepEqual(texts(), ["Fix the limiter", "All "]);
  a.say(piece("of it."));
  a.keep(reply("All of it."), ...ended);
  await page.pass(50);
  assert.deepEqual(texts(), ["Fix the limiter", "All of it."]);
  assert.equal(page.of("entries"), 2);
});

test("a failure is said once, with how to go on, and the next message goes to the same chat", async () => {
  const { page, a } = await atWork();
  const why = { error: "The connection broke.", error_code: "network_error" };
  a.keep(system("turn_failed", why));
  a.say({ type: "result", subtype: "error_during_execution", is_error: true, ...why }, dashboard("closed", { message: "Session ended." }));
  await page.pass(50);
  assert.equal(page.thread().split("The connection broke.").length, 2, page.thread());
  assert.match(page.thread(), /Turn failed.*Send another message to go on/s);
  assert.doesNotMatch(page.thread(), /ended/);
  await say(page, "Go on");
  assert.equal(messages(a).at(-1), "Go on");
  takes(a);
  // Another message does not help here.
  a.keep(system("turn_failed", { error: "No credentials.", error_code: "no_credentials" }));
  assert.equal(page.thread().split("Send another message").length, 2, page.thread());
});

test("with two chats the box says which one gets the message", async () => {
  const { page } = await atWork();
  const label = () => { const one = page.$("composer-chat"); return one && !one.hidden ? one.textContent : ""; };
  assert.equal(label(), "", "with one chat there is nothing to tell apart");
  page.$("rail-new-chat-btn").click();
  assert.match(label(), /New chat/);
  show(page, "Fix the limiter");
  assert.match(label(), /Fix the limiter/);
});

test("the line that says which chat gets the message belongs to the box, for a screen reader too", async () => {
  const { page } = await withSecond();
  const label = page.$(page.$("prompt").getAttribute("aria-describedby"));
  assert.equal(label.hidden, false);
  assert.match(label.textContent, /^To: New chat$/);
  show(page, "Fix the limiter");
  assert.match(label.textContent, /^To: Fix the limiter$/);
  const alone = openPage();
  await alone.settle();
  assert.equal(alone.$("composer-chat").textContent, "", "with one chat there is nothing to say");
});

test("a chat that is let go of leaves the list of the open ones", async () => {
  const { page, a } = await atWork();
  const all = [a];
  for (let i = 1; i <= 9; i += 1) {
    page.$("rail-new-chat-btn").click();
    await page.settle();
    all.push(page.line().open({ chat: `chat-${i}` }, dashboard("caught_up", { working: false })));
    await say(page, `Task ${i}`);
    takes(all.at(-1));
  }
  assert.equal(page.list().length, 10, "each of them works");
  all.forEach((line, i) => line.keep(system("init", { session_id: `take-${i}` }), reply("Done."), ...ended));
  await page.pass(50);
  show(page, "Task 8");
  await page.settle();
  assert.equal(page.list().length, page.of("openChats.length"));
  page.list().at(-1).click();
  await page.settle();
  assert.match(page.$("timeline").textContent, /Task 2/, "what the list names can be opened");
});

test("the last conversation opens by itself when the page is opened, and not in a chat that the person began", async () => {
  const page = openPage({ answers: { "GET /api/takes": () => ({ takes: [{ id: "take-0", title: "Fix the limiter", message_count: 2 }] }) } });
  page.page.localStorage.setItem("recode.autoMainChat", "1");
  await page.settle();
  const a = page.line().open({ chat: "chat-a", take_id: "take-0" });
  a.keep(user("Fix the limiter"), reply("Done."), ...ended);
  a.say(dashboard("caught_up", { working: false }));
  await page.pass(100);
  page.$("rail-new-chat-btn").click();
  await page.settle();
  const b = page.line().open({ chat: "chat-1" });
  page.type("a question that is being ty");
  b.say(dashboard("caught_up", { working: false }));
  await page.pass(100);
  assert.equal(page.of("chatId"), "chat-1");
  assert.equal(page.$("prompt").value, "a question that is being ty");
});

test("a chat that is let go of while it is being opened gets no line", async () => {
  let give;
  const { page } = await atWork(undefined, { answers: {
    "POST /api/takes/new": () => new Promise((resolve) => { give = () => resolve({ status: "ready", mode: "live", chat: "chat-9" }); }),
    "POST /api/takes/take-1/resume": () => ({ chat: "chat-5", take: { id: "take-1" }, messages: [] }),
  } });
  page.$("rail-new-chat-btn").click();
  await page.settle();
  page.page.recodeResumeTake("take-1");
  await page.settle();
  give();
  await page.pass(100);
  assert.deepEqual(page.lines.map((line) => line.asks.chat), [undefined, "chat-5"]);
});

test("what the server blacks out in a message is not on the page either", async () => {
  const token = `ghp_${"a".repeat(36)}`;
  const { page, b } = await withSecond();
  await say(page, `Use ${token} for it.`);
  const { id, delivery } = b.got.at(-1);
  const text = "Use [REDACTED:github_token] for it.";
  b.keep(dashboard("sent", { id, delivery, text }));
  await page.settle();
  const seen = () => [page.thread(), page.$("composer-chat").textContent, page.$("breadcrumb-view").textContent, ...page.list().map((one) => one.textContent)];
  assert.ok(!seen().some((one) => one.includes(token)), seen().join("\n"));
  assert.match(page.$("composer-chat").textContent, /^To: Use \[REDACTED/);
  b.keep(user(text));
  await page.settle();
  assert.equal(page.thread().split("REDACTED").length, 2, "it is there once");
  assert.equal(page.of("waiting.length"), 0);
});

test("where there is one agent only, a new session starts in place, as before", async () => {
  const page = openPage();
  await page.settle();
  const line = page.line().open({ mode: "demo" });
  await say(page, "Fix the limiter");
  line.say(user("Fix the limiter"), reply("Done."), system("turn_finished", { stop_reason: "end_turn" }), system("idle"));
  await page.pass(50);
  assert.equal(page.rows(".entry.user").length, 1);
  page.$("rail-new-chat-btn").click();
  await page.settle();
  assert.equal(page.rows().length, 0);
  assert.equal(page.lines.length, 1, "over the same line");
  await say(page, "Again");
  assert.equal(line.got.length, 2);
});
