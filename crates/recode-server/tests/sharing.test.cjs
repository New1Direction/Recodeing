"use strict";
// Sharing a chat: what the host sees of it, and what stays as it was.
const assert = require("node:assert/strict");
const test = require("node:test");
const { dashboard, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");

const ROOM = {
  id: "r1", token: "mp_1", share_path: "/shared/mp_1", title: "shop", range: "working", permission: "co_steer", peer_count: 1,
  comments: [{ author: "Ann", path: "src/price.mjs", line: 8, body: "Round down" }], pending_steers: [{ author: "Bo", text: "Try floor()" }],
};

async function open(answers = {}) {
  const shown = openPage({ answers: { "GET /api/multiplayer/rooms": () => ({ rooms: [ROOM] }), ...answers } });
  await shown.settle();
  shown.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  shown.load("multiplayer.js");
  await shown.pass(50);
  const sheet = () => shown.document.querySelector(".sheet");
  const press = async (name, at = 0) => {
    const button = sheet().querySelectorAll("button").filter((one) => one.textContent === name)[at];
    assert.ok(button, `there is no "${name}" in "${sheet().textContent}"`);
    button.click();
    await shown.settle();
  };
  const share = shown.page.RecodeMultiplayer;
  return { ...shown, sheet, press, share, sent: (what) => shown.asked.filter((one) => one.what === what) };
}

test("a suggestion goes into the message box, below what was written there", async () => {
  const shown = await open({ "POST /api/multiplayer/rooms/r1/ack-steer": () => ({ ok: true }) });
  shown.type("My own words");
  await shown.share.openShareModal();
  await shown.press("Put it in the message box");
  assert.equal(shown.$("prompt").value, "My own words\n\n[Teammate Bo]: Try floor()");
  assert.equal(shown.sheet(), null);
});

test("what the server refuses is said at the chat it is about", async () => {
  const shown = await open({ "POST /api/multiplayer/rooms/r1/sync": () => ({ code: 500, message: "The changes could not be read." }) });
  await shown.share.openShareModal();
  await shown.press("Update");
  const wrong = shown.sheet().querySelector("article .sheet-wrong");
  assert.equal(wrong.hidden, false);
  assert.equal(wrong.textContent, "The changes could not be read.");
});

test("a comment on a line makes no link before it is sent", async () => {
  const shown = await open({
    "GET /api/multiplayer/rooms": () => ({ rooms: [] }),
    "POST /api/multiplayer/rooms": () => ({ room: ROOM }),
    "POST /api/multiplayer/public/mp_1/comments": () => ({ ok: true }),
  });
  await shown.share.openCommentSheet({ path: "src/price.mjs", line: 8, range: "working" });
  assert.match(shown.sheet().textContent, /This also makes a link to this chat/);
  assert.equal(shown.sent("POST /api/multiplayer/rooms").length, 0);
  shown.sheet().querySelector("textarea").value = "Round down";
  shown.sheet().querySelector("form").dispatchEvent(new Event("submit", { cancelable: true }));
  await shown.settle();
  assert.equal(shown.sent("POST /api/multiplayer/rooms").length, 1);
  const { body } = shown.sent("POST /api/multiplayer/public/mp_1/comments")[0];
  assert.deepEqual([body.path, body.line, body.body], ["src/price.mjs", 8, "Round down"]);
});
