"use strict";

// What the page does when it cannot get back to a chat: nobody tells it what became of what it sent, and the person must
// neither lose their words nor be left waiting for something that does not come.
const test = require("node:test");
const assert = require("node:assert/strict");
const { atWork, dashboard, entryOf, messages, openPage, piece, reply, say, show, system, takes, user, withSecond } = require("./whole_page.cjs");

const ended = [system("turn_finished", { stop_reason: "end_turn" }), system("idle")];
const caughtUp = (working) => dashboard("caught_up", { working });
const NOT_FOUND = { code: 404, error: "take_not_found", message: "Saved session not found." };
const waits = (page) => page.rows(".entry.user.is-waiting").length;
const question = system("ask", { id: "q1", question: { kind: "choice", title: "Which name?", options: ["old", "new"], allow_other: false } });

/** The line that the page opens next. */
async function nextLine(page) {
  const { length } = page.lines;
  for (let turn = 0; turn < 200 && page.lines.length === length; turn += 1) await page.pass(50);
  assert.ok(page.lines.length > length, "the page connects again");
  return page.line();
}

/** The dashboard lets the page in only to tell it something, and closes the line. */
function turnsAway(line, event) {
  line.readyState = 1;
  line.tell("open");
  line.say(event);
  line.drop();
}

const GOES_AWAY = {
  "another window opened another project": async (page, a) => {
    a.drop();
    turnsAway(await nextLine(page), dashboard("not_open", { message: "This chat is not open in the dashboard any more." }));
  },
  "its agent does not start again": async (page, a) => {
    a.drop();
    turnsAway(await nextLine(page), dashboard("error", { message: "Could not start Recode.", chat: "chat-a" }));
  },
  "the dashboard was started again": async (page, a) => {
    page.dashboardIsAnother = true;
    a.drop();
  },
};

for (const [why, goAway] of Object.entries(GOES_AWAY)) {
  test(`what was on its way is in the box when ${why}`, async () => {
    const answers = {
      "GET /api/auth": () => ({ authenticated: !page?.dashboardIsAnother, live_ui: false }),
      "POST /api/takes/take_a/resume": () => NOT_FOUND,
    };
    let page;
    const work = await atWork(undefined, { answers });
    page = work.page;
    const { a } = work;
    a.keep(system("init", { session_id: "take_a" }), question);
    await say(page, "keep the old name");
    await say(page, "then the docs", { metaKey: true });
    takes(a, { waits: true });
    assert.equal(waits(page), 2);
    await goAway(page, a);
    for (let turn = 0; turn < 400 && waits(page); turn += 1) await page.pass(50);
    assert.equal(page.$("prompt").value, "keep the old name\n\nthen the docs");
    assert.equal(waits(page), 0);
    assert.doesNotMatch(page.$("state").textContent, /^(Preparing|Working|Ready)/);
    assert.match(page.$("magic-toast-stack").textContent, /cannot tell whether/);
    assert.equal(page.$("question").hidden, true, "nobody waits for an answer any more");
    assert.doesNotMatch(entryOf(page, "Fix the limiter").textContent, /working|answer/i);
    assert.equal(page.$("cut").disabled, true, "nothing is left to stop");
    assert.equal(page.$("prompt").disabled, false);
  });
}

test("what was on its way when another project was opened is in the box, and may have been run", async () => {
  const { page, a } = await atWork(undefined, {
    answers: { "POST /api/workspaces/switch": () => ({ current: "/work/blog", current_name: "blog", recent: [] }) },
  });
  const switchProject = async () => {
    page.page.recodeSwitchWorkspace("/work/blog");
    await page.settle();
  };
  const says = () => page.$("magic-toast-stack").textContent;
  await say(page, "keep the old name");
  takes(a, { waits: true });
  await switchProject();
  assert.equal(page.$("prompt").value, "keep the old name");
  assert.match(says(), /Another project was opened.*check before you send it again/);
  await page.pass(20_000);
  await switchProject();
  assert.equal(page.$("prompt").value, "keep the old name");
  assert.doesNotMatch(says(), /Another project/, "it is only a draft now");
});

