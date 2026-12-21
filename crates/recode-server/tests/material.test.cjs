"use strict";

// Material schema: presets, validation of outside data, and import safety.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const schema = require("../ui/material-schema.js");

test("there are at least nine built-in materials and each differs from every other", () => {
  assert.ok(schema.PRESETS.length >= 9);
  const signatures = schema.PRESETS.map((preset) => JSON.stringify(preset.material));
  assert.equal(new Set(signatures).size, schema.PRESETS.length);
  assert.equal(new Set(schema.PRESETS.map((preset) => preset.id)).size, schema.PRESETS.length);
});

test("every built-in material is already valid, so validating it changes nothing", () => {
  for (const preset of schema.PRESETS) {
    assert.deepEqual(schema.validateMaterial(preset.material), preset.material, preset.id);
  }
});

test("the default state leaves every surface to the theme", () => {
  const state = schema.defaultState();
  for (const surface of schema.SURFACES) assert.equal(state.surfaces[surface].preset, schema.THEME_PRESET);
  assert.deepEqual(schema.validateState(state), { ok: true, state });
});

test("invisible really has no fill, border or shadow, and blur stays independent of opacity", () => {
  const invisible = schema.findPreset("invisible").material;
  assert.equal(invisible.opacity, 0);
  assert.equal(invisible.borderWidth, 0);
  assert.equal(invisible.shadow, 0);
  const clearButBlurred = schema.validateMaterial({ opacity: 0, blur: 40 });
  assert.equal(clearButBlurred.opacity, 0);
  assert.equal(clearButBlurred.blur, 40);
});

test("numbers are clamped and snapped; bad values fall back to defaults", () => {
  const material = schema.validateMaterial({
    opacity: 9999,
    blur: -5,
    borderWidth: 1.3,
    radius: "12px",
    saturation: Number.NaN,
    grain: Infinity,
  });
  assert.equal(material.opacity, 100);
  assert.equal(material.blur, 0);
  assert.equal(material.borderWidth, 1.5);
  assert.equal(material.radius, schema.NUMBER_FIELDS.radius[3]);
  assert.equal(material.saturation, schema.NUMBER_FIELDS.saturation[3]);
  assert.equal(material.grain, schema.NUMBER_FIELDS.grain[3]);
});

test("colours must be #rrggbb; anything that could carry CSS or a URL is replaced", () => {
  const hostile = [
    "red",
    "#fff",
    "url(https://evil.example/x.png)",
    "#12141b; background: url(//evil.example)",
    "expression(alert(1))",
    "var(--secret)",
    "javascript:alert(1)",
    123,
    null,
  ];
  for (const value of hostile) {
    const material = schema.validateMaterial({ tint: value, borderColor: value });
    assert.equal(material.tint, schema.COLOR_FIELDS.tint[0], String(value));
    assert.equal(material.borderColor, schema.COLOR_FIELDS.borderColor[0], String(value));
  }
  assert.equal(schema.validateMaterial({ tint: "#AABBCC" }).tint, "#aabbcc");
});

test("unknown fields never survive validation", () => {
  const material = schema.validateMaterial({ opacity: 10, onclick: "alert(1)", style: "x", __proto__: { polluted: true } });
  assert.deepEqual(Object.keys(material).sort(), Object.keys(schema.defaultMaterial()).sort());
  const result = schema.validateState({ version: 1, script: "<script>alert(1)</script>", surfaces: { conversation: { preset: "frosted", html: "<img onerror=x>" } } });
  assert.ok(result.ok);
  assert.equal(JSON.stringify(result.state).includes("script"), false);
  assert.equal(JSON.stringify(result.state).includes("onerror"), false);
  assert.equal({}.polluted, undefined);
});

