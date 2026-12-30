"use strict";

// The cards and strips of the chat and of Home: their words, and what a press on them does.
const test = require("node:test");
const assert = require("node:assert/strict");
const { openWith, words } = require("./at_the_page.cjs");
const { messages } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

/** The page with `card` in the chat. */
async function withCard(file, make, answers = {}) {
  const page = await openWith([file], answers);
  const card = make(page.page);
  page.document.body.append(card);
  return { ...page, card, press: (name) => page.press(name, card), named: (name) => page.named(name, card) };
}

// ---- the plan ----------------------------------------------------------------------------------------

const plan = (steps) => withCard("plan-card.js", (page) => page.RecodePlanCard.buildPlanCard(steps.map((text) => ({ text, checked: true }))));

test("a plan is sent once, and a draft stays in the box", async () => {
  const { card, press, named, pass, line, type, $ } = await plan(["Change the limiter", "Run the tests"]);
  assert.deepEqual(oddWords(card), []);
  type("and then the prices");
  await press("Build these steps");
  await press("Build these steps");
  await pass(100);
  assert.equal(messages(line()).length, 1);
  assert.match(messages(line())[0], /1\. Change the limiter\n2\. Run the tests/);
  assert.equal($("prompt").value, "and then the prices");
  assert.equal(named("Build these steps").disabled, true);
});

test("a plan without a step cannot be sent, and one has 14 steps at most", async () => {
  const { card, press, named } = await plan(["Change the limiter"]);
  const tick = card.querySelector("input");
  tick.checked = false;
  tick.dispatchEvent(new Event("change", { bubbles: true }));
  assert.equal(named("Build these steps").disabled, true);
  assert.equal(named("Give them to a remote agent").disabled, true);
  for (let i = 0; i < 13; i += 1) await press("Add step");
  assert.equal(named("Add step").disabled, true);
  assert.match(words(card), /13 of 14 steps/);
});

test("a remote agent gets the steps of the plan", async () => {
  const { press, page } = await plan(["Change the limiter", "Run the tests"]);
  const got = [];
  page.RecodeOrbFleet = { open: (task) => got.push(task) };
  await press("Give them to a remote agent");
  assert.match(got[0], /1\. Change the limiter\n2\. Run the tests/);
});
