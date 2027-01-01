"use strict";

// A line to the dashboard drops, or the page is loaded again. The page finds back to each of its chats by itself, with
// what it missed and what was typed. It never sends a message again. In Chrome, against the real server, this is
// tested by bench/two-chats.
const test = require("node:test");
const assert = require("node:assert/strict");
const { IN_GIT } = require("./changes_page.cjs");
const { Event } = require("./small_dom.cjs");
const {
  atWork, dashboard, messages, openPage, piece, reply, say, show, system, takes, user, withSecond,
} = require("./whole_page.cjs");

const isConnected = (page) => page.$("connection-text").textContent === "Connected";
const caughtUp = (working) => dashboard("caught_up", { working });
const count = (page, what, since = 0) => page.asked.slice(since).filter((one) => one.what === what).length;

/** Time passes until the page opens another line. */
async function nextLine(page, within = 10_000) {
  const before = page.lines.length;
  for (let past = 0; past < within && page.lines.length === before; past += 50) await page.pass(50);
  assert.equal(page.lines.length, before + 1, "the page connects again, once");
  return page.line();
}

const ENDED = [system("turn_finished", { stop_reason: "end_turn" }), system("idle")];
/** What the dashboard says to all pages when it has a message, and before the agent has it. */
const sent = ({ id, delivery, message }) => dashboard("sent", { id, delivery, text: message.content });

/** The page is loaded again, and the dashboard tells it all that was said in its chat. */
async function loadAgain(page, history, isWorking) {
  page.window("pagehide");
  const next = openPage({ kept: page.kept });
  await next.settle();
  const line = next.line().open({ chat: "chat-a" });
  line.keep(...history);
  line.say(caughtUp(isWorking));
  await next.pass(50);
  return { next, line };
}

test("a line that drops is connected again, and the chat goes on where it was", async () => {
  const { page, a } = await atWork();
  page.type("half a corr");
  page.$("prompt").setSelectionRange(2, 4);
  const [message, answer] = page.rows();
  const asked = page.asked.length;
  a.drop();
  assert.equal(isConnected(page), false, "it says so at once");
  assert.match(page.$("state").textContent, /^Disconnected/);
  assert.equal(page.$("prompt").disabled, false);
  page.$("prompt").value = "half a correction";

  const again = await nextLine(page, 1_000);
  assert.equal(count(page, "GET /api/auth", asked), 1);
  assert.deepEqual(again.asks, { chat: "chat-a", seen: "2" });
  assert.deepEqual([...again.protocols], [`recode-v1r.${"a".repeat(64)}`]);
  again.open({ chat: "chat-a", resumed: true }, piece("I look at the limiter and at its test."), caughtUp(true));
  await page.pass(50);
  assert.equal(isConnected(page), true);
  assert.equal(page.$("state").textContent, "Working");
  assert.equal(page.$("prompt").value, "half a correction");
  assert.deepEqual(page.rows().map((row) => row === message || row === answer), [true, true], "the same rows");
  assert.equal(page.thread().split("I look at the limiter").length, 2, "nothing is there twice");
  assert.match(page.thread(), /limiter and at its test\./);
  await page.enter();
  assert.deepEqual(messages(again), ["half a correction"]);
});

test("the turn that ended while the line was down is shown as ended", async () => {
  const { page, a } = await atWork();
  a.drop();
  const again = await nextLine(page);
  again.number = 2;
  again.open({ chat: "chat-a", resumed: true });
  again.keep(reply("I look at the limiter. Done."), system("turn_finished", { stop_reason: "end_turn" }), system("idle"));
  again.say(caughtUp(false));
  await page.pass(50);
  assert.equal(page.$("state").textContent, "Ready");
  assert.equal(page.rows(".entry.assistant").length, 1);
  assert.match(page.thread(), /Done\./);
});

test("a message that was lost with the line is back in the box, and nothing is sent by itself", async () => {
  const { page, a } = await atWork();
  await say(page, "keep the old name");
  page.type("and more");
  a.drop();
  assert.match(page.thread(), /keep the old name/, "it stays in sight until it is known");
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: true }, caughtUp(true));
  await page.pass(5_000);
  assert.deepEqual(messages(again), []);
  assert.equal(page.$("prompt").value, "keep the old name\n\nand more");
  assert.doesNotMatch(page.thread(), /keep the old name/);
});

