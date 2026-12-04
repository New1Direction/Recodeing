"use strict";

// How the thread looks over a wallpaper: the rules behind glitches seen in the Mac app.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const activity = require("../ui/chat-activity.js");

const ui = (file) => fs.readFileSync(path.join(__dirname, "..", "ui", file), "utf8");

/** Every rule in `file` whose selector contains all of `parts`, comments removed. */
function rulesWith(file, ...parts) {
  const found = [];
  for (const match of ui(file).replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const selector = match[1].replace(/\s+/g, " ").trim();
    if (parts.every((part) => selector.includes(part))) found.push({ selector, body: match[2] });
  }
  return found;
}

const declares = (rules, property, value) =>
  rules.some((rule) => new RegExp(`(^|[;\\s])${property}:\\s*${value}`).test(rule.body));

test("a container the page focuses by script draws no ring around itself", () => {
  // Clicking in the thread, or Jump to thread, focused it; a key press then drew a bright
  // mint frame around the whole conversation.
  const scripted = [...ui("index.html").matchAll(/<[a-z]+\s[^>]*?id="([^"]+)"[^>]*?tabindex="-1"/g)].map((m) => m[1]);
  assert.ok(scripted.includes("timeline"), "the thread is focused by script");
  for (const id of scripted) {
    assert.ok(declares(rulesWith("dashboard.css", `#${id}:focus-visible`), "outline", "none"), `#${id}`);
  }
});

test("a closed activity row's backing hugs its line", () => {
  // Over a wallpaper the readability backing ran the full width of the thread behind a short
  // "View activity · 3 steps" line.
  const group = rulesWith("dashboard.css", "#timeline > .entry.activity-group:not(:has(> .activity-group-fold[open]))");
  const row = rulesWith("dashboard.css", "#timeline > .entry.activity-entry:not(:has(> .activity-row[open]))");
  assert.ok(declares(group, "width", "fit-content"), "activity group");
  assert.ok(declares(row, "width", "fit-content"), "standalone row, such as a !command");
  assert.ok(declares(group, "max-width", "min\\(100%, var\\(--chat-column\\)\\)"));
  // Hugging must not centre it: it starts at the column's left edge, as every row does.
  assert.ok(declares(group, "margin-inline", "max\\(0px, \\(100% - var\\(--chat-column\\)\\) / 2\\) auto"));
});

test("the thread's scroll bar stays inside the frame's rounded corners", () => {
  const inset = rulesWith("dashboard.css", ".timeline-frame.mat-host > .timeline");
  assert.ok(inset.some((rule) => /margin-block:\s*calc\(var\(--m-radius/.test(rule.body)), "inset by the radius");
});

test("text that sits straight on the wallpaper gets the readability shadow", () => {
  const [shadow] = rulesWith("material.css", '.timeline .entry-body', '.empty-state');
  assert.ok(shadow && /text-shadow:/.test(shadow.body), "the readability shadow rule");
  const parts = [".receipt-card:not([open]) > .receipt-heading", ".timeline .entry-att.is-missing", ".timeline .activity-group-summary"];
  for (const part of parts) {
    assert.ok(shadow.selector.includes(part), part);
  }
  assert.ok(declares(rulesWith("dashboard.css", ".entry-att.is-missing"), "background", "color-mix"));
});

test("a thought's heading shows no Markdown marks, even while it is still arriving", () => {
  assert.equal(activity.thoughtHeadline("**Wri"), "Wri");
  assert.equal(activity.thoughtHeadline("**Writing the summar"), "Writing the summar");
  assert.equal(activity.thoughtHeadline("**Writing the summary**\n\nThe README is short."), "Writing the summary");
  assert.equal(activity.thoughtHeadline("I'll check **NOTES.md** and `README.md` first. Then more."), "I'll check NOTES.md and README.md first.");
  assert.equal(activity.thoughtHeadline("## Plan\nstep one"), "Plan");
  assert.equal(activity.thoughtHeadline("Reading __init__.py now."), "Reading __init__.py now.");
});
