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

/** The `display` of an element with these classes in a wide window: of the rule with the most classes, and of those the last. */
function shownAs(classes) {
  let best = { weight: 0, display: "" };
  for (const file of ["dashboard.css", "mobile.css"]) {
    const css = fs.readFileSync(path.join(UI_DIR, file), "utf8")
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/@media[^{]*\{(?:[^{}]*\{[^{}]*\})*[^{}]*\}/g, "");
    for (const [, selectors, body] of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      const display = body.match(/(?:^|[;\s])display:\s*([\w-]+)/)?.[1];
      if (!display) continue;
      for (const one of selectors.split(",").map((selector) => selector.trim())) {
        if (!/^(?:\.[\w-]+)+$/.test(one)) continue;
        const names = one.slice(1).split(".");
        if (names.length >= best.weight && names.every((name) => classes.includes(name))) best = { weight: names.length, display };
      }
    }
  }
  return best.display;
}

test("what only the phone's layout has does not show in a wide window", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "mobile.js"), "utf8");
  for (const name of ["mobile-tabbar", "mobile-drawer-backdrop", "mobile-drawer-close", "mobile-drawer-quick", "mobile-cloud-connect"]) {
    const classes = src.match(new RegExp(`el\\("\\w+", "([^"]*\\b${name})"`))[1].split(" ");
    assert.equal(shownAs(classes), "none", name);
  }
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
    "nav-home", "nav-board", "rail-threads-list", "nav-session", "nav-bots", "nav-files",
    "rail-tools-toggle", "rail-tools-list", "nav-walkaway", "nav-plugins", "nav-sessions", "rail-convs-list",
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

test("rebot-home hides cloud-server cards and zero-stat walls on local loopback", async () => {
  const src = fs.readFileSync(path.join(UI_DIR, "rebot-home.js"), "utf8");
  function makeEl(tag, id = "") {
    return {
      id,
      tagName: String(tag).toUpperCase(),
      className: "",
      textContent: "",
      hidden: false,
      style: {},
      dataset: {},
      children: [],
      get childNodes() { return this.children; },
      append(...nodes) { this.children.push(...nodes); },
      replaceChildren(...nodes) { this.children = [...nodes]; },
      setAttribute() {},
      removeAttribute() {},
      getAttribute: () => "false",
      addEventListener(type, fn) { this[`on_${type}`] = fn; },
      click() { this.on_click?.(); },
      classList: { add() {}, remove() {}, toggle() {}, contains: () => false },
      querySelector: () => null,
    };
  }
  function flattenText(node) {
    if (!node) return "";
    return [node.textContent || "", ...(node.children || []).map(flattenText)].join(" ");
  }

  async function runHome(protocol, hostname) {
    const homeView = makeEl("section", "home-view");
    const navHome = makeEl("button", "nav-home");
    const views = makeEl("div", "workspace-views");
    const byId = { "home-view": homeView, "nav-home": navHome, "workspace-views": views };
    const sandbox = {
      location: { protocol, hostname, origin: `${protocol}//${hostname}` },
      sessionStorage: makeStorage({ "recode-session-token": TOKEN_A }),
      localStorage: makeStorage(),
      navigator: { language: "en-US" },
      window: {},
      Event: class { constructor(type) { this.type = type; } },
      MutationObserver: class { observe() {} },
      switchView: () => {},
      setInterval: () => 1,
      clearInterval: () => {},
      setTimeout: () => 1,
      fetch: async (url) => ({
        ok: true,
        status: 200,
        json: async () => {
          if (url.includes("/api/takes")) return { takes: [{ id: "tk_1", title: "Fix media player", message_count: 4, verified_pass: true }] };
          if (url.includes("/api/workspaces")) return { current_name: "Recodeing", current: "/tmp/Recodeing", recent: [{ name: "Recodeing", path: "/tmp/Recodeing", current: true }] };
          if (url.includes("/api/bots/cloud/home")) return { summary: "All quiet", counts: { needs_you: 0, working: 0, portals: 0, boxes_running: 0 } };
          return { providers: [{ connected: true }], ports: [], runs: [] };
        },
      }),
      document: {
        readyState: "complete",
        hidden: false,
        body: makeEl("body"),
        createElement: (tag) => makeEl(tag),
        createElementNS: (_ns, tag) => makeEl(tag),
        getElementById: (id) => byId[id] || null,
        querySelector: () => null,
        querySelectorAll: () => [],
        addEventListener: () => {},
      },
    };
    sandbox.globalThis = sandbox;
    vm.runInNewContext(src, sandbox, { filename: "rebot-home.js" });
    await sandbox.RecodeRebotHome.refresh();
    sandbox.RecodeRebotHome.open();
    await new Promise((r) => setImmediate(r));
    return flattenText(homeView);
  }

  const localText = await runHome("http:", "127.0.0.1");
  assert.match(localText, /What are we building\?/);
  assert.match(localText, /Background/);
  assert.match(localText, /Folders/);
  assert.match(localText, /Recent chats/);
  assert.match(localText, /Fix media player/);
  assert.doesNotMatch(localText, /Preview links/);
  assert.doesNotMatch(localText, /Always-on apps/);
  assert.doesNotMatch(localText, /Macs for builds/);
  assert.doesNotMatch(localText, /All quiet/);

  const cloudText = await runHome("https:", "box.tail.ts.net");
  assert.match(cloudText, /Preview links/);
  assert.match(cloudText, /Always-on apps/);
  assert.match(cloudText, /Macs for builds/);
});
