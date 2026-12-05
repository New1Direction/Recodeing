"use strict";

// The Pressings gallery: the plain functions behind what it shows, and the size of its files.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const model = require("../gallery/gallery-model.js");

const SECOND = 1000;
const MINUTE = 60 * SECOND;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const NOW = Date.UTC(2026, 11, 4, 12, 0, 0);

test("relative times read like a person wrote them", () => {
  assert.equal(model.relativeTime(NOW, NOW - 30 * SECOND), "just now");
  assert.equal(model.relativeTime(NOW, NOW + 5 * SECOND), "just now");
  assert.equal(model.relativeTime(NOW, NOW - 7 * MINUTE), "7 min ago");
  assert.equal(model.relativeTime(NOW, NOW - 3 * HOUR), "3 h ago");
  assert.equal(model.relativeTime(NOW, NOW - 2 * DAY), "2 days ago");
  assert.equal(model.relativeTime(NOW, NOW - 1 * DAY), "1 day ago");
  // Noon UTC stays on the same date in every time zone from UTC-11 to UTC+11.
  assert.equal(model.relativeTime(NOW, Date.UTC(2026, 10, 15, 12)), "Nov 15");
});

test("card meta is kind, when, and who can see it", () => {
  const summary = { kind: "page", updated_at_ms: NOW - 7 * MINUTE };
  assert.equal(model.cardMeta(summary, NOW), "page · 7 min ago · private");
});

test("the token comes only from #token= with 64 hex characters", () => {
  const token = "ab".repeat(32);
  assert.equal(model.tokenFromHash(`#token=${token}`), token);
  for (const hash of ["", "#", `#token=${token.slice(1)}`, `#token=${token}x`, `#x=${token}`,
    `#token=${token.toUpperCase()}`, `#token=${"zz".repeat(32)}`, null, undefined]) {
    assert.equal(model.tokenFromHash(hash), null, String(hash));
  }
});

test("empty kinds are hidden but All stays", () => {
  assert.deepEqual(model.sidebarCounts({ counts: { all: 0, page: 0 } }), [
    { key: "all", label: "All", count: 0 },
  ]);
  assert.deepEqual(model.sidebarCounts({ counts: { all: 3, page: 3 } }), [
    { key: "all", label: "All", count: 3 },
    { key: "page", label: "Pages", count: 3 },
  ]);
  assert.deepEqual(model.sidebarCounts({}), [{ key: "all", label: "All", count: 0 }]);
});

test("every gallery file is under 20 kB", () => {
  const dir = path.join(__dirname, "..", "gallery");
  for (const name of ["index.html", "gallery.css", "gallery.js", "gallery-model.js"]) {
    const size = fs.statSync(path.join(dir, name)).size;
    assert.ok(size < 20 * 1024, `${name} is ${size} bytes`);
  }
});

test("the theme follows how light the dashboard's background is", () => {
  assert.equal(model.modeFromColor("#0b0c10"), "dark");
  assert.equal(model.modeFromColor("#f3efe6"), "light");
  assert.equal(model.modeFromColor("#fff"), "light");
  assert.equal(model.modeFromColor("rgb(243, 239, 230)"), "light");
  assert.equal(model.modeFromColor("rgb(0 0 0 / 0.26)"), "dark");
  assert.equal(model.modeFromColor("not a colour"), "dark");
});

test("an upload puts index.html at the top", () => {
  const folder = [
    { name: "index.html", relative: "site/index.html" },
    { name: "app.css", relative: "site/css/app.css" },
  ];
  assert.deepEqual(model.placeUploads(folder), ["index.html", "css/app.css"]);
  assert.equal(model.uploadTitle(folder), "site");
  const lone = [{ name: "Report.html", relative: "" }, { name: "data.json", relative: "" }];
  assert.deepEqual(model.placeUploads(lone), ["index.html", "data.json"]);
  assert.equal(model.uploadTitle(lone), "Report");
  const two = [{ name: "a.html", relative: "" }, { name: "b.html", relative: "" }];
  assert.deepEqual(model.placeUploads(two), ["a.html", "b.html"]);
});

