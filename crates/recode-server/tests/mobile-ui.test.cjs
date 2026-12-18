"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const UI_DIR = path.join(__dirname, "..", "ui");
const TOKEN_A = "a".repeat(64);
const TOKEN_B = "b".repeat(64);

function makeStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
  };
}

function runMobileScript({ protocol, hash = "", session = {}, local = {} }) {
  const src = fs.readFileSync(path.join(UI_DIR, "mobile.js"), "utf8");
  const sessionStorage = makeStorage(session);
  const localStorage = makeStorage(local);
  const sandbox = {
    location: { protocol, hash, origin: `${protocol}//example.test`, pathname: "/", search: "" },
    sessionStorage,
    localStorage,
    document: { readyState: "loading", addEventListener: () => {} },
    window: { innerWidth: 390, innerHeight: 844, addEventListener: () => {} },
    URL,
  };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(src, sandbox, { filename: "mobile.js" });
  return { sessionStorage, localStorage };
}

test("mobile.js parses cleanly and never uses innerHTML or outerHTML", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "mobile.js"), "utf8");
  new vm.Script(src, { filename: "mobile.js" });
  assert.equal(src.includes("innerHTML"), false);
  assert.equal(src.includes("outerHTML"), false);
});

test("mobile.js persists cloud token on https origins and never touches localStorage on loopback http", () => {
  const httpsFromHash = runMobileScript({ protocol: "https:", hash: `#${TOKEN_A}` });
  assert.equal(httpsFromHash.localStorage.getItem("recode-cloud-token"), TOKEN_A);

  const httpsRestore = runMobileScript({
    protocol: "https:",
    local: { "recode-cloud-token": TOKEN_B },
  });
  assert.equal(httpsRestore.sessionStorage.getItem("recode-session-token"), TOKEN_B);

  const loopbackHttp = runMobileScript({
    protocol: "http:",
    hash: `#${TOKEN_A}`,
    local: { "recode-cloud-token": TOKEN_B },
  });
  assert.equal(loopbackHttp.localStorage.getItem("recode-cloud-token"), TOKEN_B);
  assert.equal(loopbackHttp.sessionStorage.getItem("recode-session-token"), null);
});

test("index.html wires iOS PWA metadata, mobile.css last, and mobile.js before dashboard.js", () => {
  const html = fs.readFileSync(path.join(UI_DIR, "index.html"), "utf8");
  assert.match(html, /viewport-fit=cover/);
  assert.match(html, /apple-mobile-web-app-capable/);
  assert.match(html, /apple-touch-icon/);
  const dashCss = html.indexOf('href="/dashboard.css"');
  const mobCss = html.indexOf('href="/mobile.css"');
  assert.ok(dashCss > 0 && mobCss > dashCss, "mobile.css must load after dashboard.css");
  const mobJs = html.indexOf('src="/mobile.js"');
  const dashJs = html.indexOf('src="/dashboard.js"');
  assert.ok(mobJs > 0 && mobJs < dashJs, "mobile.js must execute before dashboard.js");
  assert.ok(html.includes('id="nav-home"'), "Rebot Home tab must exist");
  assert.ok(html.includes('id="rail-tools-toggle"'), "collapsible Tools folder must exist");
  assert.ok(html.includes('id="home-view"'), "Rebot Home view panel must exist");
});

test("rebot-home.js parses cleanly, uses zero innerHTML and never says Puck", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "rebot-home.js"), "utf8");
  new vm.Script(src, { filename: "rebot-home.js" });
  assert.equal(src.includes("innerHTML"), false);
  assert.equal(src.includes("outerHTML"), false);
  for (const file of ["rebot-home.js", "rebot-home.css", "bots-cloud.js", "portal-overlay.js", "mobile.js", "mobile.css"]) {
    const content = fs.readFileSync(path.join(UI_DIR, file), "utf8");
    assert.equal(/\bPuck\b/.test(content), false, `${file} must use Rebot instead of Puck`);
  }
});

test("the sidebar keeps Bots with the views and only conversations under History", () => {
  const html = fs.readFileSync(path.join(UI_DIR, "index.html"), "utf8");
  const nav = html.slice(html.indexOf('<nav class="rail-nav"'), html.indexOf("</nav>", html.indexOf('<nav class="rail-nav"')));
  const order = [
    "nav-home", "nav-session", "nav-bots", "nav-walkaway", "nav-files",
    "rail-tools-toggle", "rail-tools-list", "nav-sessions", "rail-threads-list", "rail-convs-list",
  ].map((id) => nav.indexOf(`id="${id}"`));
  assert.ok(order.every((at) => at >= 0), "every sidebar entry must exist");
  assert.deepEqual(order, [...order].sort((a, b) => a - b));
  assert.equal(/<button/.test(nav.slice(order.at(-1))), false, "no view may follow the conversation list");
});

test("every sidebar button has its own icon", () => {
  const html = fs.readFileSync(path.join(UI_DIR, "index.html"), "utf8");
  const rail = html.slice(html.indexOf('<aside class="rail"'), html.indexOf("</aside>"));
  const icons = [...rail.matchAll(/<svg[^>]*rail-glyph[^>]*>(.*?)<\/svg>/g)].map((m) => m[1]);
  assert.ok(icons.length > 10);
  assert.equal(new Set(icons).size, icons.length);
});