test("an import with markup in a name is cleaned to plain text", () => {
  const result = schema.parseImport(
    JSON.stringify({
      version: 1,
      customPresets: [{ id: "mine", name: '<img src=x onerror="alert(1)">Glass', material: { opacity: 30 } }],
      surfaces: { conversation: { preset: "mine", material: { opacity: 30 } } },
    }),
  );
  assert.ok(result.ok);
  const [preset] = result.state.customPresets;
  assert.equal(/[<>"=]/.test(preset.name), false);
  assert.equal(result.state.surfaces.conversation.preset, "mine");
});

test("a surface that names an unknown preset falls back to the theme", () => {
  const result = schema.validateState({ surfaces: { conversation: { preset: "does-not-exist" } } });
  assert.equal(result.state.surfaces.conversation.preset, schema.THEME_PRESET);
});

test("custom presets are capped, need a plain id, and cannot shadow a built-in", () => {
  const many = Array.from({ length: 80 }, (_, index) => ({ id: `p${index}`, name: `P${index}`, material: {} }));
  assert.equal(schema.validateState({ customPresets: many }).state.customPresets.length, schema.MAX_CUSTOM_PRESETS);
  const odd = schema.validateState({
    customPresets: [
      { id: "frosted", name: "Fake frosted", material: {} },
      { id: "../etc", name: "Path", material: {} },
      { id: "ok-one", name: "Fine", material: {} },
      { id: "ok-one", name: "Duplicate", material: {} },
    ],
  }).state.customPresets;
  assert.deepEqual(
    odd.map((preset) => preset.id),
    ["ok-one"],
  );
});

test("a file from a newer version is refused, not half-read", () => {
  const result = schema.validateState({ version: schema.VERSION + 1, surfaces: {} });
  assert.equal(result.ok, false);
  assert.match(result.error, /newer version/);
});

test("imports that are not JSON, not objects, or too large are refused with a reason", () => {
  assert.equal(schema.parseImport("not json").ok, false);
  assert.equal(schema.parseImport("[1,2,3]").ok, false);
  assert.equal(schema.parseImport("null").ok, false);
  assert.equal(schema.parseImport(`{"pad":"${"x".repeat(300 * 1024)}"}`).ok, false);
});

test("a single shared material imports as a custom preset", () => {
  const result = schema.parseImport(JSON.stringify({ name: "Sea glass", material: { opacity: 20, blur: 12, tint: "#113355" } }));
  assert.ok(result.ok);
  assert.equal(result.preset.name, "Sea glass");
  assert.equal(result.preset.material.tint, "#113355");
});

test("layout and readability accept only their known values", () => {
  const state = schema.validateState({ readability: "shout", layout: { width: 99999, mode: "sideways", compact: "yes" } }).state;
  assert.equal(state.readability, "auto");
  assert.equal(state.layout.width, schema.LAYOUT_WIDTH[1]);
  assert.equal(state.layout.mode, "default");
  assert.equal(state.layout.compact, false);
});

test("the sidebar and top bar stay joined unless that is switched off", () => {
  assert.equal(schema.defaultState().layout.joined, true);
  // A state saved before the option existed, and a value that is not a boolean, stay joined.
  assert.equal(schema.validateState({ layout: {} }).state.layout.joined, true);
  assert.equal(schema.validateState({ layout: { joined: "no" } }).state.layout.joined, true);
  assert.equal(schema.validateState({ layout: { joined: false } }).state.layout.joined, false);
});

test("a workspace theme round-trips and carries no wallpaper", () => {
  const materials = schema.defaultState();
  materials.surfaces.conversation = { preset: "liquid", material: schema.findPreset("liquid").material };
  const theme = schema.buildWorkspaceTheme({
    name: "Night pond",
    theme: "tokyo-night",
    font: "mono",
    wallpaper: { source: "builtin:koi", dim: 20, blur: 4, reactive: false },
    materials,
  });
  const parsed = schema.parseWorkspaceTheme(JSON.stringify(theme));
  assert.ok(parsed.ok);
  assert.deepEqual(parsed.theme, theme);
  assert.deepEqual(theme.wallpaper, { source: "none", dim: 20, blur: 4, reactive: false });
  const local = schema.buildWorkspaceTheme({ wallpaper: { source: "file:/etc/passwd" }, materials });
  assert.equal(local.wallpaper.source, "none");
  assert.equal(schema.parseWorkspaceTheme(JSON.stringify({ format: "something-else" })).ok, false);
  // parseImport also accepts a workspace theme and takes its materials.
  assert.equal(schema.parseImport(JSON.stringify(theme)).state.surfaces.conversation.preset, "liquid");
});

test("a change to All areas reaches an area with its own look, without changing the state given", () => {
  // A look gives the conversation its own material; changing All areas must still reach it.
  const start = schema.defaultState();
  start.surfaces.conversation = { ...start.surfaces.conversation, override: true };
  const before = JSON.stringify(start);
  const next = schema.followAll(start);
  assert.deepEqual(schema.overriddenAreas(next), []);
  assert.equal(JSON.stringify(start), before);
  assert.ok(schema.validateState(next).ok);
});

test("a surface with an open menu comes to the front, so the next surface cannot cover the menu", () => {
  // Every material surface is its own layer (isolation: isolate), which traps the z-index of a
  // menu inside it: the Split menu in the top bar was drawn under the conversation below it.
  const ui = path.join(__dirname, "..", "ui");
  const css = fs.readFileSync(path.join(ui, "material.css"), "utf8");
  const rule = /\.mat-host:has\(([^{]*)\)\s*\{([^}]*)\}/.exec(css);
  assert.ok(rule, "material.css lifts a surface while one of its menus is open");
  assert.match(rule[1], /\[aria-haspopup\]\[aria-expanded="true"\]/);
  assert.match(rule[1], /\.slash-palette:not\(\[hidden\]\)/);
  // Level with the menus (Split is 42) and below every dialog and toast (theme popover 45 and up).
  assert.match(rule[2], /z-index:\s*42\s*;/);
  // The rule keys on the button, so each menu button inside a surface must say so.
  const html = fs.readFileSync(path.join(ui, "index.html"), "utf8");
  for (const id of ["split-trigger", "orchestrator-btn"]) {
    const button = new RegExp(`<button\\b[^>]*\\bid="${id}"[^>]*>`).exec(html);
    assert.ok(button, `#${id} is in index.html`);
    assert.match(button[0], /aria-haspopup="menu"/, `#${id} says it opens a menu`);
    assert.match(button[0], /aria-expanded="false"/, `#${id} says whether it is open`);
  }
});

// ---- a surface where blur is unavailable --------------------------------------------------------

/** The renderer in a page with nothing to paint, in a browser that can or cannot blur. */
function renderer(canBlur) {
  const source = fs.readFileSync(path.join(__dirname, "../ui/material-render.js"), "utf8");
  const noop = () => {};
  const context = {
    RecodeMaterialSchema: schema,
    CSS: { supports: (property, value) => canBlur && /backdrop-filter$/.test(property) && /^blur/.test(value) },
    window: { matchMedia: () => ({ matches: false, addEventListener: noop }), addEventListener: noop },
    document: { addEventListener: noop, querySelector: () => null, querySelectorAll: () => [] },
  };
  context.globalThis = context;
  vm.runInNewContext(source, context);
  return context.RecodeMaterial;
}

function withAllAreas(presetId) {
  const preset = schema.PRESETS.find((entry) => entry.id === presetId);
  return { state: { ...schema.defaultState(), global: { preset: presetId, material: preset.material } }, material: preset.material };
}

test("a surface drawn where blur is unavailable, such as the Pressings frame, keeps enough fill to read", () => {
  const { state, material } = withAllAreas("smoked");
  assert.ok(material.blur >= 10 && material.opacity < 72, "smoked leans on blur");
  for (const canBlur of [true, false]) {
    // Spread: the renderer runs in its own realm, so its objects have another prototype.
    assert.deepEqual({ ...renderer(canBlur).flat("inspector", state) }, {
      tint: material.tint,
      tintPct: material.tintStrength,
      opacityPct: 72,
      borderColor: material.borderColor,
      borderPct: material.borderOpacity,
      radius: material.radius,
    });
  }
  // A material that does not lean on blur keeps its own fill.
  assert.equal(renderer(true).flat("inspector", withAllAreas("ghost").state).opacityPct, 6);
  assert.equal(renderer(true).flat("inspector", withAllAreas("solid").state).opacityPct, 100);
  // No material on that area: the theme draws it, and there is nothing to copy.
  assert.equal(renderer(true).flat("inspector", schema.defaultState()), null);
});