test("a message that arrived before the line dropped is there once, and not in the box", async () => {
  const { page, a } = await atWork();
  await say(page, "keep the old name");
  const { id, delivery } = a.got.at(-1);
  a.drop();
  const again = await nextLine(page);
  again.number = 2;
  again.open({ chat: "chat-a", resumed: true });
  again.keep(dashboard("sent", { id, delivery, text: "keep the old name" }), user("keep the old name", delivery));
  again.say(caughtUp(true));
  await page.pass(50);
  assert.equal(page.$("prompt").value, "");
  assert.equal(page.thread().split("keep the old name").length, 2);
});

test("a message that waited when its agent ended is back in the box of a page that was away", async () => {
  const { page, a } = await atWork();
  await say(page, "keep the old name");
  const { id, delivery } = a.got.at(-1);
  a.keep(dashboard("sent", { id, delivery, text: "keep the old name" }));
  a.drop();
  const again = await nextLine(page);
  again.number = 3;
  again.open({ chat: "chat-a", resumed: true });
  again.keep(reply("I look at the limiter. Done."), system("turn_finished", { stop_reason: "end_turn" }));
  // Its agent ended there. The one that was started for this page knows nothing of the message.
  again.say(caughtUp(false));
  await page.pass(50);
  assert.equal(page.$("prompt").value, "keep the old name");
  assert.doesNotMatch(page.thread(), /keep the old name/);
  assert.deepEqual(messages(again), []);
});

test("what is entered while the line is down stays in the box", async () => {
  const { page, a } = await atWork();
  a.drop();
  await say(page, "keep the old name");
  assert.equal(page.$("prompt").value, "keep the old name");
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: true }, caughtUp(true));
  await page.pass(1_000);
  assert.deepEqual(messages(again), []);
  assert.equal(page.$("prompt").value, "keep the old name");
  await page.enter();
  assert.deepEqual(messages(again), ["keep the old name"]);
});

test("a conversation that does not follow on what the page has is drawn again, once", async () => {
  const { page, a } = await atWork();
  a.drop();
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: false });
  again.keep(user("Fix the limiter", "line_up"), reply("I looked at it."), user("Now the test"), reply("It passes."));
  again.say(system("idle"), caughtUp(false));
  await page.pass(50);
  assert.equal(page.rows(".entry.user").length, 2);
  assert.equal(page.rows(".entry.assistant").length, 2);
  assert.doesNotMatch(page.thread(), /I look at the limiter/);
});

test("every open chat is connected again", async () => {
  const { page, a, b } = await withSecond();
  await say(page, "How do I run it?");
  takes(b);
  const before = page.lines.length;
  const asked = page.asked.length;
  a.drop();
  b.drop();
  await page.pass(1_000);
  const again = page.lines.slice(before);
  assert.deepEqual(again.map((line) => line.asks.chat).sort(), ["chat-1", "chat-a"]);
  assert.equal(count(page, "GET /api/auth", asked), 1, "it asks once for all of them");
  for (const line of again) line.open({ chat: line.asks.chat, resumed: true }, caughtUp(true));
  await page.pass(50);
  await say(page, "with npm?");
  assert.deepEqual(messages(again.find((line) => line.asks.chat === "chat-1")), ["with npm?"]);
});

test("while the dashboard cannot be reached the page tries again, but not in a rush", async () => {
  let isDown = true;
  const { page, a } = await atWork(undefined, {
    answers: { "GET /api/auth": () => { if (isDown) throw new Error("gone"); return { authenticated: true }; } },
  });
  const asked = page.asked.length;
  a.drop();
  await page.pass(60_000);
  const tries = count(page, "GET /api/auth", asked);
  assert.ok(tries >= 10 && tries <= 20, `${tries} tries in a minute`);
  assert.equal(page.lines.length, 1);
  isDown = false;
  const again = await nextLine(page, 6_000);
  again.open({ chat: "chat-a", resumed: true }, caughtUp(true));
  again.drop();
  await nextLine(page, 1_000);
});

test("when the network is back the page does not wait for its next try", async () => {
  let isDown = true;
  const { page, a } = await atWork(undefined, {
    answers: { "GET /api/auth": () => { if (isDown) throw new Error("gone"); return { authenticated: true }; } },
  });
  a.drop();
  await page.pass(30_000);
  isDown = false;
  page.window("online");
  await page.settle();
  assert.equal(page.lines.length, 2);
});

