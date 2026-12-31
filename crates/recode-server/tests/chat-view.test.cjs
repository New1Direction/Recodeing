"use strict";

// The chat as a person meets it: what stands where, what it says, and what one press of a button does.
const test = require("node:test");
const assert = require("node:assert/strict");
const { atWork, dashboard, openPage, reply, say, system, takes, user, withSecond } = require("./whole_page.cjs");

const ended = [system("turn_finished", { stop_reason: "end_turn" }), system("idle")];
const caughtUp = dashboard("caught_up", { working: false });
const DETAIL = "```sh\ngh pr list\n```\nin `/work/shop`\n\nWhy you are being asked:\n- it asks to run outside the sandbox\n";
const ALWAYS = "Always allow gh outside the sandbox";
const NETWORK = "Allow the network in this folder";
const permission = (options, title = "Run this command outside the sandbox?") =>
  system("ask", { id: "q1", question: { kind: "permission", title, detail: DETAIL, options, allow_other: false } });

/** A new page with an empty chat on the screen. */
async function emptyChat(more) {
  const page = openPage(more);
  await page.settle();
  const line = page.line().open({ chat: "chat-a" }, caughtUp);
  await page.pass(50);
  return { page, line };
}

test("Stop stops the agent at once and asks nothing", async () => {
  const { page, a } = await atWork();
  let asked = 0;
  page.page.confirm = () => (asked += 1, false);
  page.$("cut").click();
  assert.deepEqual([asked, a.got.at(-1).type], [0, "stop_turn"]);
});

test("a first step is in the message box, ready to be sent", async () => {
  const { page } = await emptyChat();
  assert.equal(page.$("composer").classList.contains("has-input"), false);
  page.document.querySelector("#suggestions .suggestion").click();
  assert.match(page.$("prompt").value, /this project/);
  assert.equal(page.$("composer").classList.contains("has-input"), true);
});

test("Edit puts the message back in the box, ready to be sent", async () => {
  const { page } = await atWork("Fix the limiter");
  const edit = page.rows(".entry.user")[0].querySelectorAll("button").find((one) => one.textContent === "Edit");
  edit.click();
  assert.equal(page.$("prompt").value, "Fix the limiter");
  assert.equal(page.$("composer").classList.contains("has-input"), true);
});

test("a question of the agent stands between the thread and the message box", async () => {
  const { page } = await emptyChat();
  const parts = page.$("session-view").children;
  const at = (one) => parts.indexOf(one);
  const thread = at(page.document.querySelector(".timeline-frame"));
  assert.ok(thread >= 0 && at(page.$("question")) > thread, "after the thread");
  assert.ok(at(page.$("question")) < at(page.$("composer")), "before the message box");
});

test("the key that stands on an answer gives that answer", async () => {
  for (const options of [["Allow once", NETWORK, ALWAYS, "Deny"], ["Allow once", ALWAYS, "Deny"], ["Allow once", "Deny"]]) {
    for (const wanted of options) {
      const { page, a } = await atWork();
      page.page.CSS = { escape: String };
      page.load("agent-ready.js");
      a.keep(permission(options));
      page.$("prompt").blur();
      page.changed(page.$("question-options"));
      const button = page.$("question-options").children.find((one) => one.textContent.startsWith(wanted));
      const shown = button.querySelector("kbd").textContent;
      const press = { "⌘↵": { key: "Enter", metaKey: true }, Esc: { key: "Escape" } }[shown] ?? { key: shown.toLowerCase() };
      page.document.dispatchEvent(new page.page.Event("keydown", { bubbles: true, ...press }));
      assert.deepEqual([shown, a.got.at(-1).type, a.got.at(-1).value], [shown, "answer", wanted]);
    }
  }
});

test("a question says in plain words how far each answer goes", async () => {
  const { page, a } = await atWork();
  a.keep(permission(["Allow once", ALWAYS, "Deny"]));
  const said = page.$("question").textContent;
  assert.doesNotMatch(said, /PERMISSION|QUESTION|DECISION|complete proposed call/);
  assert.match(page.$("question-hint").textContent, /only this one.*every gh command in this project/);
  assert.equal(page.$("question-ways").hidden, false, "the way to fewer questions is there");
});

test("why the agent asks is a list, and closing a permission question is saying no", async () => {
  const { page, a } = await atWork();
  a.keep(permission(["Allow once", "Deny"]));
  const [why] = page.$("question").querySelectorAll(".review-item");
  assert.equal(why.textContent, "- it asks to run outside the sandbox");
  assert.deepEqual(page.$("question-options").children.map((one) => one.textContent), ["Allow once", "Deny"]);
});

