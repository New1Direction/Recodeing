"use strict";
// Every screen is made of the same parts, and the shell has one place for each thing.
//
// The parts (buttons, segments, tabs, tags, fields, the head of a screen) are written once, in the "Parts" block of
// dashboard.css. A screen says where a part stands. It never gives a part a shape, a colour or a size of its own: that
// is how six kinds of main button came about.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const UI = path.join(__dirname, "../ui");
const read = (file) => fs.readFileSync(path.join(UI, file), "utf8");
const html = read("index.html");
const styles = fs.readdirSync(UI).filter((file) => file.endsWith(".css"));

const VOID = new Set(["input", "img", "br", "hr", "link", "meta", "path", "rect", "circle", "line", "polyline", "polygon"]);

/** The markup inside the element whose opening tag has `mark`, up to its own closing tag. */
function inside(mark) {
  const at = html.indexOf(mark);
  assert.ok(at > 0, `${mark} is on the page`);
  const start = html.indexOf(">", at) + 1;
  let depth = 1;
  for (const tag of html.slice(start).matchAll(/<(\/?)([a-z][a-z0-9]*)\b[^>]*?(\/?)>/g)) {
    if (VOID.has(tag[2]) || tag[3]) continue;
    depth += tag[1] ? -1 : 1;
    if (depth === 0) return html.slice(start, start + tag.index);
  }
  throw new Error(`${mark} is never closed`);
}

const ids = (markup) => [...markup.matchAll(/<button\b[^>]*?\bid="([^"]+)"/g)].map((found) => found[1]);

// ---- the shell --------------------------------------------------------------------------------

test("the top bar has only what belongs to the open work", () => {
  const bar = ids(inside('class="top-actions"'));
  assert.deepEqual(bar.filter((id) => !id.startsWith("split-")), ["changes-trigger", "inspector-toggle"]);
  assert.ok(bar.includes("split-trigger"));
});

test("what sets Recodeing up is at the foot of the side bar", () => {
  const foot = ids(inside('class="rail-footer"'));
  assert.deepEqual(foot, ["models-trigger", "theme-trigger", "shortcuts-trigger"]);
});

test("what the agent may do is chosen where the message is written", () => {
  assert.ok(ids(inside('class="compose-controls"')).includes("perm-trigger"));
  assert.equal(html.split('id="perm-trigger"').length, 2, "there is one such button");
});

test("saving chats is switched on where the saved chats are", () => {
  assert.ok(ids(inside('id="saved-sessions-view"')).includes("vault-trigger"));
});

test("what a message seldom needs is behind one plus", () => {
  assert.deepEqual(ids(inside('id="composer-plus-menu"')), [
    "composer-attach-btn",
    "composer-at-btn",
    "composer-slash-btn",
    "composer-keep-rolling",
  ]);
  const bar = ids(inside('class="compose-controls"'));
  for (const id of ["composer-attach-btn", "composer-at-btn", "composer-slash-btn"]) assert.ok(!bar.includes(id), id);
});

test("no script puts a button of its own in sight in the top bar", () => {
  const known = {
    // The one that makes the More menu, and those it takes out of sight.
    "studio-hub.js": "the More menu",
    "app-creator.js": "app-new-trigger",
    "bakeoff.js": "rc-bakeoff-trigger",
    "multiplayer.js": "mp-share-trigger",
    "orb-fleet.js": "orb-fleet-trigger",
    "ship.js": "rc-ship-trigger",
    "phone-pair.js": "rc-phone-pair-badge",
  };
  const hub = read("studio-hub.js");
  for (const file of fs.readdirSync(UI).filter((name) => name.endsWith(".js"))) {
    if (!read(file).includes("top-actions")) continue;
    assert.ok(known[file], `${file} adds to the top bar; add to the More menu in studio-hub.js instead`);
    if (file !== "studio-hub.js") assert.ok(hub.includes(`"${known[file]}"`), `${known[file]} is in the More menu`);
  }
});

// ---- the parts --------------------------------------------------------------------------------

