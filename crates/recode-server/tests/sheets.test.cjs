"use strict";

// Every question that needs more room than a menu opens in one kind of sheet: a name, a way to close it, fields with their
// names above them, and one main button.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboard, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();

async function open(answers = {}, ...files) {
  const page = openPage({ answers });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  for (const name of files) page.load(name);
  await page.pass(50);
  return page;
}
const sheets = (page) => page.document.querySelectorAll(".sheet");
const press = (node, type) => node.dispatchEvent(new Event(type, { bubbles: true }));

test("a sheet is a dialog with a name, and closes in every usual way", async () => {
  const page = await open({}, "agent-ready.js");
  const closed = [];
  const show = () => page.page.openSheet("New app", page.document.createElement("p"), { onClose: () => closed.push(1) });
  const ways = {
    "its button": () => sheets(page)[0].querySelector("button").click(),
    "a press beside it": () => { press(sheets(page)[0], "pointerdown"); press(sheets(page)[0], "click"); },
    "the Escape key": () => page.page.RecodeAgentReady.handleEscape(),
    "the one that opened it": () => page.page.closeSheet(),
  };
  for (const [way, close] of Object.entries(ways)) {
    show();
    const card = sheets(page)[0].querySelector("[role=dialog]");
    assert.equal(card.getAttribute("aria-label"), "New app");
    assert.equal(card.querySelector("h2").textContent, "New app");
    assert.equal(card.querySelector("button").getAttribute("aria-label"), "Close");
    assert.equal(page.of("appShell").inert, true, "the Tab key stays in the sheet");
    close();
    assert.equal(page.of("appShell").inert, false);
    assert.equal(sheets(page).length, 0, way);
  }
  assert.equal(closed.length, Object.keys(ways).length, "whoever opened it hears of it once");
});

test("marking text in a field and letting go beside the sheet keeps the sheet", async () => {
  const page = await open();
  const field = page.document.createElement("input");
  page.page.openSheet("New app", field);
  press(field, "pointerdown");
  press(sheets(page)[0], "click");
  assert.equal(sheets(page).length, 1);
});

test("one sheet is open at a time, and the first field is ready to write in", async () => {
  const page = await open();
  const [first, second] = ["input", "textarea"].map((tag) => page.document.createElement(tag));
  page.page.openSheet("First", first);
  page.page.openSheet("Second", second);
  assert.deepEqual(sheets(page).map((one) => one.querySelector("h2").textContent), ["Second"]);
  assert.equal(page.document.activeElement, second);
});

test("fields that come later are ready to write in too, unless the person went on already", async () => {
  const page = await open();
  const body = page.document.createElement("div");
  page.page.openSheet("New app", body);
  const [first, second] = [1, 2].map(() => page.document.createElement("input"));
  body.replaceChildren(first, second);
  page.page.startInSheet();
  assert.equal(page.document.activeElement, first);
  second.focus();
  page.page.startInSheet();
  assert.equal(page.document.activeElement, second);
});

test("a form asks once, says what went wrong, and can be sent again", async () => {
  const page = await open();
  const { textField, sheetField, sheetForm } = page.page;
  const name = textField({ value: "cafe" });
  let answer;
  let asked = 0;
  const form = sheetForm([sheetField("Name", name, "People see it.")], "Create", () => { asked += 1; return new Promise((done, fail) => { answer = { done, fail }; }); });
  page.page.openSheet("New app", form);
  assert.equal(form.querySelector("label span").textContent, "Name");
  assert.equal(form.querySelector("label small").textContent, "People see it.");
  const send = () => form.dispatchEvent(new Event("submit", { cancelable: true }));
  const wrong = form.querySelector("[role=alert]");
  send();
  send();
  assert.equal(asked, 1, "a second press while it works asks for nothing");
  answer.fail(new Error("There is an app with this name."));
  await page.settle();
  assert.equal(wrong.hidden, false);
  assert.equal(words(wrong), "There is an app with this name.");
  send();
  assert.equal(wrong.hidden, true);
  answer.done();
  await page.settle();
  assert.equal(form.querySelector("button[type=submit]").disabled, false);
});