test("after the dashboard was started again the page says that its link is not valid, and stops", async () => {
  const { page, a } = await atWork(undefined, { answers: { "GET /api/auth": () => ({ authenticated: false }) } });
  page.type("half a corr");
  const asked = page.asked.length;
  a.drop();
  await page.pass(60_000);
  assert.equal(count(page, "GET /api/auth", asked), 1);
  assert.equal(page.lines.length, 1);
  assert.match(page.$("state").textContent, /^Link/);
  assert.match(page.thread(), /link is no longer valid/i);
  assert.equal(page.$("prompt").value, "half a corr");
});

test("what was said before is no news", async () => {
  const { page, a } = await atWork();
  const told = [];
  page.page.window.webkit = { messageHandlers: { recodeWindow: { postMessage: (one) => told.push(one.kind) } } };
  a.drop();
  const again = await nextLine(page);
  const before = count(page, "GET /api/takes");
  again.open({ chat: "chat-a", resumed: false });
  for (let turn = 0; turn < 5; turn += 1) {
    again.keep(user(`Task ${turn}`), reply("Done.", `msg_${turn}`), system("turn_finished", { stop_reason: "end_turn" }), system("idle"));
  }
  again.say(caughtUp(false));
  await page.pass(50);
  assert.deepEqual(told, []);
  assert.equal(count(page, "GET /api/takes") - before, 1, "the saved conversations are loaded once");
  again.keep(user("One more"), reply("Done.", "msg_9"), system("turn_finished", { stop_reason: "end_turn" }));
  assert.deepEqual(told, ["completed"]);
});

test("a question that is still open is there again after the line dropped", async () => {
  const ask = system("ask", { id: "q1", question: { kind: "choice", title: "Which name?", options: ["Old", "New"], allow_other: false } });
  const { page, a } = await atWork();
  a.keep(ask);
  a.drop();
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: false });
  again.keep(user("Fix the limiter"), ask);
  again.say(caughtUp(true));
  await page.pass(50);
  assert.equal(page.$("question").hidden, false);
  assert.match(page.$("state").textContent, /^Answer needed/);
  page.$("question-options").querySelectorAll("button")[0].click();
  assert.deepEqual(again.got, [{ type: "answer", id: "q1", value: "Old" }]);
});

test("a session that the person ended is not started again", async () => {
  const { page, a } = await atWork();
  page.$("finish").click();
  assert.equal(a.got.at(-1).type, "shutdown_after_turn");
  a.keep(reply("Done."));
  a.say({ type: "result", subtype: "success", is_error: false }, dashboard("closed", { message: "Session ended." }));
  a.drop();
  await page.pass(30_000);
  assert.equal(page.lines.length, 1);
  assert.match(page.$("state").textContent, /^Session ended/);
  assert.equal(page.$("prompt").disabled, true);
});

test("an agent that does not start says why, once, and the next message tries again", async () => {
  const { page } = await atWork();
  page.$("rail-new-chat-btn").click();
  await say(page, "How do I run it?");
  const b = page.line();
  b.readyState = 1;
  b.tell("open");
  b.say(dashboard("error", { message: "The model is not set up." }));
  b.drop();
  await page.pass(30_000);
  assert.equal(page.lines.length, 2);
  assert.match(page.thread(), /The model is not set up\./);
  assert.equal(page.$("prompt").value, "How do I run it?");
  await page.enter();
  assert.equal(page.lines.length, 3);
  page.line().open({ chat: "chat-1" }, caughtUp(false));
  await page.settle();
  assert.deepEqual(messages(page.line()), ["How do I run it?"]);
});

test("a chat that the dashboard closed meanwhile opens again from what was saved", async () => {
  const saved = { "POST /api/takes/take_a/resume": () => ({ take: {}, messages: [], start_missing: false, chat: "chat-7" }) };
  const { page, a } = await atWork(undefined, { answers: saved });
  a.say(system("init", { session_id: "take_a" }));
  a.drop();
  const again = await nextLine(page);
  again.readyState = 1;
  again.tell("open");
  again.say(dashboard("not_open", { message: "This chat is not open any more." }));
  again.drop();
  await page.settle();
  const third = page.line();
  assert.deepEqual(third.asks, { chat: "chat-7" });
  third.open({ chat: "chat-7", take_id: "take_a" });
  third.keep(user("Fix the limiter"), reply("I looked at it."));
  third.say(system("idle"), caughtUp(false));
  await page.pass(50);
  assert.equal(page.rows(".entry.user").length, 1);
  assert.match(page.thread(), /I looked at it\./);
  await say(page, "Go on");
  assert.deepEqual(messages(third), ["Go on"]);
});

