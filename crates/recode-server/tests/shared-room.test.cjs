"use strict";
// A shared chat as its guest sees it: what they write stays while the rest is drawn again, and what went wrong is said.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");
const { Event, smallDocument } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

const STEP = (step, file) => ({ step, path: file, chapter: "Core", headline: `What ${file} does now`, narrative: "It rounds.", anchor_line: 8, added: 1, removed: 0, hunks: [{ header: "@@ -7,1 +7,2 @@", lines: [" const cents = 3;", `+round(${step})`] }] });
const ROOM = {
  title: "shop", project_name: "shop", range: "main..HEAD", permission: "co_steer", peers: [{ name: "Ann" }],
  messages: [{ role: "user", author: "Host", text: "Round the prices" }, { role: "co_steer", author: "Ann", text: "Try floor()", pending_steer: true }],
  tour: { overview: "Two files changed.", steps: [STEP(1, "src/price.mjs"), STEP(2, "src/tax.mjs")] },
  comments: [{ author: "Ann", path: "src/price.mjs", line: 8, body: "Round down" }],
};

async function open(answers = {}) {
  const document = smallDocument('<html><head></head><body><main id="mp-shared-root"></main></body></html>');
  document.readyState = "complete";
  let heard;
  const asked = [];
  const answer = { "GET ": () => ROOM, ...answers };
  const context = vm.createContext({
    document, console, setInterval() {}, setTimeout() {}, location: { pathname: "/shared/mp_1" }, localStorage: { getItem: () => null, setItem() {} },
    EventSource: class { constructor() { heard = this; } },
    fetch: async (url, { method, body } = {}) => {
      const what = `${method} ${url.replace("/api/multiplayer/public/mp_1", "")}`;
      asked.push({ what, body: body && JSON.parse(body) });
      const { code = 200, ...said } = (answer[what] ?? (() => ({})))();
      return { ok: code < 300, status: code, json: async () => said };
    },
  });
  for (const name of ["diff-view.js", "shared-room.js"]) vm.runInContext(fs.readFileSync(path.join(__dirname, "../ui", name), "utf8"), context);
  const settle = async () => { for (let i = 0; i < 20; i += 1) await new Promise((done) => setImmediate(done)); };
  await settle();
  const root = document.getElementById("mp-shared-root");
  return { root, asked, settle, news: async () => { heard.onmessage(); await settle(); } };
}
const send = (form) => form.dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));

test("what a guest is writing stays when something new comes in", async () => {
  const { root, news } = await open();
  const [suggestion, comment] = root.querySelectorAll("textarea");
  suggestion.value = "Half a sugg";
  comment.value = "Half a comm";
  suggestion.focus();
  await news();
  const [now, then] = root.querySelectorAll("textarea");
  assert.deepEqual([now.value, then.value], ["Half a sugg", "Half a comm"]);
  assert.equal(root.ownerDocument.activeElement, now, "the cursor is where it was");
});

test("a suggestion that does not arrive is said, and stays in its box", async () => {
  const { root, settle } = await open({ "POST /messages": () => ({ code: 429, message: "Too many messages." }) });
  const [suggestion] = root.querySelectorAll("textarea");
  suggestion.value = "Try floor()";
  send(suggestion.closest("form"));
  await settle();
  assert.equal(suggestion.value, "Try floor()");
  assert.match(root.textContent, /Too many messages\./);
});

test("a comment goes to the file and the line that are on the screen", async () => {
  const { root, asked, settle } = await open();
  root.querySelectorAll("button").find((one) => one.textContent === "2. tax.mjs").click();
  await settle();
  const comment = root.querySelectorAll("textarea")[1];
  comment.value = "And the tax?";
  send(comment.closest("form"));
  await settle();
  const { body } = asked.find((one) => one.what === "POST /comments");
  assert.deepEqual([body.path, body.line, body.body], ["src/tax.mjs", 8, "And the tax?"]);
  assert.equal(comment.value, "");
});

test("a guest sees the lines as the host does, with their numbers and without buttons that are not for them", async () => {
  const { root } = await open();
  const rows = root.querySelectorAll(".diff-row");
  assert.deepEqual(rows.map((row) => [row.querySelector(".diff-number").textContent, row.querySelector(".diff-text").textContent]), [["7", "const cents = 3;"], ["8", "round(1)"]]);
  assert.equal(root.querySelector(".diff").querySelectorAll("button").length, 0);
});

test("the page of a guest is written like the rest of the app", async () => {
  const { root } = await open();
  assert.deepEqual(oddWords(root), []);
  for (const field of root.querySelectorAll("input, textarea")) assert.ok(field.closest("label")?.querySelector("span")?.textContent, field.placeholder);
});
