"use strict";

// The wallpaper picker offers the person's own files only. The 24 built-in scenes, their
// stills and the appearance presets that used them were removed; these tests keep the rest
// working and keep the removed files from being loaded again by accident.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { dashboardScript } = require("./page_script.cjs");

const UI = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(UI, file), "utf8");
const REMOVED = ["wallpaper-scenes.js", "wallpaper-stills.js", "appearance-presets.js"];

/** Just enough of an element for wallpaper.js: children, classes, data and listeners. */
function makeElement(tag) {
  const classes = new Set();
  const node = {
    tagName: String(tag).toUpperCase(),
    children: [],
    dataset: {},
    attributes: {},
    listeners: {},
    hidden: false,
    style: { setProperty() {} },
    classList: {
      add: (name) => classes.add(name),
      remove: (name) => classes.delete(name),
      toggle: (name, on) => (on ? classes.add(name) : classes.delete(name)),
      contains: (name) => classes.has(name),
    },
    get className() {
      return [...classes].join(" ");
    },
    set className(value) {
      classes.clear();
      for (const name of String(value).split(/\s+/).filter(Boolean)) classes.add(name);
    },
    setAttribute(name, value) {
      node.attributes[name] = String(value);
    },
    getAttribute: (name) => node.attributes[name] ?? null,
    removeAttribute(name) {
      delete node.attributes[name];
    },
    append(...nodes) {
      node.children.push(...nodes);
    },
    replaceChildren(...nodes) {
      node.children = [...nodes];
    },
    remove() {},
    addEventListener(type, handler) {
      (node.listeners[type] ||= []).push(handler);
    },
    contains: () => false,
    play: () => Promise.resolve(),
    pause() {},
    load() {},
    click() {
      for (const handler of node.listeners.click || []) handler({});
    },
    /** Every descendant, depth first. */
    all() {
      return node.children.flatMap((child) => [child, ...child.all()]);
    },
    querySelectorAll(selector) {
      assert.equal(selector, ".wp-tile[data-source]");
      return node.all().filter((child) => child.classList.contains("wp-tile") && child.dataset.source !== undefined);
    },
  };
  return node;
}

/** Runs wallpaper.js in a page that has the layer and the picker's mount, and starts it. */
async function startPicker({ stored, library }) {
  const media = makeElement("div");
  const scrim = makeElement("div");
  const layer = makeElement("div");
  layer.querySelector = (selector) => (selector === ".wallpaper-media" ? media : scrim);
  const mount = makeElement("div");
  const root = makeElement("html");
  const requests = [];
  const page = {
    document: {
      hidden: false,
      documentElement: root,
      createElement: makeElement,
      getElementById: (id) => ({ "wallpaper-layer": layer, "wallpaper-controls": mount })[id] || null,
      addEventListener() {},
    },
    getComputedStyle: () => ({ getPropertyValue: () => "" }),
    localStorage: { getItem: () => (stored ? JSON.stringify(stored) : null), setItem() {} },
    requestAnimationFrame: (run) => run(),
    CustomEvent: class {},
    setTimeout,
    clearTimeout,
    dispatchEvent() {},
    fetch: async (url, init = {}) => {
      requests.push(`${init.method || "GET"} ${url}`);
      if (!library) throw new Error("no local app");
      const json = (body) => ({ ok: true, headers: { get: () => "application/json" }, json: async () => body });
      if (url === "/api/wallpapers") return json(library);
      if (url.endsWith("/ticket")) return json({ url: "/wallpaper/t/abc", kind: "video" });
      return json({ ok: true });
    },
  };
  page.window = page;
  page.globalThis = page;
  vm.runInNewContext(read("wallpaper.js"), page, { filename: "wallpaper.js" });
  const picker = page.RecodeWallpaper.init({ apiHeaders: () => ({}) });
  assert.ok(picker, "the picker starts without any scene script loaded");
  await new Promise((resolve) => setTimeout(resolve, 20));
  const tiles = mount.all().filter((node) => node.classList.contains("wp-tile"));
  return { page, layer, media, mount, tiles, requests };
}

test("the picker lists no wallpaper, the person's files and an add tile, and shows the saved file", async () => {
  const { page, layer, media, tiles } = await startPicker({
    library: {
      items: [{ name: "sea.webm", kind: "video", bytes: 2048 }],
      max_bytes: 1024,
      selection: { source: "file:sea.webm", dim: 20, blur: 0, reactive: true },
    },
  });
  assert.deepEqual(
    tiles.map((tile) => tile.dataset.source || "add"),
    ["none", "file:sea.webm", "add"],
  );
  assert.equal(page.RecodeWallpaper.currentSelection().source, "file:sea.webm");
  assert.equal(layer.hidden, false);
  assert.deepEqual(
    media.children.map((node) => [node.tagName, node.src]),
    [["VIDEO", "/wallpaper/t/abc"]],
  );
});

test("a damaged choice does not hide the library, and the picker says what is wrong", async () => {
  const { mount, tiles, requests } = await startPicker({
    library: {
      items: [{ name: "sea.webm", kind: "video", bytes: 2048 }],
      max_bytes: 1024,
      selection: null,
      selection_error: { error: "state_file_damaged", message: "`/config/selection.json` is damaged." },
    },
  });
  assert.deepEqual(
    tiles.map((tile) => tile.dataset.source || "add"),
    ["none", "file:sea.webm", "add"],
  );
  const said = mount.all().map((node) => node.textContent || "");
  assert.ok(said.some((text) => text.includes("`/config/selection.json` is damaged.")));
  assert.ok(!requests.some((request) => request.startsWith("POST /api/wallpapers/selection")));
});

test("a choice saved for a built-in scene reads as no wallpaper", async () => {
  const { page, layer, media, tiles } = await startPicker({
    stored: { source: "builtin:koi", dim: 20, blur: 4, reactive: false },
    library: null, // the browser-only build has no local app to ask
  });
  assert.equal(page.RecodeWallpaper.currentSelection().source, "none");
  assert.equal(page.RecodeWallpaper.currentSelection().blur, 4, "the rest of the saved choice is kept");
  assert.equal(layer.hidden, true);
  assert.equal(media.children.length, 0);
  assert.deepEqual(
    tiles.map((tile) => tile.dataset.source || "add"),
    ["none", "add"],
  );
  assert.equal(tiles[1].disabled, true, "adding a file needs the local app");
});

test("the removed scene, still and preset files are gone and nothing loads them", () => {
  const page = `${read("index.html")}\n${dashboardScript()}\n${read("sw.js")}\n${read("wallpaper.js")}`;
  for (const file of REMOVED) {
    assert.equal(fs.existsSync(path.join(UI, file)), false, `${file} is still in the page folder`);
    assert.equal(page.includes(file), false, `${file} is still named by the page`);
  }
  assert.equal(page.includes("RecodeScenes"), false);
  assert.equal(page.includes("RecodeAppearancePresets"), false);
});

test("the offline worker caches every script and stylesheet the page loads", () => {
  const loaded = [...read("index.html").matchAll(/(?:src|href)="\/([\w.-]+\.(?:js|css))"/g)].map((m) => m[1]);
  const cached = new Set([...read("sw.js").matchAll(/"\.\/([\w./-]+)"/g)].map((m) => m[1]));
  assert.deepEqual(loaded.filter((file) => !cached.has(file)), []);
});