test("a chat that has nothing saved starts with the next message", async () => {
  const { page, b } = await withSecond();
  page.type("a draft");
  b.drop();
  const again = await nextLine(page);
  again.readyState = 1;
  again.tell("open");
  again.say(dashboard("not_open", { message: "This chat is not open any more." }));
  again.drop();
  await page.pass(10_000);
  assert.equal(page.$("prompt").value, "a draft");
  assert.equal(page.lines.length, 3);
  await page.enter();
  page.line().open({ chat: "chat-2" }, caughtUp(false));
  await page.settle();
  assert.deepEqual(messages(page.line()), ["a draft"]);
});

test("a line tells which one it replaces, so that what that one still brings is not taken", async () => {
  const { page, a } = await atWork();
  a.drop();
  const none = (await nextLine(page)).asks;
  assert.equal(none.line, undefined, "the dashboard gave it no name");
  page.line().open({ chat: "chat-a", resumed: true, line: "line-2" }, caughtUp(true));
  page.line().drop();
  assert.equal((await nextLine(page)).asks.line, "line-2");
  page.line().open({ chat: "chat-a", resumed: true, line: "line-3" }, caughtUp(true));
  page.window("pagehide");
  const next = openPage({ kept: page.kept });
  await next.settle();
  assert.deepEqual(next.line().asks, { chat: "chat-a", line: "line-3" });
});

test("what stands in a chat without a message is still there when its line is back", async () => {
  const shell = { "POST /api/shell/exec": () => ({ ok: true, stdout: "README.md", stderr: "", exit_code: 0 }) };
  const page = openPage({ answers: shell });
  await page.settle();
  page.line().open({ chat: "chat-a" }, caughtUp(false));
  await page.pass(50);
  await say(page, "!ls");
  await page.pass(50);
  assert.match(page.thread(), /README\.md/);
  page.line().drop();
  const again = await nextLine(page);
  assert.deepEqual(again.asks, { chat: "chat-a", seen: "0" }, "it has all there is");
  again.open({ chat: "chat-a", resumed: true }, caughtUp(false));
  await page.pass(50);
  assert.match(page.thread(), /README\.md/);
});

test("a chat that the dashboard closed is not said to be lost, and an empty one begins anew", async () => {
  const saved = { "POST /api/takes/take_b/resume": () => ({ code: 404, error: "take_not_found", message: "Saved session not found." }) };
  const { page, b } = await withSecond({ answers: saved });
  b.say(system("init", { session_id: "take_b" }));
  b.drop();
  const again = await nextLine(page);
  again.readyState = 1;
  again.tell("open");
  again.say(dashboard("not_open", { message: "This chat is not open any more." }));
  again.drop();
  await page.pass(500);
  assert.equal(page.rows().length, 0, "there is nothing to say about it");
  await say(page, "How do I run it?");
  page.line().open({ chat: "chat-2" }, caughtUp(false));
  await page.settle();
  assert.deepEqual(messages(page.line()), ["How do I run it?"]);
});

test("a conversation that is not in the open project says so, and not that the next message helps", async () => {
  const gone = { "POST /api/takes/take_a/resume": () => ({ code: 404, error: "take_not_found", message: "Saved session not found." }) };
  const { page, a } = await atWork(undefined, { answers: gone });
  a.say(system("init", { session_id: "take_a" }));
  a.drop();
  const again = await nextLine(page);
  again.readyState = 1;
  again.tell("open");
  again.say(dashboard("not_open", { message: "This chat is not open any more." }));
  again.drop();
  await page.pass(500);
  assert.match(page.thread(), /not in the project that is open/);
  assert.doesNotMatch(page.thread(), /tries again|Session disconnected/);
  assert.doesNotMatch(page.$("summary-detail").textContent, /tries again/);
  await say(page, "Go on");
  await page.pass(500);
  assert.equal(page.$("prompt").value, "Go on");
});

