"use strict";
// The Pressings view (ui/pressings-view.js): it frames the gallery, sends it the dashboard's
// colours, and answers "Ask an agent" by filling the composer, never by sending.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { SCREEN_PARTS } = require("./page_script.cjs");
const view = require("../ui/pressings-view.js");

const FILE = path.join(__dirname, "..", "ui", "pressings-view.js");
const GALLERY = "http://127.0.0.1:4567";
const TOKEN = "a".repeat(64);

/** A small DOM: enough for the view to build its frame and messages. */
function shim(sessionBody, options = {}) {
  const listeners = {};
  const observed = [];
  const surfacesAsked = [];
  const posted = [];
  const fetches = [];
  const element = (tag) => {
    const node = {
      tagName: tag.toUpperCase(),
      classList: { toggle() {} },
      children: [],
      attributes: {},
      listeners: {},
      textContent: "",
      setAttribute(name, value) { this.attributes[name] = String(value); },
      append(...nodes) { this.children.push(...nodes); },
      replaceChildren(...nodes) { this.children = nodes; },
      addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); },
    };
    if (tag === "iframe") {
      node.contentWindow = { postMessage: (data, origin) => posted.push({ data, origin }) };
    }
    return node;
  };
  const root = { style: {}, attributes: {} };
  const colours = { "--bg": "#101418", "--panel": "#151a20", "--card": "#1b2129", "--text": "#e6edf3",
    "--muted": "#8b949e", "--border": "#30363d", "--mint": "#4ade80", "--mint-soft": "rgba(74, 222, 128, 0.12)",
    "--radius": "12px", "--font-ui": '"Space Grotesk",\n    "Avenir Next",\n    system-ui' };
  const composerEvents = [];
  const composer = {
    value: "",
    focused: false,
    focus() { this.focused = true; },
    dispatchEvent(event) { composerEvents.push(event.type); return true; },
  };
  let chatShown = 0;
  const document = { documentElement: root, createElement: element };
  const deps = {
    document,
    ...vm.runInNewContext(`${SCREEN_PARTS}\n({ screenHead, emptyScreen })`, { document }),
    window: { addEventListener: (type, fn) => (listeners[type] ||= []).push(fn) },
    getComputedStyle: () => ({ getPropertyValue: (name) => ` ${colours[name] || ""}` }),
    MutationObserver: class { observe(target, init) { observed.push(init); } },
    flatSurface: (surface) => { surfacesAsked.push(surface); return options.flat || null; },
    fetch: async (url, init) => {
      fetches.push({ url, init });
      return { ok: true, status: 200, json: async () => sessionBody };
    },
    apiHeaders: () => ({ Authorization: "Bearer dash" }),
    showChat: () => { chatShown += 1; },
    composer,
  };
  return {
    deps, posted, fetches, composer, composerEvents, observed, surfacesAsked,
    chatShown: () => chatShown,
    message: (event) => (listeners.message || []).forEach((fn) => fn(event)),
  };
}

async function openGallery(options) {
  const page = shim({ origin: GALLERY, token: TOKEN }, options);
  const panel = page.deps.document.createElement("section");
  const pressings = view.create(page.deps);
  await pressings.open(panel);
  const frame = panel.children.find((node) => node.tagName === "IFRAME");
  assert.ok(frame, "the gallery is framed");
  return { page, panel, frame };
}

test("the gallery is framed with its token and gets the dashboard's colours", async () => {
  const { page, frame } = await openGallery();
  assert.equal(frame.src, `${GALLERY}/#token=${TOKEN}`);
  assert.equal(frame.title, "Pressings");
  assert.equal(frame.attributes.sandbox, undefined, "the gallery is Recodeing's own page");
  assert.equal(page.fetches[0].url, "/api/pressings/session");
  assert.equal(page.fetches[0].init.method, "POST");
  frame.listeners.load.forEach((fn) => fn());
  const theme = page.posted.find((p) => p.data.type === "recode:pressings:theme");
  assert.ok(theme, "the theme is posted on load");
  assert.equal(theme.origin, GALLERY);
  assert.equal(theme.data.vars.bg, "#101418");
  assert.equal(theme.data.vars.accent, "#4ade80");
});

