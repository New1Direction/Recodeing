"use strict";

// Pick and Set's reader and checks (pick-css.js), the snow numbers (snow.js), and how both are
// kept with the appearance settings (material-schema.js).
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const pick = require("../ui/pick-css.js");
const snow = require("../ui/snow.js");
const schema = require("../ui/material-schema.js");

const SHEET = `/* pills */
.pill,
.badge > .pill {
  color: var(--violet);
  padding: 2px 9px !important;
}

@media (max-width: 520px) {
  .pill { color: red }
}
@keyframes spin { from { opacity: 0 } to { opacity: 1 } }
.pill:not(#x, .y) > span::before { content: "{"; margin: 0 }
.pill { gap: 4px; }
`;

test("the reader gives each rule its selector, first line, conditions and declarations", () => {
  const rules = pick.parseCss(SHEET);
  assert.deepEqual(
    rules.map((rule) => [rule.selector, rule.line, rule.conditions, rule.nth]),
    [
      [".pill, .badge > .pill", 2, [], 0],
      [".pill", 9, ["@media (max-width: 520px)"], 0],
      [".pill:not(#x, .y) > span::before", 12, [], 0],
      [".pill", 13, [], 1],
    ],
  );
  assert.deepEqual(rules[0].declarations, [
    { property: "color", value: "var(--violet)", important: false, line: 4 },
    { property: "padding", value: "2px 9px", important: true, line: 5 },
  ]);
  // A brace inside a string does not end the rule; keyframes are not rules to pick.
  assert.deepEqual(rules[2].declarations.map((d) => d.property), ["content", "margin"]);
});

test("the reader's lines match the page's real stylesheets", () => {
  // Every rule's line in dashboard.css starts with (part of) its selector, so file:line is exact.
  const text = fs.readFileSync(path.join(__dirname, "..", "ui", "dashboard.css"), "utf8");
  const lines = text.split("\n");
  const rules = pick.parseCss(text);
  assert.ok(rules.length > 500, `${rules.length} rules`);
  for (const rule of rules) {
    const first = pick.normalizeSelector(rule.selector).split(" ")[0];
    assert.ok(lines[rule.line - 1].includes(first.slice(0, 12)), `line ${rule.line}: ${rule.selector}`);
  }
});

test("specificity counts ids, classes and types as browsers do", () => {
  assert.deepEqual(pick.specificity("#x .y:hover"), [1, 2, 0]);
  assert.deepEqual(pick.specificity(".a:not(#b, .c) > span::before"), [1, 1, 2]);
  assert.deepEqual(pick.specificity(":where(#a) .b"), [0, 1, 0]);
  assert.deepEqual(pick.specificity("li:nth-child(2n of .x)"), [0, 2, 1]);
  assert.deepEqual(pick.specificity("[data-x='a,b'] *"), [0, 1, 0]);
  assert.deepEqual(pick.splitList(".a, [data-x='a,b'], :is(.b, .c)"), [".a", "[data-x='a,b']", ":is(.b, .c)"]);
});

test("the cascade puts !important, then specificity, then source order last", () => {
  const weak = { important: false, specificity: [0, 1, 0], order: [0, 9, 0] };
  const later = { important: false, specificity: [0, 1, 0], order: [1, 0, 0] };
  const stronger = { important: false, specificity: [0, 2, 0], order: [0, 0, 0] };
  const important = { important: true, specificity: [0, 0, 1], order: [0, 0, 0] };
  const sorted = [important, stronger, later, weak].sort(pick.cascadeCompare);
  assert.deepEqual(sorted, [weak, later, stronger, important]);
  assert.ok(pick.sets("border-color", "border") && pick.sets("padding", "padding-left"));
  assert.ok(!pick.sets("padding", "margin-left") && !pick.sets("color", "background-color"));
});

test("a value is one plain CSS value: no extra declarations, rules or URLs", () => {
  for (const good of ["#3ddc97", "var(--violet)", "calc(100% - 2px)", "2px 9px", "0.85", "rgb(1 2 3 / 50%)"]) {
    assert.ok(pick.isSafeValue(good), good);
  }
  for (const bad of ["rgb(1 2 3", "calc(1px))", "a[b", "red; background: blue", "red } .x {", "url(x.png)", "URL (x)", "image-set(a 1x)", "red !important", '"x"', "a /* b */", "a\nb", "", "9".repeat(121)]) {
    assert.ok(!pick.isSafeValue(bad), bad);
  }
});

test("arrow keys nudge the number at the caret and keep its unit", () => {
  assert.deepEqual(pick.nudge("2px 9px", 5, 1), { value: "2px 10px", caret: 6 });
  assert.deepEqual(pick.nudge("2px 9px", 0, -1), { value: "1px 9px", caret: 1 });
  assert.deepEqual(pick.nudge("1.45", 2, 0.1), { value: "1.55", caret: 4 });
  assert.deepEqual(pick.nudge("calc(100% - 2px)", 14, -1), { value: "calc(100% - 1px)", caret: 13 });
  assert.equal(pick.nudge("var(--space-2)", 3, 1), null, "a number inside a name is not a value");
  assert.equal(pick.toHex("rgb(159, 122, 234)"), "#9f7aea");
  assert.equal(pick.toHex("#ABC"), "#aabbcc");
  assert.equal(pick.toHex("color(srgb 0.768627 0.709804 0.992157 / 0.45)"), "#c4b5fd", "a color-mix() result");
  assert.equal(pick.toHex("var(--x)"), null);
});

