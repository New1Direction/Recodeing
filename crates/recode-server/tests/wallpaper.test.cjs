"use strict";

// Wallpaper picker stills are drawn ahead of time (scripts/build-wallpaper-stills.sh). Drawing
// all 24 in the page took about 0.75 s of main-thread time in Safari's engine, which made the
// Appearance menu stutter when it opened, and in slices made the tiles fill in slowly.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const UI = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(UI, file), "utf8");
const MAX_STILL_CHARS = 80 * 1024;
const MAX_FILE_BYTES = 900 * 1024; // 24 scene stills and the presets' larger ones

function sceneIds() {
  const context = vm.createContext({
    document: { createElement: () => ({}) },
    window: { matchMedia: () => ({ matches: false }), devicePixelRatio: 1 },
  });
  vm.runInContext(read("wallpaper-scenes.js"), context);
  // Copied into this realm's arrays so they compare with deepEqual.
  return Array.from(context.RecodeScenes.list(), (scene) => scene.id);
}

function stills() {
  const context = vm.createContext({});
  vm.runInContext(read("wallpaper-stills.js"), context);
  return context.RecodeWallpaperStills;
}

test("every built-in scene has a still drawn ahead of time, and there are no extra ones", () => {
  assert.deepEqual(Object.keys(stills()).sort(), sceneIds().sort());
});

test("stills are small JPEG images", () => {
  for (const [id, url] of Object.entries(stills())) {
    assert.match(url, /^data:image\/jpeg;base64,[A-Za-z0-9+/=]+$/, id);
    assert.ok(url.length < MAX_STILL_CHARS, `${id} is ${url.length} characters`);
  }
  assert.ok(fs.statSync(path.join(UI, "wallpaper-stills.js")).size < MAX_FILE_BYTES);
});

test("the picker shows the stills and never draws scenes for them", () => {
  const picker = read("wallpaper.js");
  assert.ok(picker.includes("RecodeWallpaperStills"));
  assert.ok(!/\.thumbnail\(|thumbnailJob/.test(picker), "the picker must not draw stills in the page");
});

test("the page lazy-loads the stills on demand instead of blocking initial load", () => {
  const html = read("index.html");
  assert.equal(html.indexOf('src="/wallpaper-stills.js"'), -1, "index.html must not eagerly load wallpaper-stills.js");
  assert.ok(html.indexOf('src="/wallpaper.js"') > 0, "index.html loads wallpaper.js");
  const dashboard = read("dashboard.js");
  assert.ok(dashboard.includes("./wallpaper-stills.js"), "dashboard.js lazy-loads ./wallpaper-stills.js");
  const sw = read("sw.js");
  assert.ok(sw.includes('"./wallpaper-stills.js"'), "sw.js caches ./wallpaper-stills.js for offline use");
});

test("the offline worker caches every script and stylesheet the page loads", () => {
  const loaded = [...read("index.html").matchAll(/(?:src|href)="\/([\w.-]+\.(?:js|css))"/g)].map((m) => m[1]);
  const cached = new Set([...read("sw.js").matchAll(/"\.\/([\w./-]+)"/g)].map((m) => m[1]));
  assert.deepEqual(loaded.filter((file) => !cached.has(file)), []);
});
