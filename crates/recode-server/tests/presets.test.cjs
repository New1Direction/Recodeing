"use strict";

// Appearance presets: each one sets the colour theme, font, glass look and wallpaper together.
// These check that every preset names things that exist, makes a valid appearance, has a still
// drawn from its current colours, and that the menu leads with them.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const UI = path.join(__dirname, "..", "ui");
const presets = require("../ui/appearance-presets.js");
const schema = require("../ui/material-schema.js");
const { themeColors } = require("../../../scripts/theme-colors.cjs");

const read = (file) => fs.readFileSync(path.join(UI, file), "utf8");
const MIN_PRESETS = 12;

function sceneIds() {
  const context = vm.createContext({
    document: { createElement: () => ({}) },
    window: { matchMedia: () => ({ matches: false }), devicePixelRatio: 1 },
  });
  vm.runInContext(read("wallpaper-scenes.js"), context);
  return new Set(Array.from(context.RecodeScenes.list(), (scene) => scene.id));
}

function presetStills() {
  const context = vm.createContext({});
  vm.runInContext(read("wallpaper-stills.js"), context);
  return context.RecodePresetStills || {};
}

test("there are at least a dozen presets, each with its own id and name", () => {
  const { PRESETS } = presets;
  assert.ok(PRESETS.length >= MIN_PRESETS, `${PRESETS.length} presets`);
  assert.equal(new Set(PRESETS.map((preset) => preset.id)).size, PRESETS.length);
  assert.equal(new Set(PRESETS.map((preset) => preset.name)).size, PRESETS.length);
});

test("every preset names a built-in theme, font, look and wallpaper scene", () => {
  const themes = themeColors();
  const scenes = sceneIds();
  for (const preset of presets.PRESETS) {
    assert.ok(themes[preset.theme], `${preset.id}: theme ${preset.theme}`);
    assert.ok(presets.FONTS.includes(preset.font), `${preset.id}: font ${preset.font}`);
    assert.ok(schema.findLook(preset.look), `${preset.id}: look ${preset.look}`);
    assert.ok(scenes.has(preset.wallpaper.scene), `${preset.id}: scene ${preset.wallpaper.scene}`);
  }
});

test("each preset makes a valid appearance with its look and the theme's own accent", () => {
  for (const preset of presets.PRESETS) {
    const start = schema.defaultState();
    const before = JSON.stringify(start);
    const next = presets.materialsFor(start, preset);
    assert.equal(JSON.stringify(start), before, `${preset.id} changed the state it was given`);
    const checked = schema.validateState(next);
    assert.ok(checked.ok, `${preset.id}: ${checked.error}`);
    assert.equal(checked.state.look.id, preset.look);
    assert.equal(checked.state.chrome.accent, null, `${preset.id} keeps the theme's accent`);
    assert.equal(checked.state.hover.enabled, true);
  }
});

test("a preset's material changes reach its glass", () => {
  const outrun = presets.PRESETS.find((preset) => preset.id === "outrun");
  const state = schema.validateState(presets.materialsFor(schema.defaultState(), outrun)).state;
  assert.equal(state.global.material.tint, outrun.patch.all.tint);
});

test("a preset's wallpaper keeps whether it reacts to the agent", () => {
  const [preset] = presets.PRESETS;
  assert.equal(presets.selectionFor(preset, { reactive: false }).reactive, false);
  assert.equal(presets.selectionFor(preset, null).reactive, true);
  assert.equal(presets.selectionFor(preset, null).source, `builtin:${preset.wallpaper.scene}`);
});

test("a preset is in use only while its theme, wallpaper and look all match", () => {
  const [preset] = presets.PRESETS;
  const live = { themeId: preset.theme, wallpaperSource: `builtin:${preset.wallpaper.scene}`, lookId: preset.look };
  assert.equal(presets.isInUse(preset, live), true);
  assert.equal(presets.isInUse(preset, { ...live, themeId: "other" }), false);
  assert.equal(presets.isInUse(preset, { ...live, wallpaperSource: "none" }), false);
  assert.equal(presets.isInUse(preset, { ...live, lookId: null }), false);
});

test("every preset has a still drawn from its current scene and theme colours", () => {
  const stills = presetStills();
  const themes = themeColors();
  assert.deepEqual(Object.keys(stills).sort(), presets.PRESETS.map((preset) => preset.id).sort());
  for (const preset of presets.PRESETS) {
    const still = stills[preset.id];
    assert.match(still.url, /^data:image\/jpeg;base64,/, preset.id);
    assert.equal(still.key, presets.stillKey(preset, themes[preset.theme]), `${preset.id}: run scripts/build-wallpaper-stills.sh`);
  }
});

test("the menu leads with presets and keeps every other control under a closed Customize", () => {
  const html = read("index.html");
  const presetsAt = html.indexOf('id="appearance-presets"');
  const customizeTag = /<details class="theme-pop-more" id="appearance-customize"[^>]*>/.exec(html);
  assert.ok(presetsAt > 0 && customizeTag, "both sections are in the menu");
  assert.ok(presetsAt < customizeTag.index, "presets come first");
  assert.ok(!/\bopen\b/.test(customizeTag[0]), "Customize starts closed");
  const end = html.indexOf("</aside>", customizeTag.index);
  const inside = html.slice(customizeTag.index, end);
  for (const id of ["wallpaper-controls", "material-studio", "theme-grid", "font-pills", "backdrop-controls", "mods-list"]) {
    assert.ok(inside.includes(`id="${id}"`), `${id} is under Customize`);
  }
  assert.ok(html.indexOf('src="/appearance-presets.js"') > html.indexOf('src="/material-schema.js"'));
});