test("a shared link that ran out ends the page's session", async () => {
  const { page, a } = await atWork();
  a.say(dashboard("closed", { message: "Share link has expired.", link_ended: true }));
  a.drop();
  await page.pass(30_000);
  assert.equal(page.lines.length, 1);
  assert.match(page.$("state").textContent, /^Session ended/);
});

test("after a reload the open chats are there again, each with what was in its box", async () => {
  const { page, a, b } = await withSecond();
  a.say(system("init", { session_id: "take_a" }));
  await say(page, "How do I run it?");
  takes(b);
  page.type("a draft for b");
  page.$("prompt").setSelectionRange(2, 7);
  show(page, "Fix the limiter");
  page.type("a draft for a");
  await page.pass(1_000);

  const next = openPage({ kept: page.kept });
  await next.settle();
  assert.deepEqual(next.lines.map((line) => line.asks.chat).sort(), ["chat-1", "chat-a"]);
  assert.equal(next.$("prompt").value, "a draft for a");
  const of = (chat) => next.lines.find((line) => line.asks.chat === chat);
  of("chat-a").open({ chat: "chat-a", take_id: "take_a" });
  of("chat-a").keep(user("Fix the limiter"));
  of("chat-a").say(piece("I look at the limiter"), caughtUp(true));
  of("chat-1").open({ chat: "chat-1" });
  of("chat-1").keep(user("How do I run it?"));
  of("chat-1").say(caughtUp(true));
  await next.pass(50);
  assert.match(next.thread(), /I look at the limiter/);
  assert.equal(next.$("state").textContent, "Working");
  assert.deepEqual(next.list().map((one) => one.textContent), ["How do I run it?Working", "Fix the limiterWorking"]);
  show(next, "How do I run it?");
  assert.equal(next.$("prompt").value, "a draft for b");
  assert.deepEqual([next.$("prompt").selectionStart, next.$("prompt").selectionEnd], [2, 7]);
  await next.enter();
  assert.deepEqual(messages(of("chat-1")), ["a draft for b"]);
  assert.deepEqual(messages(of("chat-a")), []);
});

test("after a reload it is still known to which agent the person came back", async () => {
  const { page, a } = await atWork();
  a.keep(reply("Done."), system("idle"));
  page.$("rail-new-chat-btn").click();
  await page.settle();
  show(page, "Fix the limiter");
  await say(page, "did not arrive");
  page.window("pagehide");
  const next = openPage({ kept: page.kept });
  await next.settle();
  const line = next.lines.find((one) => one.asks.chat === "chat-a").open({ chat: "chat-a" });
  line.keep(user("Fix the limiter"), reply("Done."), system("idle"));
  line.say(caughtUp(false));
  await next.pass(50);
  await next.enter();
  assert.deepEqual(line.got.map((one) => [one.message.content, one.came_back]), [["did not arrive", true]]);
});

test("a message that was on its way when the page was loaded again is not lost", async () => {
  const { page } = await atWork();
  await say(page, "keep the old name");
  page.window("pagehide");
  const next = openPage({ kept: page.kept });
  await next.settle();
  const line = next.line().open({ chat: "chat-a" });
  line.keep(user("Fix the limiter"));
  line.say(caughtUp(true));
  await next.pass(50);
  assert.equal(next.$("prompt").value, "keep the old name", "the dashboard does not know it, so it is in the box");
  assert.deepEqual(messages(line), []);
});

test("a message that arrived is not in the box after a reload", async () => {
  const { page, a } = await atWork();
  await say(page, "keep the old name");
  const { id, delivery } = a.got.at(-1);
  page.window("pagehide");
  const next = openPage({ kept: page.kept });
  await next.settle();
  const line = next.line().open({ chat: "chat-a" });
  line.keep(user("Fix the limiter"), dashboard("sent", { id, delivery, text: "keep the old name" }));
  line.say(caughtUp(true));
  await next.pass(50);
  assert.equal(next.$("prompt").value, "");
  assert.equal(next.rows(".entry.user").length, 2);
  // It is still the message of this tab: a stop puts it back into the box.
  line.keep(dashboard("stopping"), system("turn_finished", { stop_reason: "cancelled" }), system("idle"));
  assert.equal(next.$("prompt").value, "keep the old name");
});