test("the network can be allowed for the folder in the question itself", async () => {
  for (const [between, said] of [
    [[NETWORK], /only this one.*in this folder.*stay in the sandbox\.$/],
    [[NETWORK, ALWAYS], /only this one.*in this folder.*stay in the sandbox.*every gh command in this project/],
  ]) {
    const { page, a } = await atWork();
    a.keep(permission(["Allow once", ...between, "Deny"]));
    assert.equal(page.$("question").hidden, false);
    assert.match(page.$("question-hint").textContent, said);
    page.$("question-options").children[1].click();
    assert.equal(a.got.at(-1).value, NETWORK);
  }
});

test("a question that is no permission has no way to fewer questions", async () => {
  const { page, a } = await atWork();
  a.keep(system("ask", { id: "q1", question: { kind: "choice", title: "Which name?", options: ["old", "new"], allow_other: true } }));
  assert.equal(page.$("question-ways").hidden, true);
  assert.equal(page.$("question-hint").hidden, true, "the options say all there is to say");
});

const clock = (ms) => new Date(ms).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });

test("a reply says when it was written, and nothing when nobody knows", async () => {
  const wrote = Date.now() - 3 * 86_400_000;
  const messages = [user("Fix the limiter"), { ...reply("Done.", "msg_1"), created_ms: wrote }, reply("And tested.", "msg_2")];
  const { page } = await emptyChat({ answers: { "POST /api/takes/take-1/resume": () => ({ chat: "chat-5", take: { id: "take-1" }, messages }) } });
  await page.page.recodeResumeTake("take-1");
  await page.settle();
  const line = page.line().open({ chat: "chat-5", take_id: "take-1" });
  if (!page.rows(".entry.assistant").length) line.keep(...messages);
  line.say(caughtUp);
  await page.pass(50);
  const times = () => page.rows(".entry.assistant").map((row) => row.querySelector(".entry-time")?.textContent ?? "");
  assert.equal(times().length, 2);
  assert.ok(times()[0].includes(clock(wrote)) && times()[0] !== clock(wrote), `the day and the time: ${times()[0]}`);
  assert.equal(times()[1], "", "nobody knows when");
  await say(page, "One more");
  takes(line);
  line.keep(reply("Three.", "msg_3"), ...ended);
  await page.pass(50);
  assert.match(times()[2], /^\d{1,2}:\d{2}/, "the time of today");
});

const LAST = { id: "take-7", title: "Fix the limiter", message_count: 4, updated_ms: Date.now() - 7_200_000 };

test("an empty chat offers to go on with the last one, in plain words", async () => {
  const { page } = await emptyChat({ answers: { "GET /api/takes": () => ({ takes: [LAST] }) } });
  const card = page.$("main-chat-card");
  assert.equal(card.hidden, false);
  assert.match(card.textContent, /Go on with your last chat/);
  assert.match(card.textContent, /Fix the limiter/);
  assert.doesNotMatch(card.textContent, /session|resume|→|verified/i);
});

test("a chat that is open is in the list on the left, and not offered again", async () => {
  const { page, b } = await withSecond({ answers: { "GET /api/takes": () => ({ takes: [{ ...LAST, id: "take-a", open: { chat: "chat-a", state: "working" } }] }) } });
  b.say(caughtUp);
  await page.pass(100);
  await page.page.loadSavedTakes?.();
  await page.settle();
  assert.equal(page.$("main-chat-card").hidden, true);
});

test("only an answer that finished has a green tick beside how it ended", async () => {
  const how = {
    Finished: [system("turn_finished", { stop_reason: "end_turn" })],
    Failed: [system("turn_failed", { error_code: "invalid_request", message: "The model refused the request." })],
    Stopped: [system("turn_finished", { stop_reason: "cancelled" })],
  };
  const marks = {};
  for (const [name, end] of Object.entries(how)) {
    const { page, a } = await atWork();
    a.keep(...end, system("idle"));
    await page.pass(300);
    assert.equal(page.$("receipt-status").textContent, name);
    const mark = page.$("receipt").querySelector(".receipt-mark");
    marks[name] = [mark.style.color, mark.querySelector("path").getAttribute("d")];
  }
  assert.deepEqual(Object.values(marks).map(([color]) => color), ["var(--mint)", "var(--coral)", "var(--muted)"]);
  assert.equal(new Set(Object.values(marks).map(([, drawing]) => drawing)).size, 3, "it can be told without colours too");
});