/** Each rule of a stylesheet as [selector list, declarations]. Comments and the names of at-rules are left out. */
function rules(css) {
  const plain = css.replace(/\/\*[\s\S]*?\*\//g, "");
  return [...plain.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map(([, selector, body]) => [selector.trim(), body]);
}

/** The commas of a selector list that are not inside brackets. */
function split(selector) {
  const parts = [""];
  let depth = 0;
  for (const ch of selector) {
    if (ch === "(" || ch === "[") depth += 1;
    if (ch === ")" || ch === "]") depth -= 1;
    if (ch === "," && depth === 0) parts.push("");
    else parts[parts.length - 1] += ch;
  }
  return parts.map((part) => part.trim());
}

const dashboard = read("dashboard.css");
const START = "/* Parts\n";
const END = "/* End of the parts */";
const parts = dashboard.slice(dashboard.indexOf(START), dashboard.indexOf(END));

test("the parts are written once, in one block", () => {
  assert.ok(dashboard.includes(START) && dashboard.includes(END));
  assert.equal(dashboard.split(START).length, 2);
});

test("no screen gives a button, tab or tag a look of its own", () => {
  const names = new Set([...parts.matchAll(/\.([a-z][\w-]*(?:btn|button|pill|badge|tab|chip|seg|opt|subtab|state))\b/g)].map((m) => m[1]));
  names.add("button");
  const look = /(?:^|;)\s*(?:height|min-height|border-radius|background|background-color|font-size|font-weight|box-shadow|text-transform)\s*:/;
  const found = [];
  for (const file of styles) {
    // Phones have fingers instead of a pointer: their sizes are in their own file. In appearance.css are the looks that a
    // person can choose for the toolbar.
    if (file === "mobile.css" || file === "appearance.css") continue;
    const css = file === "dashboard.css" ? dashboard.replace(parts, "") : read(file);
    for (const [selector, body] of rules(css)) {
      if (!look.test(body)) continue;
      for (const one of split(selector)) {
        const last = one.split(/\s+|>/).pop().replace(/:(?:is|not|where|has)\([^)]*\)/g, "").replace(/::?[\w-]+(\([^)]*\))?/g, "");
        if (/::/.test(one)) continue;
        const classes = [...last.matchAll(/\.([\w-]+)/g)].map((m) => m[1]);
        if (classes.length && classes.every((name) => names.has(name) || /^(?:active|is-|primary|quiet|secondary|tiny)/.test(name)) && classes.some((name) => names.has(name))) {
          found.push(`${file}: ${one}`);
        }
      }
    }
  }
  assert.deepEqual(found, []);
});

test("labels are written as sentences, never in capitals", () => {
  assert.deepEqual(styles.filter((file) => /text-transform:\s*uppercase/.test(read(file))), []);
});

test("there is one accent, the theme's", () => {
  const second = /--send-bg|--send-hover|#3b82f6|#2563eb|rgba\(59,\s*130,\s*246|rgba\(96,\s*165,\s*250/i;
  // The colour of a Python file and of blue text in a terminal says something; it is not an accent.
  const means = /ansi-|tone-py/;
  const found = [];
  for (const file of styles) {
    for (const [selector, body] of rules(read(file))) if (second.test(body) && !means.test(selector)) found.push(`${file}: ${selector.slice(0, 80)}`);
  }
  assert.deepEqual(found, []);
});

test("corners come from the theme's radius", () => {
  const found = [];
  for (const file of styles) {
    if (["mobile.css", "appearance.css", "material.css"].includes(file)) continue;
    for (const [selector, body] of rules(read(file))) {
      for (const [, value] of body.matchAll(/border(?:-[a-z]+-[a-z]+)?-radius:\s*([^;]+)/g)) {
        for (const px of value.matchAll(/(?<![\w.-])([\d.]+)px/g)) {
          // A hair of rounding on a line, and the full round of a tag or a dot, are not corners of a part.
          if (Number(px[1]) >= 4 && Number(px[1]) < 20) found.push(`${file}: ${selector.slice(0, 80)} ${value.trim()}`);
        }
      }
    }
  }
  assert.deepEqual(found, []);
});