test("a message that was on its way has its picture after a reload", async () => {
  const { page, a } = await atWork(undefined, { answers: { "POST /api/attachments": () => ({ relative_path: ".recode/attachments/1796412237948-image.png" }) } });
  page.of("pendingAttachments.push({ name: 'a.png', mime: 'image/png', dataUrl: 'data:image/png;base64,AAAA', width: 1, height: 1 })");
  await say(page, "keep this look");
  await page.settle();
  const { next } = await loadAgain(page, [user("Fix the limiter"), sent(a.got.at(-1))], true);
  const row = next.rows(".entry.user").at(-1);
  assert.match(row.textContent, /keep this look/);
  assert.equal(row.querySelectorAll(".entry-att").length, 1);
});

test("a page with the link of another start does not take up the chats of the last one", async () => {
  const { page } = await atWork();
  page.type("a draft");
  await page.pass(1_000);
  const next = openPage({ kept: page.kept, token: "b".repeat(64) });
  await next.settle();
  assert.equal(next.lines.length, 1);
  assert.deepEqual(next.line().asks, {});
});

test("a chat whose agent does not start says so on the page that begins with it", async () => {
  const page = openPage();
  await page.settle();
  const a = page.line();
  a.readyState = 1;
  a.tell("open");
  a.say(dashboard("error", { message: "The model is not set up.", chat: "chat-a" }));
  a.drop();
  await page.pass(30_000);
  assert.match(page.thread(), /The model is not set up\./);
  assert.equal(page.lines.length, 1);
  assert.equal(page.$("prompt").disabled, false, "the next message tries again");
  await say(page, "Fix the limiter");
  const again = page.line();
  assert.deepEqual(again.asks, { chat: "chat-a" });
  again.open({ chat: "chat-a" }, caughtUp(false));
  await page.settle();
  assert.deepEqual(messages(again), ["Fix the limiter"]);
});

test("a message that cannot be sent yet leaves the reader where they are", async () => {
  const { page, a } = await atWork();
  page.of("timelineFollowing = false");
  a.drop();
  await say(page, "keep the old name");
  await page.enter();
  assert.equal(page.of("timelineFollowing"), false);
  assert.deepEqual([...page.of("promptHistory")], ["Fix the limiter"], "only what was sent is remembered as sent");
  assert.equal(page.$("prompt").value, "keep the old name");
});

test("a message that waits for the agent is not taken for one that an earlier stop put back", async () => {
  const { page, a } = await atWork();
  const history = [sent(a.got[0]), user("Fix the limiter")];
  const goesOn = (...events) => { a.keep(...events); history.push(...events); };
  page.$("cut").click();
  goesOn(dashboard("stopping"), system("turn_finished", { stop_reason: "cancelled" }), system("idle"));
  await say(page, "Go on");
  goesOn(sent(a.got.at(-1)), user("Go on"));
  await say(page, "and run the tests");
  goesOn(sent(a.got.at(-1)));
  assert.equal(page.$("prompt").value, "");

  const { next, line } = await loadAgain(page, history, true);
  assert.equal(next.$("prompt").value, "", "the agent has it, and will do it");
  assert.equal(next.rows(".entry.user").length, 3);
  line.keep(user("and run the tests"));
  assert.equal(next.rows(".entry.user.is-waiting").length, 0);
});

test("a message that the agent never got says so after a reload", async () => {
  const { page, a } = await atWork();
  const history = [sent(a.got[0]), user("Fix the limiter")];
  await say(page, "and run the tests");
  const why = { error: "The connection broke.", error_code: "network_error" };
  history.push(sent(a.got.at(-1)), reply("Half of it"), system("turn_failed", why), dashboard("closed"));
  a.keep(...history.slice(2));
  await page.pass(50);
  assert.equal(page.$("prompt").value, "and run the tests", "it is back in the box");
  const { next } = await loadAgain(page, history, false);
  const isSaid = (row) => row.matches(".is-unused") && /The agent did not get this/.test(row.textContent);
  assert.deepEqual(next.rows(".entry.user").map(isSaid), [false, true]);
});

test("a correction that the agent works on after a stop is not back in the box after a reload", async () => {
  const { page, a } = await atWork();
  const history = [sent(a.got[0]), user("Fix the limiter"), dashboard("stopping")];
  page.$("cut").click();
  await say(page, "Only change the header");
  history.push(sent(a.got.at(-1)));
  a.keep(...history.slice(2));
  history.push(system("turn_finished", { stop_reason: "cancelled" }), user("Only change the header"));
  const { next } = await loadAgain(page, history, true);
  assert.equal(next.$("prompt").value, "");
  assert.equal(next.rows(".entry.user").length, 2);
});