test("an ask from another frame or origin is ignored", async () => {
  const { page, frame } = await openGallery();
  const ask = { type: "recode:pressings:ask" };
  page.message({ source: {}, origin: GALLERY, data: ask });
  page.message({ source: frame.contentWindow, origin: "http://127.0.0.1:9", data: ask });
  page.message({ source: frame.contentWindow, origin: GALLERY, data: { type: "something else" } });
  assert.equal(page.chatShown(), 0);
  assert.equal(page.composer.value, "");
});

test("an ask from the gallery fills the composer and never sends", async () => {
  const { page, frame } = await openGallery();
  page.message({ source: frame.contentWindow, origin: GALLERY, data: { type: "recode:pressings:ask" } });
  assert.equal(page.chatShown(), 1);
  assert.equal(page.composer.value, view.ASK_TEXT);
  assert.equal(view.ASK_TEXT, "Make a page and publish it with publish_pressing: ");
  assert.ok(page.composer.focused);
  assert.deepEqual(page.composerEvents, ["input"], "no submit, no keydown");
  assert.equal(page.fetches.length, 1, "nothing but the session was fetched");
  page.composer.value = "my draft";
  page.message({ source: frame.contentWindow, origin: GALLERY, data: { type: "recode:pressings:ask" } });
  assert.equal(page.composer.value, `${view.ASK_TEXT}my draft`, "a draft is kept");
});

test("without Pressings the view says why and frames nothing", async () => {
  const page = shim({ origin: null, message: "Pressings isn't available in the demo." });
  const panel = page.deps.document.createElement("section");
  await view.create(page.deps).open(panel);
  assert.ok(!panel.children.some((node) => node.tagName === "IFRAME"));
  assert.match(JSON.stringify(panel.children), /isn't available in the demo/);
});

test("the view writes no HTML from data", () => {
  const source = fs.readFileSync(FILE, "utf8");
  assert.doesNotMatch(source, /innerHTML|outerHTML|insertAdjacentHTML|document\.write/);
});

test("the file stays under 20 kB", () => {
  assert.ok(fs.statSync(FILE).size < 20 * 1024);
});

function postedTheme(page, frame) {
  frame.listeners.load.forEach((fn) => fn());
  return page.posted.filter((p) => p.data.type === "recode:pressings:theme").at(-1).data.vars;
}

test("the gallery gets the dashboard's fonts, accent shades and corners", async () => {
  const { page, frame } = await openGallery();
  const vars = postedTheme(page, frame);
  assert.equal(vars["font-ui"], '"Space Grotesk", "Avenir Next", system-ui', "one line, as CSS reads it");
  assert.equal(vars["accent-soft"], "rgba(74, 222, 128, 0.12)");
  assert.equal(vars.radius, "12px");
  assert.ok(page.observed[0].attributeFilter.includes("data-font"), "a new font preset is sent too");
});

test("the gallery's panels take the dashboard's panel material, as drawn without blur", async () => {
  const flat = { tint: "#101820", tintPct: 20, opacityPct: 72, borderColor: "#d5dbe4", borderPct: 22, radius: 14 };
  const { page, frame } = await openGallery({ flat });
  const vars = postedTheme(page, frame);
  assert.deepEqual(page.surfacesAsked.at(-1), "inspector");
  assert.equal(vars["mat-tint"], "#101820");
  assert.equal(vars["mat-tint-pct"], "20%");
  assert.equal(vars["mat-opacity-pct"], "72%");
  assert.equal(vars["mat-edge"], "#d5dbe4");
  assert.equal(vars["mat-edge-pct"], "22%");
  assert.equal(vars["mat-radius"], "14px");
});

test("without a panel material the gallery gets none, so it draws the theme's panels", async () => {
  const { page, frame } = await openGallery();
  const vars = postedTheme(page, frame);
  assert.deepEqual(Object.keys(vars).filter((name) => name.startsWith("mat-")), []);
});
