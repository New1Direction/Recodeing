"use strict";

// The sheet for talking to the agent, for links to this chat, for notifications, and for what an agent sees of the screen.
const test = require("node:test");
const assert = require("node:assert/strict");
const { choose, openWith, refused, words } = require("./at_the_page.cjs");
const { messages } = require("./whole_page.cjs");
const { oddWords } = require("./writing.cjs");

const SHARES = [
  { id: "share_1", label: "Reviewer", role: "viewer", scope: "session", expires_ms: 1_800_000_000_000, revoked: false },
  { id: "share_2", label: "Old one", role: "editor", scope: "session", expires_ms: 1_800_000_000_000, revoked: true },
];
const SEES = { supported_platform: true, enabled: true, env_override: false, allowed_apps: ["Notes"], windows: [{ id: 1 }] };

/** The sheet at one of its pages. */
async function voice(name = "", answers = {}) {
  const page = await openWith(["voice-orb.js"], { "GET /api/shares": () => ({ shares: SHARES }), "GET /api/computer-use/status": () => SEES, "GET /api/push/config": () => ({}), ...answers });
  let ear = null;
  page.page.SpeechRecognition = class {
    start() { ear = this; }
    stop() { this.onend?.(); }
    abort() { this.isOff = true; this.onend?.(); }
  };
  const hear = (text) => ear.onresult({ resultIndex: 0, results: [Object.assign([{ transcript: text }], { isFinal: true })] });
  await page.page.RecodeRoamVoice.open();
  await page.settle();
  if (name) await page.press(name);
  return { ...page, hear, ear: () => ear, read: () => words(page.sheet()) };
}

for (const name of ["Voice", "Sharing", "Notifications", "Windows"]) {
  test(`${name}: named fields and the words of the rest of the page`, async () => {
    const { sheet } = await voice(name);
    assert.equal(sheet().querySelector("h2").textContent, "Voice, sharing and notifications");
    assert.deepEqual(oddWords(sheet()), []);
    for (const field of sheet().querySelectorAll("input, select")) assert.ok(field.closest("label").querySelector("span").textContent);
    assert.ok(sheet().querySelectorAll("button.primary").filter((one) => !one.closest("[hidden]")).length <= 1);
  });
}

test("what was heard goes into the chat, and what is being written stays", async () => {
  const { press, hear, type, line, $, read, settle } = await voice();
  type("and then the prices");
  await press("Talk");
  assert.match(read(), /Listening\./);
  hear("Make it green");
  await press("Stop listening");
  await settle();
  assert.deepEqual(messages(line()), ["Make it green"]);
  assert.equal($("prompt").value, "and then the prices");
  assert.match(read(), /Sent to the chat\./);
});

test("a sheet that is closed does not listen on, and sends nothing", async () => {
  const { press, hear, ear, page, line, settle } = await voice();
  await press("Talk");
  hear("Make it green");
  page.closeSheet();
  await settle();
  assert.equal(ear().isOff, true);
  assert.deepEqual(messages(line()), []);
});

test("a sheet that is opened again listens as the first did", async () => {
  const { press, page, read } = await voice();
  await page.RecodeRoamVoice.open();
  await press("Talk");
  assert.match(read(), /Listening\./);
});

test("why nothing was heard is said", async () => {
  const { press, ear, read, page } = await voice();
  for (const [error, said] of [["not-allowed", /may not use the microphone/], ["no-speech", /Nothing was heard\./], ["network", /does not answer/]]) {
    await press("Talk");
    ear().onerror({ error });
    ear().onend();
    assert.match(read(), said);
  }
  page.SpeechRecognition = undefined;
  await press("Talk");
  assert.match(read(), /This browser cannot listen\./);
});

test("a link is made for what was chosen, and shown once with what it lets people do", async () => {
  const { press, field, sent, read, sheet } = await voice("Sharing", { "POST /api/shares": () => ({ share_url: "https://box.example.net/#key" }) });
  assert.doesNotMatch(read(), /Old one/);
  field("Name of the link").value = "Colleague";
  choose(field("Who has it may"), "participant");
  await press("Make link");
  assert.deepEqual(sent("POST /api/shares"), [{ label: "Colleague", role: "participant", scope: "session", ttl_secs: 86400 }]);
  assert.match(read(), /https:\/\/box\.example\.net\/#key.*shown only now/);
  assert.deepEqual(oddWords(sheet()), []);
});

test("links that cannot be read, made or stopped say why", async () => {
  const { press, wrong } = await voice("Sharing", { "POST /api/shares": refused("There are too many links."), "DELETE /api/shares/share_1": refused("It is gone.") });
  await press("Make link");
  assert.equal(wrong(), "There are too many links.");
  await press("Stop sharing");
  assert.equal(wrong(), "It is gone.");
  assert.equal((await voice("Sharing", { "GET /api/shares": refused("The list could not be read.") })).wrong(), "The list could not be read.");
});

test("notifications that the browser refuses are not on, and the ones that it allows come", async () => {
  const { press, wrong, page, read } = await voice("Notifications");
  assert.match(read(), /This browser cannot show notifications\./);
  page.closeSheet();
  const shown = [];
  let answer = "denied";
  page.Notification = class { constructor(title) { shown.push(title); } static requestPermission = async () => (page.Notification.permission = answer); };
  await page.RecodeRoamVoice.open();
  await press("Notifications");
  await press("Turn on notifications");
  assert.match(wrong(), /The browser does not allow notifications/);
  answer = "granted";
  await press("Turn on notifications");
  assert.match(read(), /Notifications are on while this page is open\./);
  page.notifyUser("Done", "The tests pass.");
  assert.deepEqual(shown, ["Done"]);
});

test("an agent sees windows only when it may, and what cannot be changed here says so", async () => {
  let now = SEES;
  const answers = { "GET /api/computer-use/status": () => now, "POST /api/computer-use/toggle": ({ body }) => { now = { ...now, ...body }; return { ok: true }; } };
  const { press, sent, read } = await voice("Windows", answers);
  assert.match(read(), /It is allowed, for windows of Notes\. 1 window is open now\./);
  await press("Do not allow it");
  assert.deepEqual(sent("POST /api/computer-use/toggle"), [{ enabled: false, allowed_apps: ["Notes"] }]);
  assert.match(read(), /It is not allowed\./);
  const forced = await voice("Windows", { "GET /api/computer-use/status": () => ({ ...SEES, env_override: true }) });
  assert.match(forced.read(), /RECODE_COMPUTER_USE=1/);
  assert.equal(forced.named("Do not allow it"), undefined, "a press would change nothing");
  const refuses = await voice("Windows", { "POST /api/computer-use/toggle": refused("The setting could not be saved.", 500) });
  await refuses.press("Do not allow it");
  assert.equal(refuses.wrong(), "The setting could not be saved.");
});

test("a text that was shared to the app is added to what is in the box", async () => {
  const page = await openWith([]);
  page.type("My draft");
  page.page.location.search = "?shared_title=Look&shared_url=https%3A%2F%2Fexample.com&kept=1";
  const addresses = [];
  page.page.history.replaceState = (state, title, url) => addresses.push(url);
  page.load("voice-orb.js");
  assert.equal(page.$("prompt").value, "My draft\n\nLook\nhttps://example.com");
  assert.match(addresses[0], /\?kept=1/, "a page that is loaded again does not add it twice");
});