test("of two messages with the same words the one that did not arrive is back in the box", async () => {
  const { page, a } = await atWork("continue");
  const history = [sent(a.got[0]), user("continue"), reply("Done."), ...ENDED];
  a.keep(...history.slice(2));
  await say(page, "continue");
  const { next } = await loadAgain(page, history, false);
  assert.equal(next.$("prompt").value, "continue");
  assert.equal(next.rows(".entry.user").length, 1);
});

test("a message with the words of an earlier one waits below what was said since", async () => {
  const { page, a } = await atWork("continue");
  const history = [sent(a.got[0]), user("continue"), reply("Done."), ...ENDED];
  a.keep(...history.slice(2));
  await say(page, "write the tests");
  const second = [sent(a.got.at(-1)), user("write the tests")];
  a.keep(...second);
  await say(page, "continue", { metaKey: true });
  const third = sent(a.got.at(-1));
  a.keep(third);
  const { next } = await loadAgain(page, [...history, ...second, third], true);
  const texts = () => next.rows(".entry").map((row) => row.querySelector(".entry-body")?.textContent);
  assert.deepEqual(texts(), ["continue", "Done.", "write the tests", "continue"]);
  assert.equal(next.rows(".entry.user.is-waiting").length, 1);
});

test("what is entered while the page catches up goes out once it has, and stands below what was said", async () => {
  const { page, a } = await atWork();
  const history = [sent(a.got[0]), user("Fix the limiter"), reply("Fixed."), ...ENDED];
  page.window("pagehide");
  for (const kept of [page.kept, undefined]) {
    const next = openPage({ kept });
    await next.settle();
    const line = next.line().open({ chat: "chat-a" });
    await next.settle();
    await say(next, "Now the docs");
    line.keep(...history);
    line.say(caughtUp(false));
    await next.pass(50);
    assert.deepEqual(messages(line), ["Now the docs"]);
    assert.equal(next.$("prompt").value, "");
    assert.deepEqual(next.rows().map((row) => row.querySelector(".entry-body").textContent), ["Fix the limiter", "Fixed.", "Now the docs"]);
  }
});

test("what is entered as the line comes back goes out once, and is not in the box too", async () => {
  const { page, a } = await atWork();
  a.drop();
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: true });
  await say(page, "keep the old name");
  again.say(caughtUp(true));
  await page.pass(50);
  assert.deepEqual(messages(again), ["keep the old name"]);
  assert.equal(page.$("prompt").value, "");
});

test("a loop whose round ended while the line was down begins the next one once", async () => {
  const page = openPage();
  await page.settle();
  page.load("commands.js");
  const a = page.line().open({ chat: "chat-a" }, caughtUp(false));
  await page.pass(50);
  await say(page, "/ralph make the tests pass --max 4");
  takes(a);
  a.drop();
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: true });
  for (const event of [reply("Two tests still fail."), ...ENDED]) {
    again.keep(event);
    await page.settle();
  }
  again.say(caughtUp(false));
  await page.pass(50);
  assert.equal(messages(again).length, 1);
  assert.equal(page.$("prompt").value, "");
});

test("a message that was not out yet when the page was loaded again is in the box", async () => {
  const { page } = await atWork(undefined, { answers: { "POST /api/takes/new": () => new Promise(() => {}) } });
  page.$("rail-new-chat-btn").click();
  await say(page, "How do I run it?");
  page.type("With npm?");
  page.window("pagehide");
  const next = openPage({ kept: page.kept });
  await next.pass(50);
  assert.equal(next.$("prompt").value, "How do I run it?\n\nWith npm?");
  assert.equal(next.rows(".entry.user").length, 0, "nothing in the thread says that it is on its way");
  for (const line of next.lines) line.open({ chat: line.asks.chat ?? "chat-1" }, caughtUp(false));
  await next.pass(1_000);
  assert.deepEqual(next.lines.flatMap(messages), [], "it is not sent by itself");
});