test("every element the script looks up is in the page", () => {
  const dir = path.join(__dirname, "..", "gallery");
  const html = fs.readFileSync(path.join(dir, "index.html"), "utf8");
  const script = fs.readFileSync(path.join(dir, "gallery.js"), "utf8");
  const ids = new Set([...html.matchAll(/\sid="([^"]+)"/g)].map((m) => m[1]));
  const wanted = new Set([...script.matchAll(/\$\("([^"]+)"\)/g)].map((m) => m[1]));
  assert.ok(wanted.size > 10, "the script looks elements up with $(\"id\")");
  for (const id of wanted) assert.ok(ids.has(id), `#${id} is not in index.html`);
});

test("the gallery never writes HTML from data", () => {
  const script = fs.readFileSync(path.join(__dirname, "..", "gallery", "gallery.js"), "utf8");
  assert.doesNotMatch(script, /innerHTML|outerHTML|insertAdjacentHTML|document\.write/);
});

test("a card's column is the card's own width", () => {
  // In WebKit the card button's implicit auto column grew past the button, so the 16:10 picture
  // came out taller than the card allowed for and squeezed the title to half its height.
  const css = fs.readFileSync(path.join(__dirname, "../gallery/gallery.css"), "utf8");
  const card = css.match(/^\.card \{([^}]*)\}/m);
  assert.ok(card, "gallery.css has a .card rule");
  assert.match(card[1], /grid-template-columns:\s*minmax\(0,\s*1fr\);/);
});

test("a version's caption says it is live even when it has a label", () => {
  assert.equal(model.versionCaption({ number: 2, label: "Initial publication" }, 2), "live · Initial publication");
  assert.equal(model.versionCaption({ number: 2, label: "" }, 2), "live");
  assert.equal(model.versionCaption({ number: 1, label: "draft" }, 2), "draft");
  assert.equal(model.versionCaption({ number: 1, label: "" }, 2), "");
});

test("an upload leaves out hidden files such as .DS_Store", () => {
  // Finder leaves .DS_Store in folders it opens; the server refuses any path starting with a dot.
  const folder = [
    { name: "index.html", relative: "site/index.html" },
    { name: ".DS_Store", relative: "site/.DS_Store" },
    { name: "HEAD", relative: "site/.git/HEAD" },
    { name: "app.css", relative: "site/css/app.css" },
  ];
  const kept = model.visibleUploads(folder);
  assert.deepEqual(kept.map((item) => item.relative), ["site/index.html", "site/css/app.css"]);
  assert.equal(kept[0], folder[0], "the same items come back, so their files stay with them");
  assert.deepEqual(model.placeUploads(kept), ["index.html", "css/app.css"]);
  assert.deepEqual(model.visibleUploads([{ name: ".env", relative: "" }]), []);
});

test("the page frame lets a page run scripts and open sandboxed tabs, nothing else", () => {
  // Without allow-same-origin, whatever loads in the frame (even the gallery itself, if a page
  // sends its frame there) runs in an opaque origin and cannot reach the gallery's stored key.
  // allow-popups lets a link open a new tab; without allow-popups-to-escape-sandbox that tab
  // inherits these same flags, so it is sandboxed too.
  const html = fs.readFileSync(path.join(__dirname, "..", "gallery", "index.html"), "utf8");
  const frame = /<iframe\b[^>]*\bid="frame"[^>]*>/.exec(html);
  assert.ok(frame, "the page frame is in index.html");
  const sandbox = /\bsandbox="([^"]*)"/.exec(frame[0]);
  assert.ok(sandbox, "the page frame has a sandbox attribute");
  const flags = sandbox[1].split(/\s+/).filter(Boolean);
  assert.deepEqual(flags, ["allow-scripts", "allow-popups"]);
  for (const never of ["allow-same-origin", "allow-popups-to-escape-sandbox", "allow-top-navigation"]) {
    assert.ok(!flags.includes(never), `the page frame must not have ${never}`);
  }
});
