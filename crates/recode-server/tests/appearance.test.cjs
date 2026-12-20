"use strict";

// Appearance: areas that follow "All areas" or override it, hover styles, button styles,
// complete looks (presets), mixing, custom looks, and import safety.

const test = require("node:test");
const assert = require("node:assert/strict");
const schema = require("../ui/material-schema.js");
const appearance = require("../ui/appearance-schema.js");

const frosted = () => schema.findPreset("frosted").material;
const smoked = () => schema.findPreset("smoked").material;

// ---- areas -----------------------------------------------------------------------------------

test("a new state leaves everything to the theme: no material, no hover, no button style", () => {
  const state = schema.defaultState();
  assert.equal(state.version, 2);
  assert.equal(state.global.preset, schema.THEME_PRESET);
  for (const surface of schema.SURFACES) assert.equal(schema.resolveSurface(state, surface), null, surface);
  assert.equal(state.hover.enabled, false);
  assert.equal(state.chrome.nav, "theme");
  assert.equal(state.chrome.toolbar, "theme");
  assert.equal(state.chrome.accent, null);
  assert.equal(state.look.id, null);
  assert.deepEqual(schema.validateState(state), { ok: true, state });
});

test("the bot list and the inspector are areas that can carry a material", () => {
  for (const area of ["sidebar", "topbar", "botList", "conversation", "inspector"]) {
    assert.ok(schema.AREAS.includes(area), area);
    assert.ok(schema.SURFACES.includes(area), area);
    assert.equal(typeof schema.SURFACE_LABELS[area], "string");
  }
});

test("areas follow All areas until one is overridden; content surfaces never follow", () => {
  const state = schema.defaultState();
  state.global = { preset: "smoked", material: smoked() };
  for (const area of schema.AREAS) assert.equal(schema.resolveSurface(state, area).preset, "smoked", area);
  for (const content of ["userMessage", "code", "popover"]) assert.equal(schema.resolveSurface(state, content), null, content);

  state.surfaces.inspector = { preset: "frosted", material: frosted(), override: true };
  assert.equal(schema.resolveSurface(state, "inspector").preset, "frosted");
  assert.deepEqual(schema.overriddenAreas(state), ["inspector"]);

  // An override can also put one area back on the theme while the rest keep the material.
  state.surfaces.sidebar = { preset: schema.THEME_PRESET, material: schema.defaultMaterial(), override: true };
  assert.equal(schema.resolveSurface(state, "sidebar"), null);
  assert.equal(schema.resolveSurface(state, "topbar").preset, "smoked");
});

test("override is only ever a real boolean, and only on areas", () => {
  const result = schema.validateState({
    version: 2,
    global: { preset: "smoked", material: smoked() },
    surfaces: { sidebar: { preset: "frosted", override: "yes" }, code: { preset: "frosted", override: true } },
  });
  assert.ok(result.ok);
  assert.equal(result.state.surfaces.sidebar.override, false);
  assert.equal("override" in result.state.surfaces.code, false);
});

// ---- migration from version 1 ----------------------------------------------------------------

test("a linked version 1 state looks the same after migration", () => {
  const v1 = {
    version: 1,
    linked: true,
    surfaces: { conversation: { preset: "smoked", material: smoked() }, sidebar: { preset: "frosted", material: frosted() } },
  };
  const { state } = schema.validateState(v1);
  assert.equal(state.version, 2);
  assert.equal("linked" in state, false);
  // Linked meant the composer, sidebar and top bar showed the conversation's material.
  for (const area of ["conversation", "composer", "sidebar", "topbar"]) {
    assert.equal(schema.resolveSurface(state, area).preset, "smoked", area);
  }
});

test("an unlinked version 1 state keeps each surface's own material, theme included", () => {
  const v1 = {
    version: 1,
    linked: false,
    surfaces: { conversation: { preset: "smoked", material: smoked() }, sidebar: { preset: "frosted", material: frosted() } },
  };
  const { state } = schema.validateState(v1);
  assert.equal(schema.resolveSurface(state, "conversation").preset, "smoked");
  assert.equal(schema.resolveSurface(state, "sidebar").preset, "frosted");
  // The top bar had no material of its own, so it stays on the theme rather than taking smoked.
  assert.equal(schema.resolveSurface(state, "topbar"), null);
  assert.equal(schema.resolveSurface(state, "composer"), null);
});

