"use strict";

// History: the past chats, a search in what was said in them, and their export.
const test = require("node:test");
const assert = require("node:assert/strict");
const { atWork, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

const HOUR = 3_600_000;
const take = (id, title, more = {}) => ({
  id, title, preview: title, model: "anthropic/claude-sonnet-5-6", message_count: 12, updated_ms: Date.now() - 3 * HOUR,
  rl_grade: "unverified", verified_pass: false, open: null, ...more,
});
const LIMITER = take("tk_1", "Fix the limiter", { verified_pass: true, rl_grade: "verified_pass" });
const PRICES = take("tk_2", "Round the prices", { message_count: 1, rl_grade: "verified_fail" });
const FOUND = { ...LIMITER, excerpt: "the limiter was off by one" };
const ELSEWHERE = take("tk_3", "Write about the limiter", { folder: "/work/notes", excerpt: "a Limiter counts requests" });
const LISTS = {
  "GET /api/takes": () => ({ takes: [LIMITER, PRICES] }),
  "GET /api/takes?q=limiter": () => ({ takes: [FOUND] }),
  "GET /api/takes?q=limiter&everywhere=true": () => ({ takes: [FOUND, ELSEWHERE] }),
};
const EXPORTS = {
  ok: true, vault_dir: "/Users/x/Documents/Recodeing-Traces", exporting: false,
  config: { enabled: false, cadence_days: 3, license: "commercial-lab", anonymize_paths: true, scrub_pii: true, only_new: true },
  stats: { total_takes: 42, pending_takes: 3 },
  bundles: [{ filename: "recode-traces-1.zip", size_bytes: 1_300_000, trace_count: 7, created_ms: Date.now() - 2 * HOUR }],
};
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();

async function history(answers = {}) {
  const { page } = await atWork("Hello", { answers: { ...LISTS, "GET /api/traces/vault": () => EXPORTS, ...answers } });
  page.page.loadPart = async () => {};
  page.load("history.js");
  page.$("nav-sessions").click();
  await page.settle();
  return page;
}
const rows = (page) => page.$("history-list").querySelectorAll("button");
async function look(page, text) {
  page.$("history-words").value = text;
  page.$("history-words").dispatchEvent(new Event("input", { bubbles: true }));
  await page.pass(300);
}
async function everywhere(page) {
  page.$("history-everywhere").checked = true;
  page.$("history-everywhere").dispatchEvent(new Event("change", { bubbles: true }));
  await page.settle();
}
const asked = (page, what) => page.asked.filter((one) => one.what === what);
const sheet = (page) => page.document.querySelector(".sheet");
const press = (scope, name) => {
  const button = scope.querySelectorAll("button").find((one) => words(one) === name);
  assert.ok(button, `there is no "${name}" in "${words(scope).slice(0, 300)}"`);
  button.click();
};
const command = async (page, name, args = "") => {
  await page.page.executeSlashCommand({ name, args });
  await page.pass(300);
};
const send = (page) => sheet(page).querySelector("form").dispatchEvent(new Event("submit", { cancelable: true }));

test("a past chat says when it was, with which model, and how its checks ended", async () => {
  const page = await history();
  assert.deepEqual(rows(page).map((one) => one.querySelectorAll("strong, .bots-pill, .history-about").map(words)), [
    ["Fix the limiter", "Checks passed", "3h ago, Claude Sonnet 5.6, 12 messages"],
    ["Round the prices", "Checks failed", "3h ago, Claude Sonnet 5.6, 1 message"],
  ]);
  assert.deepEqual(oddWords(page.$("saved-sessions-view")), []);
});

test("a past chat opens where the chats are", async () => {
  const page = await history({ "POST /api/takes/tk_2/resume": () => ({ chat: "chat-old" }) });
  rows(page)[1].click();
  await page.settle();
  assert.equal(asked(page, "POST /api/takes/tk_2/resume").length, 1);
  assert.equal(page.$("session-view").hidden, false);
});

test("words narrow the list as they are typed, and are marked where they stand", async () => {
  const page = await history();
  await look(page, "limiter");
  assert.equal(rows(page).length, 1);
  assert.match(words(rows(page)[0]), /the limiter was off by one$/);
  assert.deepEqual(rows(page)[0].querySelectorAll("mark").map(words), ["limiter"]);
  await look(page, "");
  assert.equal(rows(page).length, 2);
});

test("an answer that comes late does not take the place of a newer one", async () => {
  let answerOld;
  const page = await history({ "GET /api/takes?q=lim": () => new Promise((done) => { answerOld = done; }) });
  await look(page, "lim");
  await look(page, "limiter");
  assert.equal(rows(page).length, 1);
  answerOld({ takes: [LIMITER, PRICES] });
  await page.settle();
  assert.equal(rows(page).length, 1);
});

test("a chat of another folder says so, and opens together with its folder", async () => {
  const order = [];
  const page = await history({
    "POST /api/workspaces/switch": ({ body }) => { order.push(body.path); return { current: "/work/notes", current_name: "notes", recent: [] }; },
    "POST /api/takes/tk_3/resume": () => { order.push("tk_3"); return { chat: "chat-old" }; },
  });
  await look(page, "limiter");
  await everywhere(page);
  assert.match(words(rows(page)[1]), /In notes, 3h ago/);
  assert.deepEqual(rows(page)[1].querySelectorAll("mark").map(words), ["Limiter"]);
  rows(page)[1].click();
  await page.settle();
  assert.deepEqual(order, ["/work/notes", "tk_3"]);
});

test("a folder that cannot be opened leaves the list and says why", async () => {
  const page = await history({ "POST /api/workspaces/switch": () => ({ code: 400, message: "The folder is not there any more." }) });
  await look(page, "limiter");
  await everywhere(page);
  rows(page)[1].click();
  await page.settle();
  assert.equal(page.$("saved-sessions-view").hidden, false);
  assert.match(words(page.$("magic-toast-stack")), /The folder is not there any more\./);
  assert.equal(asked(page, "POST /api/takes/tk_3/resume").length, 0);
});

test("when nothing is found, or cannot be, the screen says what helps", async () => {
  const page = await history({
    "GET /api/takes?q=nowhere": () => ({ takes: [] }),
    "GET /api/takes?q=%2Fa+%28%2F": () => ({ code: 400, message: "This is not a pattern: missing )" }),
  });
  await look(page, "nowhere");
  assert.match(words(page.$("saved-sessions-view")), /Nothing found/);
  assert.match(words(page.$("history-list")), /All folders/);
  await look(page, "/a (/");
  assert.match(words(page.$("history-note")), /This is not a pattern: missing \)/);
  await look(page, "limiter");
  assert.equal(page.$("history-note").hidden, true);
});

