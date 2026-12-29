"use strict";

// What the page keeps when many chats are open or several things happen at once: which chats stay, whose words are in
// the box, and what waits for a chat that is not there yet.
const test = require("node:test");
const assert = require("node:assert/strict");
const { atWork, dashboard, entryOf, messages, openPage, reply, say, show, system, takes, user, withSecond } = require("./whole_page.cjs");

const ended = [system("turn_finished", { stop_reason: "end_turn" }), system("idle")];
const caughtUp = dashboard("caught_up", { working: false });
const PICTURE = "pendingAttachments.push({ name: 'a.png', mime: 'image/png', dataUrl: 'data:image/png;base64,AAAA', width: 1, height: 1 })";

/** Opens one more chat, whose agent answers `text`. */
async function openOne(page, text) {
  page.$("rail-new-chat-btn").click();
  await page.settle();
  const line = page.line().open({ chat: page.of("chatId") }, caughtUp);
  await page.pass(50);
  await say(page, text);
  takes(line);
  line.keep(reply(`Done: ${text}`), ...ended);
  await page.pass(50);
  return line;
}

test("one more chat takes the place of one that rests, and never of one that has something of the person", async () => {
  const { page, a } = await atWork();
  page.of("(() => { let now = 0; Date.now = () => (now += 1); })()");
  const draft = await openOne(page, "with a draft");
  page.type("not sent yet");
  const picture = await openOne(page, "with a picture");
  page.of(PICTURE);
  const asks = await openOne(page, "with a question");
  asks.keep(system("ask", { id: "q1", question: { kind: "choice", title: "Which?", options: ["one", "two"], allow_other: false } }));
  const rests = await openOne(page, "the first that rests");
  const others = [await openOne(page, "the second"), await openOne(page, "the third")];
  assert.equal(page.list().length, 7);
  others.push(await openOne(page, "the eighth"));
  assert.equal(rests.readyState, 1);
  others.push(await openOne(page, "the ninth"));
  assert.equal(page.list().length, 8);
  assert.equal(rests.readyState, 3, "it was on the screen longest ago");
  for (const line of [a, draft, picture, asks, ...others]) assert.equal(line.readyState, 1);
  show(page, "with a draft");
  assert.equal(page.$("prompt").value, "not sent yet");
});

test("the agent is told that the person was away with the message that starts its next turn", async () => {
  const { page, a } = await atWork();
  a.keep(reply("Done."), ...ended);
  await openOne(page, "How do I run it?");
  // Somebody else gives it something to do meanwhile.
  a.keep(dashboard("sent", { id: "of-the-phone", text: "and the docs", delivery: "line_up" }), user("and the docs"));
  show(page, "Fix the limiter");
  await say(page, "not the old ones");
  assert.equal(a.got.at(-1).came_back, undefined, "it has the same prompt until it is done");
  takes(a);
  a.keep(reply("Done, too.", "msg_2"), ...ended);
  await say(page, "and now the tests");
  assert.equal(a.got.at(-1).came_back, true);
});

test("without a model that is connected the message stays in the box", async () => {
  const page = openPage();
  await page.settle();
  const a = page.line().open({ chat: "chat-a" }, caughtUp);
  page.of("providersState = { models: [] }; globalThis.RecodeAgentReady = { connectedAccounts: () => [] }");
  await say(page, "Fix the limiter");
  assert.equal(page.$("prompt").value, "Fix the limiter");
  // The words of a button are not in the box yet.
  await page.of("submitPromptText('Explore the code')");
  assert.equal(page.$("prompt").value, "Explore the code\n\nFix the limiter");
  assert.equal(page.rows(".entry.user").length, 0);
  assert.equal(a.got.length, 0);
});

test("what was pasted into a box is still with its words when another project is opened", async () => {
  const { page } = await withSecond();
  page.page.RecodeComposerContext.changeTraces([{ id: "one", raw: "Error: of the second" }]);
  show(page, "Fix the limiter");
  page.page.RecodeComposerContext.changeTraces([{ id: "two", raw: "Error: of the first" }]);
  page.page.recodeForgetOtherChats();
  const now = page.page.RecodeComposerContext.getPastedTraces();
  assert.deepEqual([...now].map(({ raw }) => raw), ["Error: of the first", "Error: of the second"]);
});

test("a saved conversation that loads slowly does not take the screen from the chat that was chosen since", async () => {
  let give;
  const { page } = await withSecond({
    answers: { "POST /api/takes/take-9/resume": () => new Promise((done) => { give = () => done({ chat: "chat-9", take: { id: "take-9" }, messages: [] }); }) },
  });
  page.page.recodeResumeTake("take-9");
  show(page, "Fix the limiter");
  page.type("and the tests");
  give();
  await page.settle();
  page.line().open({ chat: "chat-9", take_id: "take-9" });
  page.line().keep(user("An old question"), reply("An old answer"));
  page.line().say(system("idle"), caughtUp);
  await page.pass(50);
  assert.equal(page.$("prompt").value, "and the tests");
  assert.match(page.thread(), /Fix the limiter/);
  show(page, "An old question");
  assert.match(page.thread(), /An old answer/);
});

test("a message waits for the connection that was made last", async () => {
  const page = openPage();
  await page.settle();
  const first = page.line().open({ chat: "chat-a" });
  // Another conversation is in the chat before the page has all of this one.
  first.say(dashboard("replaced", { take_id: "take-2" }));
  await page.settle();
  const second = page.line().open({ chat: "chat-a", take_id: "take-2", resumed: false });
  assert.notEqual(second, first);
  await say(page, "Go on");
  assert.deepEqual(messages(second), [], "what was said before comes first");
  second.keep(user("An old question"), reply("An old answer"));
  second.say(system("idle"), caughtUp);
  await page.settle();
  assert.deepEqual(messages(second), ["Go on"]);
  assert.match(page.thread(), /An old answer[^]*Go on/);
});

test("what another chat changes one after the other is said in one place", async () => {
  const { page, a } = await atWork();
  const changed = (chat, ...files) => dashboard("changed_elsewhere", { chat, files, more: false });
  const said = () => page.rows(".entry.warning").map((row) => row.textContent);
  a.keep(changed("chat-1", "src/a.rs"), changed("chat-1", "src/b.rs"), changed("chat-1", "src/a.rs"));
  assert.equal(said().length, 1);
  assert.match(said()[0], /src\/a\.rs and 1 more[^]*src\/a\.rs, src\/b\.rs/);
  a.keep(changed("chat-2", "src/a.rs"));
  assert.equal(said().length, 2, "another chat is another thing");
  a.keep(reply("I read them again."), reply("And go on.", "msg_2"), changed("chat-2", "src/b.rs"));
  assert.equal(said().length, 3, "it stands where the agent was by then");
  assert.ok(entryOf(page, "Fix the limiter"));
});