test("a state without a version is read as version 1", () => {
  const { state } = schema.validateState({ surfaces: { conversation: { preset: "frosted", material: frosted() } } });
  assert.equal(state.global.preset, "frosted");
});

// ---- window materials --------------------------------------------------------------------------

test("the six window materials exist, in order, and are all built-in materials", () => {
  assert.deepEqual(schema.WINDOW_MATERIALS, ["smoked", "frosted", "obsidian", "chrome", "pearl", "solid"]);
  for (const id of schema.WINDOW_MATERIALS) assert.ok(schema.findPreset(id), id);
  assert.equal(schema.findPreset("solid").material.opacity, 100);
  assert.equal(schema.findPreset("solid").material.blur, 0);
});

test("the inner edge highlight is a clamped number like every other control", () => {
  assert.equal(schema.validateMaterial({ rim: 250 }).rim, 100);
  assert.equal(schema.validateMaterial({ rim: "bright" }).rim, schema.NUMBER_FIELDS.rim[3]);
  for (const [key, spec] of Object.entries(schema.NUMBER_FIELDS)) {
    assert.ok(["material", "shape", "color", "depth", "light"].includes(spec[6]), key);
  }
});

// ---- hover and buttons -------------------------------------------------------------------------

test("hover offers the seven effects for each of the five kinds of element", () => {
  assert.deepEqual(
    appearance.HOVER_EFFECTS.map((effect) => effect.id),
    ["quiet", "edge", "spotlight", "lift", "inset", "sheen", "off"],
  );
  assert.deepEqual(
    appearance.HOVER_TARGETS.map((target) => target.id),
    ["nav", "toolbar", "tabs", "rows", "frames"],
  );
});

test("hover settings accept only known effects and clamp intensity and speed", () => {
  const hover = appearance.validateHover({
    enabled: "true",
    nav: "explode",
    toolbar: "sheen",
    tabs: "<b>",
    intensity: 900,
    speed: -4,
    low: 1,
  });
  assert.equal(hover.enabled, false);
  assert.equal(hover.nav, appearance.defaultHover().nav);
  assert.equal(hover.toolbar, "sheen");
  assert.equal(hover.tabs, appearance.defaultHover().tabs);
  assert.equal(hover.intensity, 100);
  assert.equal(hover.speed, 0);
  assert.equal(hover.low, false);
});

test("reduced motion and low effects drop every moving hover effect", () => {
  const hover = { ...appearance.defaultHover(), nav: "spotlight", toolbar: "sheen", tabs: "lift", rows: "edge", frames: "edge" };
  const calm = appearance.effectiveHover(hover, { reducedMotion: true });
  assert.deepEqual(calm, { nav: "quiet", toolbar: "quiet", tabs: "quiet", rows: "edge", frames: "edge" });
  const low = appearance.effectiveHover({ ...hover, low: true }, { reducedMotion: false });
  assert.equal(low.nav, "quiet");
  assert.equal(low.frames, "off");
  assert.deepEqual(appearance.effectiveHover(hover, { reducedMotion: false }), {
    nav: "spotlight",
    toolbar: "sheen",
    tabs: "lift",
    rows: "edge",
    frames: "edge",
  });
});

test("button styles and colours accept only known words and #rrggbb", () => {
  const chrome = appearance.validateChrome({
    nav: "key",
    toolbar: "url(javascript:alert(1))",
    accent: "#ABCDEF",
    ink: "red",
    glow: "var(--x)",
    input: "deep",
  });
  assert.equal(chrome.nav, "key");
  assert.equal(chrome.toolbar, "theme");
  assert.equal(chrome.accent, "#abcdef");
  assert.equal(chrome.ink, null);
  assert.equal(chrome.glow, null);
  assert.equal(chrome.input, "deep");
});

// ---- looks ------------------------------------------------------------------------------------

test("there are six complete looks and each is already valid", () => {
  assert.deepEqual(
    schema.LOOKS.map((look) => look.id),
    ["smoked-chrome", "frosted-aquarium", "soft-obsidian", "opal-os", "memory-card", "phosphor"],
  );
  for (const look of schema.LOOKS) {
    // A look's optional extra is kept only on built-in looks, never on one read from a file.
    const { option, ...shared } = look;
    assert.deepEqual(schema.validateLook(look), shared, look.id);
    assert.ok(look.materials.all, look.id);
  }
});

