"use strict";

// The sheet with the keyboard shortcuts, and that each of them does something.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboard, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();

async function opened() {
  const page = openPage();
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  /** Presses `key` in the field `id`, or anywhere. Says whether the page took it. */
  const press = (key, id = "", held = {}) => {
    const event = Object.assign(new Event("keydown", { bubbles: true, cancelable: true }), { key, ...held });
    (id ? page.$(id) : page.document).dispatchEvent(event);
    return event.defaultPrevented;
  };
  return { ...page, press, sheet: () => page.document.querySelector(".sheet") };
}

test("a question mark and the button open the shortcuts, in one sheet like the others", async () => {
  const { press, sheet, $ } = await opened();
  assert.equal(press("?"), true);
  assert.equal(words(sheet().querySelector("h2")), "Keyboard shortcuts");
  assert.deepEqual(sheet().querySelectorAll("h3").map(words), ["Chat", "Everywhere", "In a file"]);
  assert.deepEqual(oddWords(sheet()), []);
  sheet().querySelector("button[aria-label=Close]").click();
  assert.equal(sheet(), null);
  $("shortcuts-trigger").click();
  assert.ok(sheet());
});

test("a question mark in a text is a question mark", async () => {
  const { press, sheet, $, document } = await opened();
  $("prompt").focus();
  assert.equal(document.activeElement?.id, "prompt");
  assert.equal(press("?", "prompt"), false);
  assert.equal(sheet(), null);
});

test("every shortcut in the sheet is one that the page takes", async () => {
  const { press, sheet, $, load, page, document } = await opened();
  load("agent-ready.js");
  press("?");
  const named = sheet().querySelectorAll(".shortcut-row").map((row) => row.querySelectorAll("kbd").map(words).join(" "));
  sheet().querySelector("button[aria-label=Close]").click();
  const held = { "⌘": { metaKey: true }, Ctrl: { ctrlKey: true }, Shift: { shiftKey: true } };
  const inFile = ["S", "F", "L", "/"];
  const silent = [];
  for (const row of named) {
    // A sign that begins a message is typed, and Shift with Enter is what the box does by itself.
    if (["@ / !", "Shift Enter", "↑ ↓", "Esc"].includes(row)) continue;
    const keys = row.split(" ");
    const key = keys.pop();
    const mods = Object.assign({}, ...keys.map((name) => held[name]));
    const isInFile = keys.length === 1 && inFile.includes(key);
    const isInBox = ["Enter", "Tab"].includes(key);
    page.closeCmdk();
    document.activeElement.blur?.();
    if (!press(key.length === 1 ? key.toLowerCase() : key, isInFile ? "editor-textarea" : isInBox ? "prompt" : "", mods)) silent.push(row);
  }
  assert.deepEqual(silent, []);
  assert.equal(new Set(named).size, named.length, "no key is named twice");
});