test("a selector matches its browser-printed form", () => {
  assert.equal(pick.selectorKey(".a>.b:before"), pick.selectorKey(".a > .b::before"));
  assert.equal(pick.selectorKey("[data-x=on] .b"), pick.selectorKey('[data-x="on"]  .b'));
});

test("saved styles keep only known files, properties and safe values, newest copy of each", () => {
  const kept = pick.validateOverrides([
    { file: "dashboard.css", selector: ".pill", nth: 0, property: "color", value: "red" },
    { file: "dashboard.css", selector: ".pill", nth: 0, property: "color", value: " blue " },
    { file: "pick.css", selector: ".pick-panel", nth: 0, property: "color", value: "red" },
    { file: "dashboard.css", selector: ".pill", nth: 0, property: "content", value: "x" },
    { file: "dashboard.css", selector: ".pill", nth: 0, property: "color", value: "url(x)" },
    { file: "dashboard.css", selector: ".pill { }", nth: 0, property: "color", value: "red" },
    { file: "dashboard.css", selector: ".pill", nth: -1, property: "color", value: "red" },
    "nonsense",
  ]);
  assert.deepEqual(kept, [{ file: "dashboard.css", selector: ".pill", nth: 0, property: "color", value: "blue" }]);
});

test("Reset and Cancel in Appearance keep the styles saved from Pick and Set", () => {
  const mine = [{ file: "dashboard.css", selector: ".pill", nth: 0, property: "color", value: "red" }];
  const earlier = schema.defaultState();
  const current = { ...schema.defaultState(), snow: true, styleOverrides: mine };
  const cancelled = schema.withSavedFrom(earlier, current);
  assert.deepEqual(cancelled.styleOverrides, mine);
  assert.equal(cancelled.snow, false, "the appearance itself goes back");
  const studio = fs.readFileSync(path.join(__dirname, "..", "ui", "material-studio.js"), "utf8");
  assert.match(studio, /commit\(\{ \.\.\.schema\.defaultState\(\),[^\n]*styleOverrides: clone\(state\.styleOverrides\) \}\)/);
});

test("the appearance settings keep snow and saved styles, and both start off", () => {
  const fresh = schema.defaultState();
  assert.equal(fresh.snow, false);
  assert.deepEqual(fresh.styleOverrides, []);
  const input = { ...fresh, snow: true, styleOverrides: [{ file: "bots.css", selector: ".x", nth: 2, property: "gap", value: "4px" }] };
  const checked = schema.validateState(input);
  assert.ok(checked.ok);
  assert.equal(checked.state.snow, true);
  assert.deepEqual(checked.state.styleOverrides, input.styleOverrides);
  assert.equal(schema.validateState({ ...fresh, snow: "yes" }).state.snow, false);
});

test("an imported appearance never brings saved styles with it", () => {
  const mine = [{ file: "dashboard.css", selector: ".pill", nth: 0, property: "color", value: "red" }];
  const theirs = [{ file: "dashboard.css", selector: ".approval", nth: 0, property: "opacity", value: "0" }];
  const current = { ...schema.defaultState(), styleOverrides: mine };
  const imported = schema.validateState({ ...schema.defaultState(), snow: true, styleOverrides: theirs }).state;
  const result = schema.withOwnStyles(imported, current);
  assert.deepEqual(result.styleOverrides, mine);
  assert.equal(result.snow, true, "the rest of the file is still imported");
  // Both ways in, an appearance file and a workspace theme, go through it.
  const studio = fs.readFileSync(path.join(__dirname, "..", "ui", "material-studio.js"), "utf8");
  assert.match(studio, /commit\(schema\.withOwnStyles\(theme\.materials, state\)\)/);
  assert.match(studio, /commit\(schema\.withOwnStyles\(result\.state, state\)\)/);
});

test("the server accepts the same files and properties the panel offers", () => {
  const source = fs.readFileSync(path.join(__dirname, "..", "src", "live_ui_css.rs"), "utf8");
  const list = (name) => [...new RegExp(`${name}: \\[&str; \\d+\\] = \\[([^\\]]*)\\]`).exec(source)[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  assert.deepEqual(list("EDITABLE_FILES"), pick.EDITABLE_FILES);
  assert.deepEqual(list("EDITABLE_PROPERTIES"), pick.EDITABLE_PROPERTIES);
  // Every editable file is one the page loads.
  const page = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
  for (const file of pick.EDITABLE_FILES) assert.ok(page.includes(`href="/${file}"`), file);
});

test("the snow pile is the context reading, and unknown draws no pile", () => {
  assert.equal(snow.pileHeight(50), snow.MAX_PILE_PX / 2);
  assert.equal(snow.pileHeight(null), null, "unknown is not an empty pile");
  assert.equal(snow.label(null), "context unknown");
  assert.equal(snow.label(42.4), "context 42%");
  // It clears when the context goes down, not on small wobbles or when it was unknown.
  assert.ok(snow.isClearOut(80, 12));
  assert.ok(!snow.isClearOut(80, 79));
  assert.ok(!snow.isClearOut(null, 12));
  assert.ok(!snow.isClearOut(12, 80));
});