test("another conversation that is in the chat now gets nothing that was written for the one before", async () => {
  const { page, a } = await atWork();
  a.keep(system("init", { session_id: "take_a" }));
  await say(page, "keep the old name");
  takes(a, { waits: true });
  a.keep(dashboard("sent", { id: "of-the-phone", text: "and the tests", delivery: "line_up" }));
  a.drop();
  await say(page, "then the docs");
  const b = await nextLine(page);
  // Another window opened another project meanwhile.
  b.open({ chat: "chat-a", project: "/work/blog", resumed: false, take_id: null }, caughtUp(false));
  await page.pass(50);
  assert.deepEqual(messages(b), []);
  assert.equal(page.$("prompt").value, "keep the old name\n\nthen the docs");
  assert.match(page.$("magic-toast-stack").textContent, /cannot tell whether/, "the first one may have been run");
  assert.equal(page.of("waiting.length"), 0);
  assert.equal(page.of("takeId"), null, "it is not the conversation that the page had");
  await page.enter();
  assert.equal(messages(b).length, 1);
});

for (const [what, take_id, isSame] of [["another conversation", null, false], ["another saved one", "take_b", false], ["the same one, of which much was missed", "take_a", true]]) {
  test(`a message that still waits for something else is ${isSame ? "sent" : "not sent"} when the chat has ${what}`, async () => {
    let done;
    const { page, a } = await atWork(undefined, {
      answers: { "POST /api/model": () => new Promise((answer) => { done = () => answer({ code: 500 }); }) },
    });
    a.keep(system("init", { session_id: "take_a" }), reply("Done."), ...ended);
    a.keep(dashboard("sent", { id: "of-the-phone", text: "and the tests", delivery: "line_up" }));
    page.of('pendingAction = switchModel("anthropic", "claude-sonnet-5-6")');
    await say(page, "with the new model");
    a.drop();
    const b = await nextLine(page);
    b.open({ chat: "chat-a", resumed: false, take_id, start_missing: isSame });
    if (isSame) b.keep(user("and the tests"), reply("They pass."), ...ended);
    b.say(caughtUp(false));
    done();
    await page.pass(50);
    assert.deepEqual(messages(b), isSame ? ["with the new model"] : []);
    assert.equal(page.$("prompt").value, isSame ? "" : "with the new model");
    assert.equal(page.of("waiting.length"), isSame ? 1 : 0, "what somebody else sent is not kept either");
  });
}

test("what was on its way is in the box when the dashboard closed a chat that was never saved", async () => {
  const { page, a } = await atWork();
  await say(page, "keep the old name");
  takes(a, { waits: true });
  a.drop();
  turnsAway(await nextLine(page), dashboard("not_open", { message: "This chat is not open in the dashboard any more." }));
  await page.pass(20_000);
  assert.equal(page.$("prompt").value, "keep the old name");
  assert.equal(waits(page), 0);
  assert.equal(page.$("state").textContent, "Not started");
  assert.equal(page.$("cut").disabled, true);
});

test("a chat whose agent broke off says so again once the page has all of it", async () => {
  const { page, a } = await atWork();
  const says = () => page.$("state").textContent;
  a.keep(dashboard("error", { message: "The agent ended without a result." }));
  assert.equal(says(), "Interrupted");
  a.drop();
  assert.equal(says(), "Disconnected");
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: true });
  assert.equal(says(), "Preparing", "what was said since may be on its way");
  again.say(caughtUp(false));
  assert.equal(says(), "Interrupted");
});

test("a chat that was ended is ready for the next message after a reload", async () => {
  const { page, a } = await atWork();
  a.keep(system("init", { session_id: "take_a" }));
  page.window("pagehide");
  const next = openPage({ kept: page.kept });
  await next.settle();
  // What was said until then comes again, with the end of the agent.
  next.line().open({ chat: "chat-a", take_id: "take_a", resumed: false });
  next.line().keep(user("Fix the limiter"), reply("Done."), ...ended, dashboard("closed", { message: "Session ended." }));
  next.line().say(caughtUp(false));
  await next.pass(50);
  assert.equal(next.$("state").textContent, "Ready");
  assert.equal(next.$("prompt").disabled, false);
  assert.doesNotMatch(next.thread(), /Session ended/);
  await say(next, "and the docs");
  assert.deepEqual(messages(next.line()), ["and the docs"]);
});

