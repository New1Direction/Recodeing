"use strict";

// The page's side of a fork: which reply it names, and what it shows afterwards. The server's side, and
// what the model is sent, are in crates/recode/tests/fork_dashboard.rs.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { dashboardScript } = require("./page_script.cjs");

/** dashboard.js's fork functions, run against fake page parts. `rows` are the reply ids on the page. */
function forkPage({ rows, live = true, active = false, answer = { ok: true, data: {} } }) {
  const source = dashboardScript();
  const fn = (name) => {
    const start = source.search(new RegExp(`\\n(async )?function ${name}\\(`));
    assert.ok(start > -1, `dashboard.js has ${name}`);
    return source.slice(start, source.indexOf("\n}\n", start) + 2);
  };
  const elements = rows.map((replyId, at) => ({
    at,
    dataset: replyId === null ? {} : { replyId },
    compareDocumentPosition: (other) => (other.at > at ? 4 : 2),
  }));
  const seen = { sent: [], statuses: [], entries: [], shown: null, cleared: 0, listed: 0 };
  const prompt = { value: "", focus() {}, setSelectionRange() {} };
  const ui = {
    prompt,
    project: { textContent: "demo" },
    timeline: { querySelectorAll: () => elements.filter((el) => "replyId" in el.dataset) },
  };
  const page = new Function(
    "ui", "sessionMode", "active", "fetch", "Node", "seen",
    `const apiHeaders = () => ({});
     ${source.match(/^const \w+_CHAR_RE = .*$/gm).join("\n")}
     ${fn("safe")}
     ${fn("asWritten")}
     const setStatus = (title, detail) => { seen.statuses.push([title, detail]); };
     const entry = (...parts) => { seen.entries.push(parts); };
     const showConversation = (data) => { seen.shown = data; };
     const clearTimelineEntries = () => { seen.cleared += 1; };
     const loadSavedTakes = () => { seen.listed += 1; };
     const collectTimelineMessages = () => [{ role: "user", text: "hi" }];
     ${fn("savedReplyAt")}
     ${fn("forkThread")}
     return { forkThread };`,
  )(
    ui,
    live ? "live" : "demo",
    active,
    async (url, options) => {
      seen.sent.push([url, JSON.parse(options.body)]);
      return { ok: answer.ok, status: answer.ok ? 200 : 409, json: async () => answer.data };
    },
    { DOCUMENT_POSITION_FOLLOWING: 4 },
    seen,
  );
  return { fork: (at, note) => page.forkThread(at === null ? null : elements[at], note), seen, prompt };
}

test("a fork names the reply it was asked for, and a row that is not saved the one before it", async () => {
  const rows = ["msg_1", null, "msg_2", "", null, "msg_3"];
  // The second and fifth are the Librarian's. The fourth is a helper's.
  for (const [at, message] of [[0, "msg_1"], [1, "msg_1"], [2, "msg_2"], [3, "msg_2"], [4, "msg_2"], [5, "msg_3"]]) {
    const { fork, seen } = forkPage({ rows });
    await fork(at, "");
    assert.deepEqual(seen.sent, [["/api/takes/fork", { title: "", message }]], `row ${at}`);
  }
  // With no saved reply before it there is nothing to name, and the server says so. It never becomes
  // a fork of the whole conversation.
  const { fork, seen } = forkPage({ rows: [null, "msg_1"], answer: { ok: false, data: { message: "Not in it." } } });
  await fork(0, "");
  assert.equal(seen.sent[0][1].message, "none");
  assert.equal(seen.shown, null);
  assert.equal(seen.entries[0][3], "Not in it.");
});

test("/fork copies the whole conversation, shows the copy, and leaves the note to send", async () => {
  const data = { take: { id: "tk_2" }, messages: [{ type: "assistant" }] };
  const { fork, seen, prompt } = forkPage({ rows: ["msg_1"], answer: { ok: true, data } });
  await fork(null, "try Redis");
  assert.deepEqual(seen.sent, [["/api/takes/fork", { title: "try Redis" }]]);
  assert.deepEqual(seen.shown, data);
  assert.equal(prompt.value, "try Redis");
  assert.equal(seen.listed, 1, "the list of saved conversations has the copy");
  assert.match(seen.statuses.at(-1).join(" "), /Forked.*original is saved/);
});

test("nothing is sent while the agent works, and a refusal leaves the page as it is", async () => {
  const busy = forkPage({ rows: ["msg_1"], active: true });
  await busy.fork(0, "");
  assert.deepEqual(busy.seen.sent, []);
  assert.match(busy.seen.statuses[0][1], /Wait for the agent/);

  const refused = forkPage({ rows: ["msg_1"], answer: { ok: false, data: { message: "Cut off." } } });
  await refused.fork(0, "");
  assert.equal(refused.seen.shown, null);
  assert.equal(refused.prompt.value, "");
  assert.equal(refused.seen.entries[0][3], "Cut off.");
});

test("the demo, which saves nothing, still starts from an excerpt", async () => {
  const answer = { ok: true, data: { seed_prompt: "- User: hi" } };
  const { fork, seen, prompt } = forkPage({ rows: ["msg_1"], live: false, answer });
  await fork(null, "and then");
  assert.deepEqual(seen.sent[0][1].messages, [{ role: "user", text: "hi" }]);
  assert.equal(seen.cleared, 1);
  assert.equal(prompt.value, "- User: hi\nFocus: and then");
});

test("an excerpt keeps joined emoji, and shows what can steer a terminal", async () => {
  const answer = { ok: true, data: { seed_prompt: "- User: 👩\u200D💻 \u001b[2J" } };
  const { fork, prompt } = forkPage({ rows: ["msg_1"], live: false, answer });
  await fork(null, "");
  assert.equal(prompt.value, "- User: 👩\u200D💻 \\u{001b}[2J");
});

test("each saved reply on the page knows its id, and a helper's has none", () => {
  const source = dashboardScript();
  const start = source.indexOf("\nfunction renderStoredOrLiveMessage(");
  const body = source.slice(start, source.indexOf("\n}\n", start) + 2);
  const row = () => ({ dataset: {}, classList: { remove() {} }, querySelector: () => null });
  const made = [];
  const streaming = { textEl: null, thinkingEl: null };
  const render = new Function(
    "streaming", "entry",
    `const safe = String, ralphState = {}, writeReply = () => {};
     const flushStreamingNow = () => {}, resetStreaming = () => {}, timeOf = () => {}, catchingUp = false;
     ${body}
     return renderStoredOrLiveMessage;`,
  )(streaming, () => { made.push(row()); return made.at(-1); });
  const reply = (id, parent = null) => ({
    type: "assistant",
    message: { id, content: [{ type: "text", text: "Done." }] },
    parent_tool_use_id: parent,
  });
  // One that was written as it arrived, and one that was not, such as after a reload.
  const live = row();
  streaming.textEl = live;
  render(reply("msg_1"));
  render(reply("msg_2"));
  render(reply("msg_3", "toolu_1"));
  assert.equal(live.dataset.replyId, "msg_1");
  assert.deepEqual(made.map((el) => el.dataset.replyId), ["msg_2", ""]);
});