test("a History without chats begins like every other empty screen", async () => {
  const page = await history({ "GET /api/takes": () => ({ takes: [] }) });
  const empty = page.$("history-list").querySelector(".screen-empty");
  assert.match(words(empty), /No chats yet/);
  assert.equal(empty.querySelector("button").textContent, "New chat");
});

// ---- the export -------------------------------------------------------------------------------------

test("the sheet for an export takes the new chats, and says what is in the file and where it is", async () => {
  let sent;
  const bundle = { filename: "recode-traces-2.zip", size_bytes: 2048, trace_count: 3 };
  const page = await history({
    "POST /api/traces/vault/export": ({ body }) => { sent = body; return { exported: true, bundle, status: { ...EXPORTS, stats: { total_takes: 42, pending_takes: 0 }, bundles: [bundle, ...EXPORTS.bundles] } }; },
  });
  press(page.$("saved-sessions-view"), "Export chats");
  await page.settle();
  assert.equal(sheet(page).querySelector("h2").textContent, "Export chats");
  assert.deepEqual(oddWords(sheet(page)), []);
  for (const field of sheet(page).querySelectorAll("input, select")) assert.ok(words(field.closest("label")));
  assert.match(words(sheet(page)), /recode-traces-1\.zip ?7 chats, 1\.24 MB, 2h ago/);
  assert.match(words(sheet(page)), /\/Users\/x\/Documents\/Recodeing-Traces/);
  assert.deepEqual(sheet(page).querySelector("select").querySelectorAll("option").map(words), ["The 3 that are new or have changed", "All 42"]);
  send(page);
  await page.settle();
  assert.deepEqual(sent, { only_new: true });
  assert.match(words(sheet(page).querySelector("[role=status]")), /Saved 3 chats in recode-traces-2\.zip, 2\.0 KB\./);
  assert.match(words(sheet(page)), /recode-traces-2\.zip.*recode-traces-1\.zip/);
});

test("an export that fails says why and can be tried again", async () => {
  const page = await history({ "POST /api/traces/vault/export": () => ({ code: 500, message: "The disk is full." }) });
  press(page.$("saved-sessions-view"), "Export chats");
  await page.settle();
  send(page);
  await page.settle();
  assert.equal(words(sheet(page).querySelector("[role=alert]")), "The disk is full.");
  assert.equal(sheet(page).querySelector("button[type=submit]").disabled, false);
});

test("what is taken out of an export, and how often one is made, is kept at once", async () => {
  const kept = [];
  const page = await history({ "POST /api/traces/vault/config": ({ body }) => { kept.push(body); return EXPORTS; } });
  press(page.$("saved-sessions-view"), "Export chats");
  await page.settle();
  const field = (name) => sheet(page).querySelectorAll("label").find((one) => words(one).startsWith(name))?.querySelector("input, select");
  const change = async (name, how) => {
    Object.assign(field(name), how).dispatchEvent(new Event("change", { bubbles: true }));
    await page.settle();
  };
  await change("Leave out folders and your user name", { checked: false });
  await change("Leave out email and IP addresses", { checked: false });
  await change("License", { value: "mit" });
  await change("Export by itself", { value: "7" });
  await change("Export by itself", { value: "0" });
  assert.deepEqual(kept, [{ anonymize_paths: false }, { scrub_pii: false }, { license: "mit" }, { enabled: true, cadence_days: 7 }, { enabled: false }]);
});

// ---- the commands -----------------------------------------------------------------------------------

test("the commands lead to the same search and the same sheet", async () => {
  const sent = [];
  const page = await history({
    "POST /api/traces/vault/export": ({ body }) => { sent.push(body); return { exported: false, status: EXPORTS }; },
    "POST /api/traces/vault/config": ({ body }) => { sent.push(body); return { ...EXPORTS, config: { ...EXPORTS.config, enabled: true } }; },
  });
  page.page.switchView("session");
  await command(page, "recall", "limiter");
  assert.equal(page.$("saved-sessions-view").hidden, false);
  assert.equal(page.$("history-words").value, "limiter");
  assert.equal(rows(page).length, 1);

  await command(page, "vault");
  assert.equal(sheet(page).querySelector("h2").textContent, "Export chats");
  await command(page, "vault", "all");
  assert.match(words(sheet(page).querySelector("[role=status]")), /Nothing is new/);
  await command(page, "vault", "on");
  assert.deepEqual(sent, [{ only_new: false }, { enabled: true }]);
});

test("nothing of an export is asked for when the page opens", async () => {
  const page = openPage({ answers: LISTS });
  await page.settle();
  page.line().open();
  await page.pass(2000);
  assert.deepEqual(page.asked.filter((one) => /vault/.test(one.what)), []);
});