test("a draft that was typed before the chat had a name is there after a reload", async () => {
  const page = openPage();
  await page.settle();
  page.type("Fix the limiter");
  page.window("pagehide");
  const next = openPage({ kept: page.kept });
  await next.settle();
  assert.equal(next.$("prompt").value, "Fix the limiter");
  assert.equal(next.lines.length, 1);
  assert.deepEqual(next.line().asks, {}, "it is the chat that the dashboard has open");
  assert.ok(!next.asked.some(({ what }) => what === "POST /api/takes/new"));
  next.line().open({ chat: "chat-a" }, caughtUp(false));
  await next.enter();
  assert.equal(next.line().got.at(-1).message.content, "Fix the limiter");
});

test("every line says that the page connects anew when another project is opened", async () => {
  const { page, a } = await withSecond();
  a.drop();
  (await nextLine(page)).open({ chat: "chat-a", resumed: true }, caughtUp(false));
  page.page.recodeForgetOtherChats();
  await page.settle();
  page.window("pagehide");
  const next = openPage({ kept: page.kept });
  await next.settle();
  const lines = [...page.lines, ...next.lines];
  assert.ok(lines.length >= 5, `${lines.length} lines`);
  assert.deepEqual([...new Set(lines.map((line) => line.rejoins))], ["true"]);
});

test("a line that drops before the chat is there does not leave the page preparing for ever", async () => {
  const { page } = await atWork();
  page.page.recodeForgetOtherChats();
  await page.settle();
  const line = page.line();
  assert.deepEqual(line.asks, {});
  line.readyState = 1;
  line.tell("open");
  line.drop();
  await page.pass(1_000);
  assert.equal(page.$("state").textContent, "Disconnected");
  page.type("Go on");
  await page.enter();
  assert.ok(page.asked.some(({ what }) => what === "POST /api/takes/new"), "the next message connects it");
});

test("a chat whose line said something that cannot be read is not said to go on", async () => {
  const { page, a } = await atWork();
  a.tell("message", { data: "{not json" });
  assert.equal(page.$("state").textContent, "Disconnected");
  await page.pass(20_000);
  assert.equal(page.lines.length, 1, "it would only read the same again");
  await say(page, "Go on");
  assert.equal(page.lines.length, 2);
  assert.equal(page.line().asks.chat, "chat-a");
});

test("a turn that failed is still said to have failed when the line was down since", async () => {
  const { page, a } = await withSecond();
  a.keep(system("turn_failed", { error: "The model is busy." }));
  a.keep(dashboard("closed", { message: "Session ended." }));
  a.drop();
  const again = await nextLine(page);
  again.open({ chat: "chat-a", resumed: true }, caughtUp(false));
  await page.pass(50);
  assert.match(entryOf(page, "Fix the limiter").textContent, /failed/i);
  // Until something else happens.
  show(page, "Fix the limiter");
  await say(page, "Try again");
  takes(again);
  again.keep(reply("Done."), ...ended);
  await page.pass(50);
  assert.doesNotMatch(entryOf(page, "Fix the limiter").textContent, /failed/i);
});

test("what stands in a chat stays there when its line drops before its agent said anything", async () => {
  const page = openPage();
  await page.settle();
  const a = page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false, seen: 7 }));
  await page.pass(50);
  a.say(dashboard("input_rejected", { message: "That was not sent.", refused: null }));
  assert.match(page.thread(), /That was not sent/);
  a.drop();
  const again = await nextLine(page);
  assert.equal(again.asks.seen, "7", "the number of the newest line, also when the page got none");
  again.open({ chat: "chat-a", resumed: true }, dashboard("caught_up", { working: false, seen: 7 }));
  assert.match(page.thread(), /That was not sent/);
});

test("the end of an agent is not missed by a page that was away", async () => {
  const { page, a } = await atWork();
  await say(page, "and the docs", { metaKey: true });
  takes(a, { waits: true });
  a.drop();
  const again = await nextLine(page);
  again.number = a.number;
  again.open({ chat: "chat-a", resumed: true });
  // The turn failed, which ends the agent, and somebody else's message started it again.
  again.keep(system("turn_failed", { error: "The model is busy." }), dashboard("closed", { message: "Session ended." }));
  again.keep(dashboard("sent", { id: "of-the-phone", text: "try again", delivery: "line_up" }), user("try again"));
  again.say(piece("I try"), caughtUp(true));
  await page.pass(50);
  assert.equal(page.$("prompt").value, "and the docs");
  assert.equal(waits(page), 0);
  assert.equal(page.$("state").textContent, "Working");
});
