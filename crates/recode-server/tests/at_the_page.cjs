"use strict";
// A page with some of its scripts, and what a person does there: press a button by its name, fill in a field by its
// name, and read. Names are what is in sight, so a button that is hidden or called otherwise is not found.
const assert = require("node:assert/strict");
const { dashboard, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const isInSight = (node) => !node.closest("[hidden]");

/** All that is written in what is in sight, with the names that a pointer or a screen reader is told. */
const allInSight = (scope) => scope.querySelectorAll("*").filter(isInSight)
  .map((one) => [one.title, one.getAttribute("aria-label"), one.placeholder, one.children.length > 0 ? "" : one.textContent].join(" ")).join(" ");

/** An answer of the server that comes when the test gives it. */
function held() {
  let give;
  const answer = new Promise((done) => { give = done; });
  return { answer: () => answer, give };
}

/** `files` are scripts of the page, `answers` what the server says, by method and address. */
async function openWith(files, answers = {}, more = {}) {
  const page = openPage({ answers, ...more });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  for (const name of files) page.load(name);
  await page.pass(50);
  const sheet = () => page.document.querySelector(".sheet");
  const place = (scope) => scope ?? sheet() ?? page.document.body;
  const named = (name, scope) => place(scope).querySelectorAll("button, summary, a").filter(isInSight)
    .find((one) => words(one) === name || one.getAttribute("aria-label") === name);
  return {
    ...page,
    sheet,
    named,
    /** The field under the name `name`. */
    field(name, scope) {
      const label = place(scope).querySelectorAll("label").filter(isInSight).find((one) => words(one.querySelector("span") ?? one) === name);
      assert.ok(label, `there is no field "${name}" in "${words(place(scope)).slice(0, 400)}"`);
      return label.querySelector("input, select, textarea");
    },
    async press(name, scope) {
      const button = named(name, scope);
      assert.ok(button, `there is no "${name}" in "${words(place(scope)).slice(0, 400)}"`);
      if (button.type === "submit" && !button.disabled) button.closest("form").dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));
      else button.click();
      await page.settle();
    },
    /** What the server was sent at `what`, in the order in which it came. */
    sent: (what) => page.asked.filter((one) => one.what === what).map((one) => JSON.parse(JSON.stringify(one.body ?? null))),
    /** The sentence that says what went wrong, or an empty text. */
    wrong: (scope) => place(scope).querySelectorAll("[role=alert], .sheet-wrong").filter(isInSight).map(words).join(" "),
  };
}

const refused = (message, code = 400) => () => ({ code, message });
const choose = (field, value) => { field.value = value; field.dispatchEvent(new Event("change", { bubbles: true })); };

module.exports = { allInSight, choose, held, isInSight, openWith, refused, words };
