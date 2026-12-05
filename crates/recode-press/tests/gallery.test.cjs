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
  assert.deepEqual(model.tabCounts({ counts: { all: 0, page: 0 } }), [
    { key: "all", label: "All", count: 0 },
  ]);
  assert.deepEqual(model.tabCounts({ counts: { all: 3, page: 3 } }), [
    { key: "all", label: "All", count: 3 },
    { key: "page", label: "Pages", count: 3 },
  ]);
  assert.deepEqual(model.tabCounts({}), [{ key: "all", label: "All", count: 0 }]);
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

test("a card previews its live version with no scripts and nothing to click", () => {
  const frame = model.previewFrame({ id: "a b", version: 3 }, "dark");
  assert.equal(frame.src, "/p/a%20b/v/3/?theme=dark");
  // An empty sandbox: the preview runs no script, submits no form and opens nothing. It is
  // stricter than the page frame, which a person opens on purpose.
  assert.equal(frame.sandbox, "");
  assert.equal(frame.loading, "lazy");
  assert.equal(frame.scrolling, "no", "a page taller than its preview shows no scrollbar");
  assert.equal(frame.tabindex, "-1");
  assert.equal(frame["aria-hidden"], "true");
  assert.equal(model.previewFrame({ id: "x", version: 1 }, "light").src, "/p/x/v/1/?theme=light");
});

test("the dashboard's theme values are kept only when they are plain CSS values", () => {
  const stack = '"Space Grotesk", "Avenir Next", -apple-system, BlinkMacSystemFont, "SF Pro Text", system-ui, sans-serif';
  assert.equal(model.themeValue("font-ui", stack), stack);
  assert.equal(model.themeValue("mat-edge", "color(srgb 0.087 0.094 0.12 / 0.66)"), "color(srgb 0.087 0.094 0.12 / 0.66)");
  assert.equal(model.themeValue("radius", "12px"), "12px");
  assert.equal(model.themeValue("accent", "  #7aa2f7 "), "#7aa2f7");
  const fetches = ["URL (x.png)", "@import 'x.css'", "expression(alert(1))", "image-set('x.png' 1x)", "image(x.png)", "cross-fade(x, y)", "src(x.png)"];
  for (const bad of ["red; background: red", "url(https://example.com/x.png)", "x } body { color: red", "a\\62 c", "</style>", "x".repeat(301), "", 7, null, ...fetches]) {
    assert.equal(model.themeValue("mat-edge", bad), null, String(bad).slice(0, 40));
  }
  assert.equal(model.themeValue("position", "fixed"), null, "only the names the gallery uses");
  assert.ok(model.THEME_NAMES.includes("font-display"));
});

test("the gallery brings its own copy of the app's font", () => {
  // The gallery is on its own origin with font-src 'self', so it cannot use the dashboard's.
  const css = fs.readFileSync(path.join(__dirname, "..", "gallery", "gallery.css"), "utf8");
  assert.match(css, /@font-face\s*\{[^}]*font-family:\s*"Space Grotesk";[^}]*url\("\.\/space-grotesk\.woff2"\)/);
});

test("a theme message sets every value it carries and clears every one it leaves out", () => {
  // Turning a material off in the dashboard sends no mat- values: the panels must go back to
  // the theme's own colour, not keep the last material.
  const style = model.themeStyle({ bg: "#101418", "mat-tint": "#101820", "mat-edge": "url(x)" });
  assert.equal(style["--bg"], "#101418");
  assert.equal(style["--mat-tint"], "#101820");
  assert.equal(style["--mat-edge"], null, "a refused value is cleared, not kept");
  assert.equal(style["--mat-opacity-pct"], null);
  assert.deepEqual(Object.keys(style).sort(), model.THEME_NAMES.map((name) => `--${name}`).sort());
});

test("a theme message redraws the previews only when the mode they were drawn in changes", () => {
  // The cards are first drawn in the Mac's own mode; the dashboard's first message must not load
  // every preview a second time when its background agrees.
  const dark = model.themeUpdate({ bg: "#101418", accent: "#7aa2f7" }, "dark");
  assert.equal(dark.mode, "dark");
  assert.equal(dark.redraw, false);
  assert.equal(dark.style["--accent"], "#7aa2f7");
  assert.equal(dark.style["--mat-tint"], null);
  assert.equal(model.themeUpdate({ bg: "#f7f5f0" }, "dark").redraw, true);
  for (const nothing of [null, undefined, "x", 7]) assert.equal(model.themeUpdate(nothing, "dark"), null);
});

test("the preview frame keeps its empty sandbox once it is an element", () => {
  // An empty sandbox means no scripts at all. Run the page's own el() on previewFrame, so a
  // change that drops empty attributes fails here rather than letting scripts run in every card.
  const source = fs.readFileSync(path.join(__dirname, "..", "gallery", "gallery.js"), "utf8");
  assert.match(source, /el\("iframe", M\.previewFrame\(/, "cards build their preview from previewFrame");
  const body = /\n  function el\(tag, props, \.\.\.children\) \{\n[\s\S]*?\n  \}\n/.exec(source);
  assert.ok(body, "el() is where the test expects it");
  const made = [];
  const document = {
    createElement(tag) {
      const node = { tag, attributes: {}, setAttribute(k, v) { this.attributes[k] = v; }, addEventListener() {}, append() {} };
      made.push(node);
      return node;
    },
  };
  const el = new Function("document", "Node", `${body[0]}; return el;`)(document, function Node() {});
  const frame = el("iframe", model.previewFrame({ id: "abc", live_version: 2 }, "dark"));
  assert.equal(frame.attributes.sandbox, "");
  assert.equal(frame.attributes.scrolling, "no");
  assert.equal(frame.attributes.tabindex, "-1");
});