test("the looks differ in material, shape and interaction, not only in accent", () => {
  const looks = schema.LOOKS;
  const distinct = (pick) => new Set(looks.map((look) => JSON.stringify(pick(look)))).size;
  assert.equal(distinct((look) => look.chrome.nav), looks.length, "sidebar style");
  assert.equal(distinct((look) => look.chrome.toolbar), looks.length, "toolbar style");
  assert.equal(distinct((look) => look.materials.all.radius), looks.length, "corner radius");
  const hoverOf = ({ hover }) => [hover.nav, hover.toolbar, hover.tabs, hover.rows, hover.frames];
  assert.equal(distinct(hoverOf), looks.length, "hover");
  const materialOf = ({ materials }) => [materials.all.opacity, materials.all.blur, materials.all.tint];
  assert.equal(distinct(materialOf), looks.length, "material");
});

test("applying a whole look sets material, buttons, colours, hover and spacing", () => {
  const look = schema.findLook("soft-obsidian");
  const next = appearance.applyLook(schema.defaultState(), look, appearance.ALL_PARTS);
  const { state } = schema.validateState(next);
  assert.equal(state.global.material.tint, look.materials.all.tint);
  assert.equal(state.chrome.nav, "key");
  assert.equal(state.chrome.accent, look.chrome.accent);
  assert.equal(state.hover.enabled, true);
  assert.equal(state.hover.nav, "lift");
  assert.equal(state.layout.compact, look.compact);
  assert.deepEqual(state.look, { id: "soft-obsidian", material: "soft-obsidian", buttons: "soft-obsidian" });
  // Applying never changes the state it was given.
  assert.equal(schema.defaultState().chrome.nav, "theme");
});

test("a look clears earlier overrides, then sets its own content area", () => {
  const start = schema.defaultState();
  start.surfaces.inspector = { preset: "frosted", material: frosted(), override: true };
  const { state } = schema.validateState(appearance.applyLook(start, schema.findLook("opal-os"), appearance.ALL_PARTS));
  assert.equal(state.surfaces.inspector.override, false);
  // Opal keeps the conversation neutral and puts the optics on the frame.
  assert.equal(state.surfaces.conversation.override, true);
  assert.equal(state.surfaces.conversation.material.iridescence, 0);
  assert.ok(state.global.material.iridescence > 0);
});

test("one look's window material mixes with another look's buttons", () => {
  const smokedChrome = schema.findLook("smoked-chrome");
  const memory = schema.findLook("memory-card");
  const withMaterial = schema.validateState(appearance.applyLook(schema.defaultState(), smokedChrome, ["material"])).state;
  const mixed = schema.validateState(appearance.applyLook(withMaterial, memory, ["buttons"])).state;
  assert.equal(mixed.global.material.tint, smokedChrome.materials.all.tint);
  assert.equal(mixed.chrome.nav, "tile");
  assert.equal(mixed.chrome.toolbar, "tile");
  // Neither part touches hover or the accent.
  assert.equal(mixed.hover.enabled, false);
  assert.equal(mixed.chrome.accent, null);
  assert.deepEqual(mixed.look, { id: null, material: "smoked-chrome", buttons: "memory-card" });
});

test("a look's optional texture lands on the frame, never on the content area", () => {
  const memory = schema.findLook("memory-card");
  assert.ok(memory.option);
  const plain = schema.validateState(appearance.applyLook(schema.defaultState(), memory, appearance.ALL_PARTS)).state;
  const dithered = schema.validateState(
    appearance.applyLook(schema.defaultState(), memory, appearance.ALL_PARTS, { option: true }),
  ).state;
  assert.equal(plain.global.material.dither, 0);
  assert.ok(dithered.global.material.dither > 0);
  assert.equal(dithered.surfaces.conversation.material.dither, 0);
});

test("the current appearance can be saved as a look and applied back unchanged", () => {
  const applied = schema.validateState(
    appearance.applyLook(schema.defaultState(), schema.findLook("phosphor"), appearance.ALL_PARTS),
  ).state;
  const saved = schema.validateLook(appearance.captureLook(applied, "Night <b>shift</b>", "night-shift"));
  assert.equal(saved.name, "Night bshiftb");
  assert.equal(saved.id, "night-shift");
  const again = schema.validateState(appearance.applyLook(schema.defaultState(), saved, appearance.ALL_PARTS)).state;
  for (const area of schema.AREAS) {
    assert.deepEqual(schema.resolveSurface(again, area), schema.resolveSurface(applied, area), area);
  }
  assert.deepEqual(again.chrome, applied.chrome);
  assert.deepEqual({ ...again.hover }, { ...applied.hover });
});