// ---- the sheets of the app ------------------------------------------------------------------------

const AGENT = { id: "orb_1", title: "Fix the limiter", driver: "fly", status: "RUNNING", branch: "orb/1", spend_cap_usd: 5 };
const TRIGGER = { id: "trg_1", kind: "github_issues", label_or_filter: "recode", spend_cap_usd: 5, webhook_token: "wh_1", last_status: "Checked, nothing new." };
const FLEET = {
  "GET /api/orbs/status": () => ({ drivers: { local_orb: { ready: true } }, config: {} }),
  "GET /api/orbs": () => ({ orbs: [AGENT], triggers: [TRIGGER] }),
};

const ROOM = {
  id: "r1", token: "mp_1", share_path: "/shared/mp_1", title: "shop", range: "main..HEAD", permission: "co_steer", peer_count: 2,
  comments: [{ author: "Ann", path: "src/price.mjs", line: 8, body: "Round down" }], pending_steers: [{ author: "Bo", text: "Try floor()" }],
};
const ROOMS = { "GET /api/multiplayer/rooms": () => ({ rooms: [ROOM, { ...ROOM, id: "r2", permission: "comment", peer_count: 0, comments: [], pending_steers: [] }] }) };

const VARIANT = { side: "a", spec: { label: "Opus 5.6" }, branch: "bakeoff/b1-a", files_changed: ["a.txt"], insertions: 2, deletions: 1, duration_ms: 1200 };
const COMPARED = { id: "b1", project_path: "/work/shop", applied_winner: "a", variant_a: { ...VARIANT, status: "COMPLETED", verified: true }, variant_b: { ...VARIANT, side: "b", status: "RUNNING" } };
const COMPARISONS = { "GET /api/bakeoff": () => ({ bakeoffs: [COMPARED] }), "GET /api/bakeoff/b1": () => ({ bakeoff: COMPARED }) };

/** Each sheet: the script it is in, how it opens, and what the server answers it. */
const MEMORY = {
  "GET /api/memory/lessons": () => ({ lessons: [{ id: "lsn_1", topic: "Build", lesson: "Use --locked." }] }),
  "GET /api/memory/bounce": () => ({ bounce: { enabled: true, threshold_percent: 80, mode: "llm" } }),
};

const SHEETS = {
  "Remote agents": ["orb-fleet.js", (page) => page.RecodeOrbFleet.open(), FLEET],
  "Remote agents, triggers": ["orb-fleet.js", (page) => page.RecodeOrbFleet.open("", "triggers"), FLEET],
  "Remote agents, where they run": ["orb-fleet.js", (page) => page.RecodeOrbFleet.open("", "connect"), FLEET],
  "Share this chat": ["multiplayer.js", (page) => page.RecodeMultiplayer.openShareModal(), ROOMS],
  "Compare two models": ["bakeoff.js", (page) => page.RecodeBakeoff.openModal(), COMPARISONS],
  "What Recodeing remembers": ["work-receipt.js", (page) => page.RecodeWorkReceipt.openLessonsModal(), MEMORY],
  "Comment on a change": ["multiplayer.js", (page) => page.RecodeMultiplayer.openCommentSheet({ path: "src/price.mjs", line: 8 }), ROOMS],
};

for (const [name, [file, show, answers]] of Object.entries(SHEETS)) {
  test(`${name}: named fields, one main button and the words of the rest of the page`, async () => {
    const page = await open(answers, file);
    await show(page.page);
    await page.settle();
    assert.equal(sheets(page).length, 1);
    const [sheet] = sheets(page);
    assert.equal(sheet.querySelector("h2").textContent, name.split(",")[0]);
    assert.deepEqual(oddWords(sheet), []);
    for (const field of sheet.querySelectorAll("input, select, textarea")) {
      assert.ok(field.closest("label")?.querySelector("span")?.textContent, `a field has its name in sight, also this one: ${field.placeholder}`);
    }
    const main = sheet.querySelectorAll("button.primary").filter((one) => !one.closest("[hidden]"));
    assert.ok(main.length <= 1, `one main button, not ${main.map(words)}`);
  });
}
