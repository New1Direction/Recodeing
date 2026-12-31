"use strict";
// Going back to a step in the debugger: that it says first what it would do and what it cannot, that nothing is replaced which
// something else changed unless the person says so twice, and that it can be undone.
const test = require("node:test");
const assert = require("node:assert/strict");
const { STEPS, line, recorded, withChat } = require("./debugger_page.cjs");
const { isInSight, words } = require("./at_the_page.cjs");
const { Event } = require("./small_dom.cjs");

const file = (path, what = "changed", state = "ready") => ({ path, what, state });
const moment = (more = {}) => {
  const changed = more.changed ?? [file("src/discount.mjs"), file("notes.txt", "deleted"), file("old.txt", "added")];
  return {
    event: 5, turn: 2, commit: null, is_exact: true, gaps: [], changed, changed_count: changed.length, touched_count: changed.filter((one) => one.state === "touched").length, beyond: [], beyond_count: 0, why_not: null, ...more,
  };
};
const done = ({ paths }) => ({ restored: paths?.length ?? 3, paths: paths ?? [], left: [], checkpoint: { id: "cp_9", label: "Before going back to step 5 of a chat" } });

/** The chat with the sheet open for its second request. `restore` answers what is sent. */
async function openSheet(say = {}, { restore = done, answers = {}, events = STEPS } = {}) {
  const sent = [];
  const thread = recorded(events, {
    "/moment/": (query, rest, { method, body }) => {
      if (rest.endsWith("/file")) return { path: query.path, unknown: null, file: { path: query.path, status: "M", hunks: [{ header: "", lines: ["-now", "+then"] }] } };
      if (method !== "POST") return moment(say);
      sent.push(body);
      return restore(body, sent.length);
    },
    ...answers,
  });
  const undone = [];
  const page = await withChat({ threads: { tk_a: thread }, answers: { "POST /api/changes/rewind": ({ body }) => { undone.push(body); return { checkpoints: [], rewind: { restored: 3 } }; } } });
  await page.toggle();
  for (let at = 0; at < 3; at += 1) await page.press("Step back");
  const sheet = () => page.document.querySelector(".sheet");
  const button = (name) => sheet().querySelectorAll("button").filter(isInSight).find((one) => words(one) === name);
  const press = async (name) => {
    const it = button(name);
    assert.ok(it, `there is no "${name}" in "${words(sheet())}"`);
    if (it.type === "submit") it.closest("form").dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));
    else it.click();
    await page.pass(200);
  };
  const files = () => sheet().querySelectorAll(".dbg-back-file").map((row) => [line(row.querySelector("summary")), row.querySelector("input").checked]);
  const tick = async (at, isOn) => {
    const box = sheet().querySelectorAll(".dbg-back-file input")[at];
    box.checked = isOn;
    box.dispatchEvent(new Event("change", { bubbles: true }));
    await page.pass(50);
  };
  return { ...page, sent, undone, sheet, button, pressIn: press, files, tick };
}
async function opened(...how) {
  const page = await openSheet(...how);
  await page.press("Go back…");
  return page;
}