test("custom looks are capped, need a plain id and cannot shadow a built-in look", () => {
  const capture = (id) => appearance.captureLook(schema.defaultState(), id, id);
  const many = Array.from({ length: 40 }, (_, index) => capture(`look-${index}`));
  assert.equal(schema.validateState({ version: 2, customLooks: many }).state.customLooks.length, appearance.MAX_CUSTOM_LOOKS);
  const odd = schema.validateState({
    version: 2,
    customLooks: [capture("phosphor"), { ...capture("x"), id: "../x" }, capture("mine"), capture("mine")],
  }).state.customLooks;
  assert.deepEqual(
    odd.map((look) => look.id),
    ["mine"],
  );
});

test("a shared look file imports as a custom look, and hostile fields are dropped", () => {
  const look = appearance.captureLook(schema.defaultState(), "Shared", "shared");
  const file = appearance.lookFile({ ...look, chrome: { ...look.chrome, accent: "#123456" } });
  const text = JSON.stringify({ ...file, look: { ...file.look, onload: "alert(1)", chrome: { ...file.look.chrome, nav: "<svg>" } } });
  const result = schema.parseImport(text);
  assert.ok(result.ok);
  assert.equal(result.look.name, "Shared");
  assert.equal(result.look.chrome.accent, "#123456");
  assert.equal(result.look.chrome.nav, "theme");
  assert.equal(JSON.stringify(result.look).includes("alert"), false);
  const newer = JSON.stringify({ ...file, version: appearance.LOOK_VERSION + 1 });
  assert.equal(schema.parseImport(newer).ok, false);
});

test("a whole exported appearance imports back exactly", () => {
  const applied = schema.validateState(
    appearance.applyLook(schema.defaultState(), schema.findLook("frosted-aquarium"), appearance.ALL_PARTS),
  ).state;
  applied.customLooks = [schema.validateLook(appearance.captureLook(applied, "Mine", "mine"))];
  const result = schema.parseImport(JSON.stringify(applied));
  assert.ok(result.ok);
  assert.deepEqual(result.state, applied);
});

// ---- the stylesheets match the schema ------------------------------------------------------------

const fs = require("node:fs");
const path = require("node:path");
const hoverCss = fs.readFileSync(path.join(__dirname, "../ui/hover.css"), "utf8");

/** The comma list inside the first `:is(` or `:where(` after `from`, up to its closing `)`. */
function listAfter(css, from, opener) {
  const start = css.indexOf(opener, from) + opener.length;
  let depth = 1;
  let end = start;
  while (depth > 0 && end < css.length) {
    if (css[end] === "(") depth += 1;
    if (css[end] === ")") depth -= 1;
    end += 1;
  }
  return css
    .slice(start, end - 1)
    .split(",")
    .map((part) => part.replace(/\s+/g, " ").trim())
    .filter(Boolean)
    .sort();
}

