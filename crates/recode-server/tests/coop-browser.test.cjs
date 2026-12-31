"use strict";

// The bar over the page in the Browser: the page as it is now, its size, and comments on its parts for the agent.
const test = require("node:test");
const assert = require("node:assert/strict");
const { openWith, refused, words } = require("./at_the_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

const PART = { selector: "button.primary", text: "Pay", rect: { x: 10, y: 10, width: 50, height: 20 }, url: "http://localhost:3000/" };

async function browser(answers = {}) {
  const page = await openWith(["coop-browser.js"], { "POST /api/field/inspect-point": () => ({ element: PART }), ...answers });
  page.of("switchView('field')");
  await page.settle();
  const [bar, stage] = [page.$("rc-coop-bar"), page.$("field-viewport-wrap")];
  const [overlay, tray] = [stage.querySelector(".rc-coop-overlay"), page.document.querySelector(".rc-coop-tray")];
  for (const id of ["field-viewport", "field-viewport-wrap"]) page.$(id).getBoundingClientRect = () => ({ left: 0, top: 0, width: 100, height: 100 });
  const click = async () => {
    overlay.dispatchEvent(new Event("click", { clientX: 5, clientY: 5, cancelable: true }));
    await page.settle();
  };
  return { ...page, bar, tray, click, said: () => (page.$("field-feedback").hidden ? "" : words(page.$("field-feedback"))) };
}

test("the bar has plain names, and no second button to pause", async () => {
  const { bar } = await browser();
  assert.deepEqual(oddWords(bar), []);
  assert.deepEqual(bar.querySelectorAll("button").map(words), ["Show it live", "Comment on the page", "Desktop", "Tablet", "Phone"]);
});

test("comments on parts of the page go into the message, before what is written there", async () => {
  const { bar, tray, press, click, type, $, field } = await browser();
  type("and then the prices");
  await press("Comment on the page", bar);
  assert.match(words(tray), /Click a part of the page to write a comment on it\./);
  await click();
  await click();
  assert.deepEqual(oddWords(tray), []);
  field("1. What should change here?", tray).value = "Greener";
  field("1. What should change here?", tray).dispatchEvent(new Event("input", { bubbles: true }));
  field("2. What should change here?", tray);
  await press("Remove", tray);
  assert.equal(tray.querySelectorAll("input").length, 1);
  await press("Remove", tray);
  await click();
  field("1. What should change here?", tray).value = "Greener";
  field("1. What should change here?", tray).dispatchEvent(new Event("input", { bubbles: true }));
  await press("Add to the message", tray);
  assert.match($("prompt").value, /button\.primary[\s\S]*Greener[\s\S]*and then the prices$/);
  assert.equal($("field-view").hidden, true, "the message is in sight");
  assert.equal(tray.hidden, true);
});

test("a size that cannot be set says why, and the one that is set is marked", async () => {
  let answer = { code: 409, error: "field_not_running", message: "Start the browser first." };
  const { bar, press, said } = await browser({ "POST /api/field/viewport": () => answer });
  await press("Tablet", bar);
  assert.equal(said(), "Start the browser first.");
  answer = { viewport: { width: 768, height: 1024 } };
  await press("Tablet", bar);
  assert.equal(said(), "");
  assert.deepEqual(bar.querySelectorAll("[data-vp][aria-pressed=true]").map(words), ["Tablet"]);
});

test("a live view that has nothing to show says so, and one that was ended by hand does not", async () => {
  const { bar, press, said, page, named } = await browser();
  const lines = [];
  page.WebSocket = class {
    constructor() { this.on = {}; lines.push(this); }
    addEventListener(type, run) { this.on[type] = run; }
    close() { this.isClosed = true; }
  };
  const live = () => named("Show it live", bar).getAttribute("aria-pressed");
  await press("Show it live", bar);
  assert.equal(live(), "true");
  lines[0].on.close({});
  assert.equal(live(), "false");
  assert.equal(said(), "The page is not shown live. Start the browser first.");

  await press("Show it live", bar);
  await press("Show it live", bar);
  assert.equal(lines[1].isClosed, true);
  await press("Show it live", bar);
  lines[1].on.close({});
  assert.equal(live(), "true", "the end of the one before does not end this one");
  assert.equal(said(), "");
});

test("the agent is paused from the palette, in the chat on the screen", async () => {
  const { page, line } = await browser({ "POST /api/field/action": refused("Field browser is not running.", 409) });
  page.RecodeCoopBrowser.toggleAgentPause();
  page.RecodeCoopBrowser.toggleAgentPause();
  assert.deepEqual(line().got.map((one) => one.type).filter((type) => type === "pause" || type === "resume"), ["pause", "resume"]);
});