test("a stop that was lost with the line can be pressed again", async () => {
  const { page, a } = await atWork();
  page.$("cut").click();
  assert.equal(page.$("cut").disabled, true);
  a.drop();
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: true }, caughtUp(true));
  await page.pass(50);
  assert.equal(page.$("state").textContent, "Working", "nothing stops it");
  assert.equal(page.$("cut").disabled, false);
  page.$("cut").click();
  assert.deepEqual(again.got, [{ type: "stop_turn" }]);
});

test("a stop that the agent was told of is still under way when the line is back", async () => {
  const { page, a } = await atWork();
  page.$("cut").click();
  a.keep(dashboard("stopping"));
  a.drop();
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: true }, caughtUp(true));
  await page.pass(50);
  assert.equal(page.$("state").textContent, "Stopping");
  assert.equal(page.$("cut").disabled, true);
});

test("an answer that was lost with the line can be given again", async () => {
  const { page, a } = await atWork();
  a.keep(system("ask", { id: "q1", question: { kind: "choice", title: "Which name?", options: ["Old", "New"], allow_other: false } }));
  const first = () => page.$("question-options").querySelectorAll("button")[0];
  first().click();
  assert.equal(first().disabled, true);
  a.drop();
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: true }, caughtUp(true));
  await page.pass(50);
  assert.equal(first().disabled, false);
  first().click();
  assert.deepEqual(again.got, [{ type: "answer", id: "q1", value: "Old" }]);
});

test("a typed answer that was refused, or lost with the line, is still in its field", async () => {
  const { page, a } = await atWork();
  a.keep(system("ask", { id: "q1", question: { kind: "choice", title: "Which name?", options: ["Old", "New"], allow_other: true } }));
  const field = page.$("other-value");
  const give = () => page.$("other-answer").dispatchEvent(new page.page.Event("submit", { bubbles: true, cancelable: true }));
  field.value = "Something else";
  give();
  assert.deepEqual(a.got.at(-1), { type: "answer", id: "q1", value: "Something else" });
  assert.deepEqual([field.value, field.disabled], ["Something else", true]);
  a.keep(system("input_error", { line: a.got.length, error: "Not now." }));
  assert.deepEqual([field.value, field.disabled], ["Something else", false]);
  give();
  a.drop();
  assert.deepEqual([field.value, field.disabled], ["Something else", false]);
});

test("words typed for an answer stay when the line drops", async () => {
  const { page, a } = await atWork();
  a.keep(system("ask", { id: "q1", question: { kind: "choice", title: "Which name?", options: ["Old", "New"], allow_other: true } }));
  page.$("other-value").value = "Something el";
  a.drop();
  assert.equal(page.$("other-value").value, "Something el");
});

test("a chat keeps its name when a message of it goes back into the box after a reload", async () => {
  const { page, a } = await atWork();
  a.drop();
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: true });
  await say(page, "keep the old name");
  page.window("pagehide");
  const next = openPage({ kept: page.kept });
  await next.settle();
  assert.equal(next.$("prompt").value, "keep the old name");
  assert.deepEqual(next.list().map((one) => one.textContent), ["Fix the limiter"]);
});

test("End session that was lost with the line does not lock the chat", async () => {
  const { page, a } = await atWork();
  page.$("finish").click();
  assert.equal(page.$("prompt").disabled, true);
  a.drop();
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: true });
  again.keep(reply("Done."), ...ENDED);
  again.say(caughtUp(false));
  await page.pass(50);
  assert.equal(page.$("prompt").disabled, false);
  assert.equal(page.$("finish").disabled, false);
});

test("what a command or a button would send stays in the box while the line is down", async () => {
  const { page, a } = await atWork(undefined, { answers: { "GET /api/changes": () => IN_GIT } });
  page.load("commands.js");
  page.loadsParts("diff-view", "changes-view");
  page.type("a draft");
  page.page.openChangesModal();
  await page.pass(50);
  const panel = page.$("changes-modal");
  panel.querySelector(".diff-row .diff-number").click();
  const field = panel.querySelector(".diff-write textarea");
  field.value = "keep the old name";
  field.dispatchEvent(new Event("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  await page.settle();
  a.drop();
  const send = panel.querySelectorAll("button").find((one) => one.textContent === "Send to the chat");
  send.click();
  await page.settle();
  assert.match(page.$("prompt").value, /keep the old name[^]*a draft$/);
  await say(page, "/critique the header");
  assert.match(page.$("prompt").value, /the header/);
});