test("a joined sidebar and toolbar draw no hover ring or glow of their own", () => {
  const render = fs.readFileSync(path.join(__dirname, "../ui/material-render.js"), "utf8");
  assert.match(render, /rail\.classList\.toggle\("shell-merged"/);
  assert.match(render, /bar\.classList\.toggle\("shell-merged"/);
  const rule = hoverCss.indexOf(".shell-merged > :is(");
  assert.ok(rule >= 0, "hover.css has no rule for joined hosts");
  assert.deepEqual(listAfter(hoverCss, rule, ":is("), [".hv-frame-glow", ".hv-frame-rim"]);
  assert.match(hoverCss.slice(rule, hoverCss.indexOf("}", rule)), /display:\s*none/);
});

test("hover.css gives each kind of element exactly the elements the schema lists", () => {
  for (const [target, selectors] of Object.entries(appearance.HOVER_SELECTORS)) {
    const marker = hoverCss.indexOf(`/* hover-target: ${target} */`);
    assert.ok(marker >= 0, `no rule for ${target}`);
    assert.deepEqual(listAfter(hoverCss, marker, ":is("), [...selectors].sort(), target);
  }
});

test("every listed element gets the shared hover layer and a positioning context", () => {
  const all = Object.values(appearance.HOVER_SELECTORS).flat().sort();
  const position = hoverCss.indexOf(':where(:root[data-hv="on"])');
  assert.deepEqual(listAfter(hoverCss, position + 30, ":where("), all, "positioning");
  const layer = hoverCss.indexOf(")::after,\n.hv-demo::after {");
  const layerStart = hoverCss.lastIndexOf(":is(", layer);
  assert.deepEqual(listAfter(hoverCss, layerStart, ":is("), all, "layer");
  const hovered = hoverCss.indexOf("):hover::after,\n.hv-demo:hover::after {");
  assert.deepEqual(listAfter(hoverCss, hoverCss.lastIndexOf(":is(", hovered), ":is("), all, "hover state");
});

// ---- panel sections ----------------------------------------------------------------------------

test("each panel section script loads on its own and registers with the panel core", () => {
  const fs = require("node:fs");
  const path = require("node:path");
  const vm = require("node:vm");
  const sections = { gallery: "appearance-gallery.js", sections: "appearance-sections.js", hover: "appearance-hover-panel.js" };
  for (const [name, file] of Object.entries(sections)) {
    const source = fs.readFileSync(path.join(__dirname, "../ui", file), "utf8");
    const context = vm.createContext({ RecodeMaterialStudio: { panels: {} } });
    context.globalThis = context;
    vm.runInContext(source, context, { filename: file });
    assert.equal(typeof context.RecodeMaterialStudio.panels[name], "function", file);
  }
});

// ---- moving between whole states ---------------------------------------------------------------

function withOwnLook(state, id) {
  const look = appearance.captureLook(state, id, id);
  return { ...state, customLooks: [...state.customLooks, look] };
}

test("cancel and restore go back in appearance but keep looks and materials saved since", () => {
  const earlier = schema.defaultState();
  const tried = appearance.applyLook(earlier, schema.findLook("opal-os"), appearance.ALL_PARTS);
  const saved = withOwnLook(tried, "night");
  saved.customPresets = [{ id: "mine", name: "Mine", material: frosted() }];

  const back = schema.validateState(schema.withSavedFrom(earlier, saved));

  assert.ok(back.ok);
  assert.deepEqual(back.state.customLooks.map((look) => look.id), ["night"]);
  assert.deepEqual(back.state.customPresets.map((preset) => preset.id), ["mine"]);
  assert.equal(back.state.chrome.nav, "theme");
  assert.equal(back.state.look.id, null);
});

test("a hand edit stops a look from counting as in use, without touching the original", () => {
  const applied = appearance.applyLook(schema.defaultState(), schema.findLook("soft-obsidian"), appearance.ALL_PARTS);
  assert.equal(applied.look.id, "soft-obsidian");

  const edited = schema.asEdited(applied);
  const material = schema.asEdited(applied, "material");
  const buttons = schema.asEdited(applied, "buttons");

  assert.deepEqual(edited.look, { id: null, material: "soft-obsidian", buttons: "soft-obsidian" });
  assert.deepEqual(material.look, { id: null, material: null, buttons: "soft-obsidian" });
  assert.deepEqual(buttons.look, { id: null, material: "soft-obsidian", buttons: null });
  assert.equal(applied.look.id, "soft-obsidian");
});

test("leaving a project shows the global appearance, not the project's, and keeps its saved looks", () => {
  const global = { ...schema.defaultState(), global: { preset: "smoked", material: smoked() } };
  const project = withOwnLook(appearance.applyLook(schema.defaultState(), schema.findLook("phosphor"), appearance.ALL_PARTS), "late");

  const left = schema.leaveProject(global, project);

  assert.equal(left.state.global.preset, "smoked");
  assert.equal(left.state.chrome.nav, "theme");
  assert.deepEqual(left.state.customLooks.map((look) => look.id), ["late"]);
  assert.equal(left.send, true);
  assert.ok(schema.validateState(left.state).ok);
});

test("leaving a project with nothing stored globally falls back to the defaults", () => {
  const project = appearance.applyLook(schema.defaultState(), schema.findLook("phosphor"), appearance.ALL_PARTS);

  const left = schema.leaveProject(null, project);

  assert.deepEqual(left.state, schema.defaultState());
  assert.equal(left.send, false);
});

test("the browser's copy wins on load only when it holds a change the app has not stored", () => {
  const current = appearance.applyLook(schema.defaultState(), schema.findLook("memory-card"), appearance.ALL_PARTS);
  const stored = schema.defaultState();

  assert.deepEqual(schema.chooseLoaded({ current, keepCurrent: true, stored }), { state: current, send: true });
  assert.deepEqual(schema.chooseLoaded({ current, keepCurrent: false, stored }).state, stored);
  assert.equal(schema.chooseLoaded({ current, keepCurrent: false, stored: { version: 99 } }).state, current);
  assert.equal(schema.chooseLoaded({ current, keepCurrent: false, stored: null }).send, false);
});

test("the appearance menu's outside-click check uses the click's path, not where the target is now", () => {
  // Controls in the panel rebuild themselves when clicked. By the time the click reaches the
  // document, such a target has left the menu, so `contains(event.target)` closed the menu.
  const fs = require("node:fs");
  const path = require("node:path");
  const dashboard = fs.readFileSync(path.join(__dirname, "../ui/dashboard.js"), "utf8");
  const check = dashboard.slice(dashboard.indexOf('const tPop = ui["theme-popover"]'), dashboard.indexOf("closeThemePopover();", dashboard.indexOf('const tPop = ui["theme-popover"]')));
  assert.match(check, /composedPath\(\)/);
  assert.doesNotMatch(check, /tPop\.contains\(event\.target\)/);
});

test("opening Models, Themes, or Studio mutually closes every other transient popover", () => {
  const fs = require("node:fs");
  const path = require("node:path");
  const vm = require("node:vm");
  const dashboard = fs.readFileSync(path.join(__dirname, "../ui/dashboard.js"), "utf8");
  const studioSrc = fs.readFileSync(path.join(__dirname, "../ui/studio-hub.js"), "utf8");

  // Extract closeTransientPopovers and ensure every popover opener calls it.
  const fnStart = dashboard.indexOf("function closeTransientPopovers(");
  const fnEnd = dashboard.indexOf("globalThis.RecodeClosePopovers = closeTransientPopovers;") +
    "globalThis.RecodeClosePopovers = closeTransientPopovers;".length;
  assert.ok(fnStart > 0 && fnEnd > fnStart, "closeTransientPopovers defined in dashboard.js");
  const fnCode = dashboard.slice(fnStart, fnEnd);

  for (const opener of [
    "function openModelsModal()",
    "function openThemePopover()",
    "function openWorkspacePopover()",
    "function openChangesModal()",
    "function openPermPopover()",
    "function openMemoryPopover(",
    "function openVaultPopover()",
    "function openShortcutsModal()",
    "function openCmdk()",
  ]) {
    const idx = dashboard.indexOf(opener);
    assert.ok(idx > 0, opener);
    assert.match(dashboard.slice(idx, idx + 220), /closeTransientPopovers\("/, `${opener} closes sibling popovers`);
  }

  // Simulate Models <-> Themes <-> Studio mutual exclusion in a VM harness.
  const state = {
    modelsHidden: true,
    modelsExpanded: "false",
    themeHidden: true,
    themeExpanded: "false",
    dropdownClosed: 0,
    runChoicesClosed: 0,
  };

  const mkEl = (tag) => {
    const attrs = {};
    const handlers = {};
    const children = [];
    return {
      tagName: tag.toUpperCase(),
      id: "",
      className: "",
      hidden: false,
      dataset: {},
      style: {},
      children,
      get firstChild() { return children[0] || null; },
      get lastChild() { return children[children.length - 1] || null; },
      classList: { add() {}, remove() {}, toggle() {}, contains: () => false },
      setAttribute: (k, v) => { attrs[k] = String(v); },
      getAttribute: (k) => attrs[k] ?? null,
      addEventListener: (t, fn) => { handlers[t] = fn; },
      append: (...ns) => { children.push(...ns); },
      replaceChildren: (...ns) => { children.length = 0; children.push(...ns); },
      insertBefore: (n) => { children.push(n); },
      setAttributeNS() {},
      click() {
        handlers.click?.({ stopPropagation() {}, composedPath: () => [this] });
      },
    };
  };

  const byId = new Map();
  const topActions = mkEl("div");
  const ctx = {
    sessionStorage: { getItem: () => "" },
    localStorage: { getItem: () => "", setItem() {} },
    location: { search: "", href: "http://127.0.0.1:4190/" },
    setTimeout: () => 0,
    clearTimeout() {},
    setInterval: () => 0,
    clearInterval() {},
    fetch: async () => ({ ok: true, json: async () => ({}) }),
    document: {
      readyState: "complete",
      createElement: mkEl,
      createElementNS: (_ns, tag) => mkEl(tag),
      getElementById: (id) => byId.get(id) || null,
      querySelector: (sel) => (sel === ".topbar .top-actions" ? topActions : null),
      addEventListener() {},
    },
    RecodeDropdown: { closeAll: () => { state.dropdownClosed += 1; } },
    closeRunChoiceMenus: () => { state.runChoicesClosed += 1; },
    closeOrchestratorMenu() {},
    closeSplitMenu() {},
    closeEditorMoreMenu() {},
    closeThemePopover: () => { state.themeHidden = true; state.themeExpanded = "false"; },
    closeModelsModal: () => { state.modelsHidden = true; state.modelsExpanded = "false"; },
    closeWorkspacePopover() {},
    closeChangesModal() {},
    closePermPopover() {},
    closeVaultPopover() {},
    closeMemoryPopover() {},
    closeHandoffModal() {},
    closeShortcutsModal() {},
    closeCmdk() {},
  };
  ctx.window = ctx;
  ctx.globalThis = ctx;
  vm.createContext(ctx);
  vm.runInContext(fnCode, ctx);
  vm.runInContext(studioSrc, ctx);

  const openModels = () => {
    ctx.RecodeClosePopovers("models-modal");
    state.modelsHidden = false;
    state.modelsExpanded = "true";
  };
  const openThemes = () => {
    ctx.RecodeClosePopovers("theme-popover");
    state.themeHidden = false;
    state.themeExpanded = "true";
  };

  // Mount Studio Hub and track #rc-studio-trigger + .rc-studio-popover.
  ctx.RecodeStudioHub.openPopover();
  const studioWrap = topActions.children.find((n) => n.id === "rc-studio-hub-wrap");
  assert.ok(studioWrap, "Studio Hub mounted");
  const [studioTrigger, studioPopover] = studioWrap.children;
  byId.set("rc-studio-trigger", studioTrigger);
  byId.set("rc-studio-hub-wrap", studioWrap);
  assert.equal(studioPopover.hidden, false);

  // Studio -> Models closes Studio and opens Models.
  openModels();
  assert.equal(studioPopover.hidden, true);
  assert.equal(studioTrigger.getAttribute("aria-expanded"), "false");
  assert.equal(state.modelsHidden, false);

  // Models -> Themes closes Models (and any open custom dropdown) and opens Themes.
  const prevDropdownCloses = state.dropdownClosed;
  openThemes();
  assert.equal(state.modelsHidden, true);
  assert.equal(state.modelsExpanded, "false");
  assert.equal(state.themeHidden, false);
  assert.equal(state.themeExpanded, "true");
  assert.ok(state.dropdownClosed > prevDropdownCloses, "floating RecodeDropdown list closed");

  // Themes -> Models closes Themes and opens Models.
  openModels();
  assert.equal(state.themeHidden, true);
  assert.equal(state.themeExpanded, "false");
  assert.equal(state.modelsHidden, false);

  // Models -> Studio click closes Models and opens Studio.
  studioTrigger.click();
  assert.equal(state.modelsHidden, true);
  assert.equal(studioPopover.hidden, false);
  assert.equal(studioTrigger.getAttribute("aria-expanded"), "true");
});

test("Files & Editor view uses a flush single-surface IDE layout with contextual dirty-only Save and a consolidated file menu", () => {
  const fs = require("node:fs");
  const path = require("node:path");
  const html = fs.readFileSync(path.join(__dirname, "../ui/index.html"), "utf8");
  const dashboard = fs.readFileSync(path.join(__dirname, "../ui/dashboard.js"), "utf8");
  const filesSection = html.slice(html.indexOf('id="files-view"'), html.indexOf('id="splitter-pane"'));

  // Redundant outer title banner is gone; unified tab strip + overflow menu are present.
  assert.doesNotMatch(filesSection, /class="panel-header files-header"/);
  assert.match(filesSection, /class="editor-topstrip"/);
  assert.match(filesSection, /id="editor-more-btn"/);
  assert.match(filesSection, /id="editor-more-menu"/);

  // Secondary file operations live inside #editor-more-menu rather than crowding the primary toolbar.
  const menuSlice = filesSection.slice(filesSection.indexOf('id="editor-more-menu"'), filesSection.indexOf('class="files-editor-head"'));
  for (const id of [
    "editor-find-btn",
    "editor-run-btn",
    "editor-rename-btn",
    "editor-duplicate-btn",
    "editor-copy-path-btn",
    "editor-delete-btn",
  ]) {
    assert.ok(menuSlice.includes(`id="${id}"`), `${id} consolidated into #editor-more-menu`);
  }

  // Explorer mode tabs lay out all 3 tabs (Files, Search, Graph) in a single 3-column row.
  const [modeRule] = rulesWith("dashboard.css", ".files-mode-tabs");
  assert.ok(modeRule, ".files-mode-tabs rule exists");
  assert.match(modeRule.body, /repeat\(3,\s*minmax\(0,\s*1fr\)\)/);

  // Save button hides when clean (editorDirty is false) and editor-more-menu participates in closeTransientPopovers.
  const dirtyFn = dashboard.slice(dashboard.indexOf("function updateEditorDirtyState("), dashboard.indexOf("function updateEditorGutter("));
  assert.match(dirtyFn, /ui\["editor-save-btn"\]\.hidden\s*=\s*!editorDirty/);
  assert.match(dashboard, /if \(except !== "editor-more-menu"\) closeEditorMoreMenu\(\);/);
});

// ---- controls on glass -----------------------------------------------------------------------

/** The declarations of every rule in a stylesheet whose selector contains all of `parts`. */
function rulesWith(file, ...parts) {
  const css = require("node:fs").readFileSync(require("node:path").join(__dirname, "..", "ui", file), "utf8");
  const found = [];
  for (const match of css.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const selector = match[1].replace(/\s+/g, " ").trim();
    if (parts.every((part) => selector.includes(part))) found.push({ selector, body: match[2] });
  }
  return found;
}

const alphaOf = (body, property) => {
  const value = body.match(new RegExp(`${property}:\\s*rgb\\([^/]+/\\s*([0-9.]+)\\)`));
  return value ? Number(value[1]) : null;
};

test("controls on a material get a see-through veil instead of the theme's solid fills", () => {
  // The Bots view showed the Trace Vault and permission pills, the search box, the status pill,
  // the active tab and inspector cards as dark solid blocks on clear glass.
  const [dark] = rulesWith("material.css", '.mat-host:not([data-mat-tone="light"])', ":is(");
  assert.ok(dark, "rule for controls on a material");
  for (const control of ["button", '[role="tab"]', "input", "textarea", "kbd", ".session-state", ".pipeline-models", ".pipeline-role-item", ".bots-item"]) {
    assert.ok(dark.selector.includes(control), control);
  }
  for (const property of ["--panel", "--card", "--bg"]) {
    const alpha = alphaOf(dark.body, property);
    assert.ok(alpha !== null && alpha <= 0.3, `${property} is see-through (${alpha})`);
  }
  const [light] = rulesWith("material.css", ':root[data-theme-mode="light"]', '[data-mat-tone="dark"]', ":is(");
  assert.ok(light, "a lighter veil for pale surfaces on light themes");
  for (const property of ["--panel", "--card", "--bg"]) assert.ok(alphaOf(light.body, property) < 0.7, property);
  // The material's own layers are not matched, so they still mix from the theme's panel colour.
  assert.ok(!dark.selector.includes("mat-layer") && !dark.selector.includes("mat-back"));
});

test("deep inputs in the side panes are a dark well the glass shows through", () => {
  const [side] = rulesWith("appearance.css", ':root[data-ap-input="deep"]', ".bots-col", "textarea");
  assert.ok(side, "deep side-input rule");
  const alpha = Number(side.body.match(/background-color:\s*rgb\([^/]+\/\s*([0-9.]+)\)/)[1]);
  assert.ok(alpha <= 0.5, `side input well is see-through (${alpha})`);
  // The focus ring comes from each input's own :focus rule; this rule must not replace it.
  assert.ok(!/box-shadow/.test(side.body));
});
