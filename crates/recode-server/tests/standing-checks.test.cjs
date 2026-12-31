"use strict";

// Standing checks: one is added, looked at and removed in the sheet, and each press that fails says why.
const test = require("node:test");
const assert = require("node:assert/strict");
const { choose, openWith, refused, words } = require("./at_the_page.cjs");
const { messages } = require("./whole_page.cjs");
const { oddWords } = require("./writing.cjs");

const BROKEN = { id: "pin_1", title: "UI state pin (index.html)", kind: "web_dom", target: "index.html", must_contain: ["Menu"], last_passed: false, last_detail: "The page has no Menu." };

async function checks(answers = {}, pins = [BROKEN]) {
  const page = await openWith(["pins.js"], { "GET /api/pins": () => ({ pins }), "POST /api/pins": () => ({ ok: true }), ...answers });
  void page.page.RecodePins.openModal();
  await page.settle();
  return page;
}

test("a check of a page or of a command is added with what the person wrote", async () => {
  const { press, field, sent } = await checks();
  await press("Add check");
  field("It must have the text").value = "Opening hours";
  await press("Add check");
  choose(field("What should hold"), "shell_cmd");
  field("Command").value = "npm test";
  await press("Add check");
  assert.deepEqual(sent("POST /api/pins"), [
    { auto_capture: true, kind: "web_dom", target: "index.html" },
    { auto_capture: false, kind: "web_dom", target: "index.html", must_contain: ["Opening hours"] },
    { auto_capture: false, kind: "shell_cmd", target: "npm test" },
  ]);
});

test("what the server refuses is said, for each press", async () => {
  const no = (message) => refused(message, 409);
  const { press, wrong } = await checks({ "POST /api/pins": no("There is no such page."), "POST /api/pins/verify": no("They are in use."), "DELETE /api/pins/pin_1": no("It is gone.") });
  for (const [name, message] of [["Add check", "There is no such page."], ["Check all now", "They are in use."], ["Remove", "It is gone."]]) {
    await press(name);
    assert.ok(wrong().endsWith(message), `${name}: ${wrong()}`);
  }
  assert.match((await checks({ "GET /api/pins": no("The list could not be read.") })).wrong(), /The list could not be read\./);
});

test("a broken check goes to the agent, and a draft stays in the box", async () => {
  const { press, type, $, line, sheet } = await checks();
  type("and then the prices");
  await press("Fix");
  assert.equal(sheet(), null);
  assert.match(messages(line())[0], /UI state pin \(index\.html\) \(index\.html\): The page has no Menu\./);
  assert.equal($("prompt").value, "and then the prices");
});

test("a project without checks says what they are for", async () => {
  const { sheet } = await checks({}, []);
  assert.match(words(sheet()), /There are no checks yet\. Add one when something works/);
  assert.deepEqual(oddWords(sheet()), []);
});