test("it says first what it would do, and does nothing yet", async () => {
  const page = await opened();
  assert.ok(page.asks.includes("GET /moment/5"));
  assert.match(words(page.sheet()), /Go back to before this step.*The project's files become as they were just before this step\. The chat stays as it is\. The files are saved as they are now first, so this can be undone\./);
  assert.deepEqual(page.files(), [["src/discount.mjs Changes back", true], ["notes.txt Is deleted", true], ["old.txt Comes back", true]]);
  assert.deepEqual(page.sent, []);
});

test("it goes back and can be undone", async () => {
  const page = await opened();
  await page.pressIn("Put 3 files back");
  assert.deepEqual(page.sent, [{ paths: ["src/discount.mjs", "notes.txt", "old.txt"], anyway: null }], "only what was shown goes back");
  assert.match(words(page.sheet()), /3 files are as they were before this step\./);
  await page.pressIn("Undo");
  assert.deepEqual(page.undone, [{ checkpoint_id: "cp_9" }]);
  assert.match(words(page.sheet()), /Undone\. The files are as they were before\./);
  assert.equal(page.button("Undo"), undefined);
});

test("only the files that are ticked go back", async () => {
  const page = await opened();
  await page.tick(1, false);
  await page.pressIn("Put 2 files back");
  assert.deepEqual(page.sent, [{ paths: ["src/discount.mjs", "old.txt"], anyway: null }]);
  const none = await opened();
  for (const at of [0, 1, 2]) await none.tick(at, false);
  assert.equal(none.button("Put 0 files back").disabled, true);
});

test("a file that something else changed stays as it is, unless the person says so twice", async () => {
  const changed = [file("src/discount.mjs"), file("mine.txt", "changed", "touched")];
  const refused = { code_: 409, said_: { error: "changed_since", message: "Something else changed these files since the chat did (1): mine.txt. Going back would replace that. Nothing was changed.", files: ["mine.txt"], anyway: "d1" } };
  const page = await opened({ changed }, { restore: (body) => (body.anyway !== "d1" && body.paths.includes("mine.txt") ? refused : done(body)) });
  assert.deepEqual(page.files(), [["src/discount.mjs Changes back", true], ["mine.txt Changed since by something else", false]]);
  await page.tick(1, true);
  await page.pressIn("Put 2 files back");
  assert.match(words(page.sheet()), /Something else changed these files since the chat did \(1\): mine\.txt\. Going back would replace that\. Nothing was changed\./);
  assert.equal(page.sent.length, 1);
  await page.pressIn("Replace them and go back");
  assert.deepEqual(page.sent[1], { paths: ["src/discount.mjs", "mine.txt"], anyway: "d1" });
  assert.match(words(page.sheet()), /2 files are as they were before this step\./);
});

test("another choice after a refusal has to be allowed again", async () => {
  const changed = [file("a.txt", "changed", "touched"), file("b.txt", "changed", "touched")];
  const refused = { code_: 409, said_: { error: "changed_since", message: "Something else changed these files.", files: ["a.txt"], anyway: "d1" } };
  const page = await opened({ changed }, { restore: () => refused });
  await page.tick(0, true);
  await page.pressIn("Put 1 file back");
  await page.tick(1, true);
  assert.equal(page.button("Replace them and go back"), undefined, "nobody was told about the other one yet");
  await page.pressIn("Put 2 files back");
  assert.deepEqual(page.sent.at(-1), { paths: ["a.txt", "b.txt"], anyway: null });
});

test("what is not known is said, and those files cannot be ticked", async () => {
  const gaps = [{ why: "call", text: "Nobody looked at the files after these calls, so what they changed is not known.", paths: [], count: 2 }, { why: "files", text: "There is no copy of what was in these files, and they are not as they were any more.", paths: [".env"], count: 1 }];
  const page = await opened({ is_exact: false, gaps, changed: [file("a.txt"), file(".env", "changed", "unknown")] });
  assert.match(words(page.sheet()), /Not everything is known.*Nobody looked at the files after these calls.*\(2\).*There is no copy.*\.env/);
  assert.deepEqual(page.files(), [["a.txt Changes back", true], [".env Nobody has a copy", false]]);
  assert.equal(page.sheet().querySelectorAll(".dbg-back-file input")[1].disabled, true);
  await page.pressIn("Put 1 file back");
  assert.deepEqual(page.sent, [{ paths: ["a.txt"], anyway: null }]);
});

test("what can be all that is left of a file stays, and cannot be ticked", async () => {
  const page = await opened({ changed: [file("a.txt"), file("moved/big.bin", "deleted", "remains")] });
  const kept = ["moved/big.bin Can be all that is left of a file without a copy", false];
  assert.deepEqual(page.files(), [["a.txt Changes back", true], kept]);
  assert.deepEqual(page.sheet().querySelectorAll(".dbg-back-file input").map((box) => box.disabled), [false, true]);
  await page.pressIn("Put 1 file back");
  assert.deepEqual(page.sent, [{ paths: ["a.txt"], anyway: null }]);

  const alone = await opened({ changed: [file("moved/big.bin", "deleted", "remains")] });
  assert.equal(alone.button("Put 0 files back"), undefined);
  assert.deepEqual(alone.files(), [kept]);
});

test("what cannot be undone is named", async () => {
  const events = [...STEPS.slice(0, 5), { ...STEPS[5], label: "curl -d @x https://example.com" }, ...STEPS.slice(6)];
  const page = await opened({ beyond: [{ event: 6, reach: "network" }], beyond_count: 1 }, { events });
  assert.match(words(page.sheet()), /1 call after this could reach further than the project's files\. What it did there is not undone/);
  assert.match(words(page.sheet()), /curl -d @x https:\/\/example\.com/);
  assert.match(words(page.sheet()), /could use the network/);
});

test("when it cannot be done there is only the reason", async () => {
  const page = await opened({ why_not: "No checkpoints are made of your home folder, so nothing can go back in it." });
  assert.match(words(page.sheet()), /No checkpoints are made of your home folder/);
  assert.equal(page.sheet().querySelector("button[type=submit]"), null);
  const nothing = await opened({ changed: [] });
  assert.match(words(nothing.sheet()), /This chat changed no file after this step that is still different\./);
  assert.equal(nothing.sheet().querySelector("button[type=submit]"), null);
});

test("a file shows what would change in it, once", async () => {
  const page = await opened();
  const row = page.sheet().querySelector(".dbg-back-file details");
  for (let times = 0; times < 2; times += 1) {
    row.open = true;
    row.dispatchEvent(new Event("toggle"));
    await page.pass(200);
  }
  assert.deepEqual(page.asks.filter((one) => one.includes("/file")), ["GET /moment/5/file?path=src%2Fdiscount.mjs"]);
  assert.ok(row.querySelector(".diff"));
});

test("very many files go back together or not at all", async () => {
  const page = await opened({ changed: [file("a.txt"), file("b.txt")], changed_count: 1234 });
  assert.match(words(page.sheet()), /The first 2 of 1,234\. All of them go back\./);
  assert.equal(page.sheet().querySelectorAll(".dbg-back-file input").every((box) => box.disabled), true);
  await page.pressIn("Put 1,234 files back");
  assert.deepEqual(page.sent, [{ paths: null, anyway: null }]);
});

test("a single file goes back from the step that changed it", async () => {
  const changedAt = { path: "src/discount.mjs", event: 6, what: "changed", times: 1 };
  const page = await openSheet({ event: 6, changed: [file("src/discount.mjs"), file("other.txt")] }, {
    answers: {
      "/events/": (query, id) => (id.endsWith("/change") ? { path: query.path, unknown: null, is_whole: true, modes: [], file: null } : { event: STEPS[Number(id) - 1], led: [], parts: [], files: [changedAt], files_count: 1 }),
    },
  });
  await page.press("Step forward");
  page.find(".dbg-change").dispatchEvent(new Event("toggle"));
  await page.pass(200);
  await page.press("Put it back…");
  assert.deepEqual(page.files(), [["src/discount.mjs Changes back", true]]);
  await page.pressIn("Put 1 file back");
  assert.deepEqual(page.sent, [{ paths: ["src/discount.mjs"], anyway: null }]);
});

test("a refusal of the server stands in the sheet", async () => {
  const page = await opened({}, { restore: () => ({ code_: 409, said_: { error: "turn_running", message: "The agent is working. Stop it first." } }) });
  await page.pressIn("Put 3 files back");
  assert.match(words(page.sheet().querySelector(".sheet-wrong")), /The agent is working\. Stop it first\./);
  assert.ok(page.button("Put 3 files back"), "it can be tried again");
});
