"use strict";

// Material schema: what a surface material is, the built-in presets, and the only code that is
// allowed to turn outside data (a saved file, an import, a server reply) into a material.
//
// A material is plain data: numbers inside fixed ranges, colours as #rrggbb, and a few fixed
// words. Nothing here ever becomes CSS text, a URL or code, so an imported preset can change how
// a surface looks and nothing else. Unknown fields are dropped; out-of-range numbers are clamped;
// a file from a newer version is refused rather than half-understood.
//
// The one exception is your saved styles from Pick and Set (`styleOverrides`): each is one CSS
// value for one known property on one rule of the page's own stylesheets. pick-css.js checks
// them: only listed files and properties, short values, and nothing that loads a URL. They are
// set through the CSS object model, never written into a stylesheet as text.
//
// Runs in the page (as `RecodeMaterialSchema`) and under Node for the tests. Hover, button
// styles and looks are defined in appearance-schema.js, which this file uses to check them.
//
// Limits: validation checks shape and ranges, not taste. A valid material can still be
// unreadable; readability protection lives in the renderer.

(function (root, factory) {
  if (typeof module === "object" && module.exports) module.exports = factory(require("./appearance-schema.js"), require("./pick-css.js"));
  else root.RecodeMaterialSchema = factory(root.RecodeAppearanceSchema, root.RecodePickCss);
})(typeof globalThis !== "undefined" ? globalThis : this, (appearance, pickCss) => {
  // Version 2: areas follow "All areas" unless overridden; hover, buttons and looks were added.
  const VERSION = 2;
  const MAX_CUSTOM_PRESETS = 32;
  const MAX_IMPORT_BYTES = 256 * 1024;
  const HEX_COLOR = /^#[0-9a-f]{6}$/i;

  // Every numeric property: [min, max, step, default, label, unit, section].
  // Sections are the Appearance panel's groups: Material, Shape, Color, Depth, and Light,
  // which sits inside Material.
  const NUMBER_FIELDS = {
    opacity: [0, 100, 1, 72, "Surface opacity", "%", "material"],
    blur: [0, 60, 1, 14, "Background blur", "px", "material"],
    grain: [0, 100, 1, 0, "Fine grain", "%", "material"],
    dither: [0, 100, 1, 0, "Pixel texture", "%", "material"],
    radius: [0, 36, 1, 12, "Corner radius", "px", "shape"],
    borderWidth: [0, 3, 0.5, 1, "Border width", "px", "shape"],
    tintStrength: [0, 100, 1, 0, "Tint amount", "%", "color"],
    borderOpacity: [0, 100, 1, 9, "Border brightness", "%", "color"],
    saturation: [0, 200, 1, 116, "Colour behind", "%", "color"],
    brightness: [40, 160, 1, 100, "Brightness behind", "%", "color"],
    contrast: [50, 150, 1, 100, "Contrast behind", "%", "color"],
    shadow: [0, 100, 1, 0, "Shadow depth", "%", "depth"],
    shadowSoftness: [0, 80, 1, 32, "Shadow softness", "px", "depth"],
    rim: [0, 100, 1, 0, "Inner edge", "%", "depth"],
    specular: [0, 100, 1, 0, "Top highlight", "%", "depth"],
    innerGlow: [0, 100, 1, 0, "Inner glow", "%", "depth"],
    outerGlow: [0, 100, 1, 0, "Outer glow", "%", "depth"],
    refraction: [0, 100, 1, 0, "Bend the background", "%", "light"],
    aberration: [0, 100, 1, 0, "Colour fringe", "%", "light"],
    iridescence: [0, 100, 1, 0, "Shimmer", "%", "light"],
    speed: [0, 100, 1, 30, "Motion", "%", "light"],
  };
  const COLOR_FIELDS = {
    tint: ["#12141b", "Surface tint", "color"],
    borderColor: ["#ffffff", "Border colour", "color"],
  };
  // "theme" leaves a surface exactly as the active theme draws it. It is the default everywhere,
  // which is how the current look is preserved until someone picks a material.
  const THEME_PRESET = "theme";
  const SURFACES = ["sidebar", "topbar", "botList", "conversation", "inspector", "composer", "userMessage", "code", "popover"];
  const SURFACE_LABELS = {
    sidebar: "Sidebar",
    topbar: "Toolbar",
    botList: "Bot list",
    conversation: "Conversation",
    inspector: "Inspector",
    composer: "Composer",
    userMessage: "Your messages",
    code: "Code blocks",
    popover: "Menus and dialogs",
  };
  // Areas show the "All areas" material unless they are overridden. The other surfaces are many
  // small pieces of content (messages, code, menus) and always keep their own material, so a
  // see-through frame never makes code or a menu hard to read.
  const AREAS = ["sidebar", "topbar", "botList", "conversation", "inspector", "composer"];
  // The six window materials, shown first in the picker.
  const WINDOW_MATERIALS = ["smoked", "frosted", "obsidian", "chrome", "pearl", "solid"];
  const READABILITY = ["auto", "always", "off"];
  const LAYOUT_MODES = ["default", "island", "full"];
  const LAYOUT_WIDTH = [520, 1400, 792];

  function defaultMaterial() {
    const material = {};
    for (const [key, spec] of Object.entries(NUMBER_FIELDS)) material[key] = spec[3];
    for (const [key, spec] of Object.entries(COLOR_FIELDS)) material[key] = spec[0];
    material.ambient = false;
    return material;
  }

  const preset = (id, name, hint, overrides) => ({ id, name, hint, material: { ...defaultMaterial(), ...overrides } });

  // Each preset is a different material, not a different opacity: what it does to the light
  // behind it, how its edge is built, and what texture it carries all change.
  const PRESETS = [
    preset("invisible", "Invisible", "No panel at all", {
      opacity: 0, blur: 0, saturation: 100, borderWidth: 0, borderOpacity: 0, radius: 0,
    }),
    preset("ghost", "Ghost", "Barely there", {
      opacity: 6, blur: 2, saturation: 105, borderWidth: 0.5, borderOpacity: 10, radius: 14,
    }),
    preset("clear", "Clear glass", "See straight through", {
      opacity: 10, blur: 1, saturation: 110, borderWidth: 1, borderOpacity: 26, radius: 16,
      specular: 45, innerGlow: 12, shadow: 18, shadowSoftness: 36,
    }),
    preset("smoked", "Smoked glass", "Graphite, silver rim", {
      opacity: 62, blur: 16, saturation: 85, brightness: 70, contrast: 108, tint: "#16181d",
      tintStrength: 72, borderWidth: 1, borderColor: "#d4dae3", borderOpacity: 20, radius: 14,
      specular: 12, rim: 10, shadow: 18,
    }),
    preset("frosted", "Frosted glass", "Cloudy blue-gray", {
      opacity: 44, blur: 28, saturation: 130, brightness: 104, tint: "#8394aa", tintStrength: 24,
      borderWidth: 1, borderOpacity: 14, radius: 16, specular: 12, grain: 6, shadow: 16, shadowSoftness: 48,
    }),
    preset("obsidian", "Soft obsidian", "Matte charcoal", {
      opacity: 96, blur: 0, tint: "#16171a", tintStrength: 100, borderWidth: 1, borderOpacity: 7,
      radius: 10, rim: 14, specular: 4, shadow: 38, shadowSoftness: 40,
    }),
    preset("chrome", "Dark chrome", "Metal-lit frame", {
      opacity: 92, blur: 6, contrast: 105, tint: "#0b0c0e", tintStrength: 100, borderWidth: 1,
      borderColor: "#c8d0db", borderOpacity: 34, radius: 12, specular: 42, rim: 24, shadow: 30, shadowSoftness: 30,
    }),
    preset("pearl", "Pearl", "Smoky lavender", {
      opacity: 50, blur: 20, saturation: 118, tint: "#9b91b6", tintStrength: 28, borderWidth: 1,
      borderColor: "#efe6ff", borderOpacity: 26, radius: 18, iridescence: 22, specular: 20, rim: 8, speed: 16,
    }),
    preset("solid", "Solid", "Quiet and opaque", {
      opacity: 100, blur: 0, saturation: 100, borderWidth: 1, borderOpacity: 10, radius: 12, shadow: 10, shadowSoftness: 24,
    }),
    preset("liquid", "Liquid glass", "Bends what is behind it", {
      opacity: 12, blur: 3, saturation: 150, brightness: 108, borderWidth: 1, borderOpacity: 30,
      radius: 26, specular: 70, refraction: 55, aberration: 30, innerGlow: 22, shadow: 26,
      shadowSoftness: 44, speed: 25,
    }),
    preset("dithered", "Dithered glass", "Old pixels, new glass", {
      opacity: 34, blur: 6, saturation: 90, contrast: 112, borderWidth: 1, borderOpacity: 34,
      radius: 2, dither: 62, grain: 6,
    }),
    preset("deep", "Deep blur", "Calm behind text", {
      opacity: 64, blur: 46, saturation: 125, brightness: 86, borderWidth: 0.5, borderOpacity: 9,
      radius: 14,
    }),
    preset("acrylic", "Acrylic", "Grainy, lit from within", {
      opacity: 60, blur: 30, saturation: 145, brightness: 106, borderWidth: 1, borderOpacity: 12,
      radius: 10, grain: 42, innerGlow: 30,
    }),
    preset("holo", "Holographic", "Thin spectral lines", {
      opacity: 24, blur: 8, saturation: 140, borderWidth: 1, borderOpacity: 40, radius: 14,
      iridescence: 72, aberration: 48, specular: 34, outerGlow: 16, speed: 40,
    }),
    preset("paper", "Paper", "Opaque and textured", {
      opacity: 100, blur: 0, tint: "#ece7dc", tintStrength: 100, borderWidth: 0, borderOpacity: 0,
      radius: 3, grain: 38, shadow: 34, shadowSoftness: 24,
    }),
    preset("ambient", "Ambient", "Takes its colour from the scene", {
      opacity: 44, blur: 26, saturation: 150, tintStrength: 42, borderWidth: 1, borderOpacity: 16,
      radius: 16, innerGlow: 16, ambient: true,
    }),
  ];
  const PRESET_IDS = [THEME_PRESET, ...PRESETS.map((entry) => entry.id), "custom"];

  // ---- validation ---------------------------------------------------------------------------

  const isObject = (value) => Boolean(value) && typeof value === "object" && !Array.isArray(value);

  function snap(value, [min, max, step, fallback]) {
    const number = typeof value === "number" && Number.isFinite(value) ? value : fallback;
    const clamped = Math.min(max, Math.max(min, number));
    return Math.round(clamped / step) * step;
  }

  /** A material built only from known fields of `input`. Never throws. */
  function validateMaterial(input) {
    const source = isObject(input) ? input : {};
    const material = {};
    for (const [key, spec] of Object.entries(NUMBER_FIELDS)) material[key] = snap(source[key], spec);
    for (const [key, spec] of Object.entries(COLOR_FIELDS)) {
      material[key] = typeof source[key] === "string" && HEX_COLOR.test(source[key]) ? source[key].toLowerCase() : spec[0];
    }
    material.ambient = source.ambient === true;
    return material;
  }

  /** Letters, digits, spaces and a little punctuation; nothing that could act as markup. */
  const cleanName = appearance.cleanName;
  const cleanId = appearance.cleanId;

  function validateCustomPresets(input) {
    if (!Array.isArray(input)) return [];
    const seen = new Set(PRESET_IDS);
    const presets = [];
    for (const entry of input) {
      if (presets.length >= MAX_CUSTOM_PRESETS || !isObject(entry)) continue;
      const id = cleanId(entry.id);
      if (!id || seen.has(id)) continue;
      seen.add(id);
      presets.push({ id, name: cleanName(entry.name, "My material"), material: validateMaterial(entry.material) });
    }
    return presets;
  }

  const themeEntry = () => ({ preset: THEME_PRESET, material: defaultMaterial() });

  function defaultState() {
    const surfaces = {};
    for (const surface of SURFACES) {
      surfaces[surface] = AREAS.includes(surface) ? { ...themeEntry(), override: false } : themeEntry();
    }
    return {
      version: VERSION,
      readability: "auto",
      effects: true,
      snow: false,
      styleOverrides: [],
      layout: { width: LAYOUT_WIDTH[2], mode: "default", compact: false, joined: true },
      global: themeEntry(),
      surfaces,
      customPresets: [],
      chrome: appearance.defaultChrome(),
      hover: appearance.defaultHover(),
      customLooks: [],
      look: { id: null, material: null, buttons: null },
    };
  }

  /**
   * Version 1 had one switch, `linked`: on, the composer, sidebar and top bar showed the
   * conversation's material; off, each showed its own. Version 2 has "All areas" plus an
   * override per area. The conversation's material becomes "All areas", and when the switch was
   * off every one of those three becomes an override, so nothing on screen changes.
   */
  function migrateFromV1(input) {
    const surfaces = isObject(input.surfaces) ? input.surfaces : {};
    const linked = input.linked !== false;
    const next = { ...input, version: 2, global: surfaces.conversation, surfaces: { ...surfaces } };
    delete next.linked;
    next.surfaces.conversation = { ...(isObject(surfaces.conversation) ? surfaces.conversation : {}), override: false };
    for (const area of ["composer", "sidebar", "topbar"]) {
      next.surfaces[area] = { ...(isObject(surfaces[area]) ? surfaces[area] : {}), override: !linked };
    }
    return next;
  }

  /** Older saved shapes are brought up to the current one here, one version at a time. */
  function migrate(input) {
    const version = typeof input.version === "number" ? input.version : 1;
    return version < 2 ? migrateFromV1(input) : input;
  }

  function validateEntry(input, known) {
    const entry = isObject(input) ? input : {};
    return { preset: known.has(entry.preset) ? entry.preset : THEME_PRESET, material: validateMaterial(entry.material) };
  }

  /**
   * Returns `{ ok: true, state }` or `{ ok: false, error }`. `state` contains only known,
   * in-range values.
   */
  function validateState(input) {
    if (!isObject(input)) return { ok: false, error: "This is not an appearance settings file." };
    if (typeof input.version === "number" && input.version > VERSION) {
      return { ok: false, error: "This file was made by a newer version of Recodeing." };
    }
    const source = migrate(input);
    const state = defaultState();
    const customPresets = validateCustomPresets(source.customPresets);
    const known = new Set([...PRESET_IDS, ...customPresets.map((entry) => entry.id)]);
    state.customPresets = customPresets;
    state.effects = source.effects !== false;
    // Off unless it was switched on: snow is a choice, never a default.
    state.snow = source.snow === true;
    // Styles saved from Pick and Set: each names a rule in one of the page's stylesheets and sets
    // one property on it. pick-css.js keeps only known files and properties and safe values.
    state.styleOverrides = pickCss.validateOverrides(source.styleOverrides);
    state.readability = READABILITY.includes(source.readability) ? source.readability : "auto";
    const layout = isObject(source.layout) ? source.layout : {};
    state.layout = {
      width: snap(layout.width, [LAYOUT_WIDTH[0], LAYOUT_WIDTH[1], 4, LAYOUT_WIDTH[2]]),
      mode: LAYOUT_MODES.includes(layout.mode) ? layout.mode : "default",
      compact: layout.compact === true,
      // On unless it was switched off: states saved before this option existed stay joined.
      joined: layout.joined !== false,
    };
    state.global = validateEntry(source.global, known);
    const surfaces = isObject(source.surfaces) ? source.surfaces : {};
    for (const surface of SURFACES) {
      const entry = validateEntry(surfaces[surface], known);
      if (AREAS.includes(surface)) entry.override = isObject(surfaces[surface]) && surfaces[surface].override === true;
      state.surfaces[surface] = entry;
    }
    state.chrome = appearance.validateChrome(source.chrome);
    state.hover = appearance.validateHover(source.hover);
    state.customLooks = appearance.validateCustomLooks(source.customLooks, validateMaterial);
    const lookIds = new Set([...appearance.BUILT_IN_LOOK_IDS, ...state.customLooks.map((look) => look.id)]);
    const lookRef = (value) => (lookIds.has(value) ? value : null);
    const look = isObject(source.look) ? source.look : {};
    state.look = { id: lookRef(look.id), material: lookRef(look.material), buttons: lookRef(look.buttons) };
    return { ok: true, state };
  }

  /**
   * An imported appearance with your own saved styles kept and the file's ignored. Saved styles
   * come only from Pick and Set on this machine: one from a shared file could hide part of the
   * page, such as a permission prompt, behind a value that looks harmless.
   */
  function withOwnStyles(imported, current) {
    return { ...imported, styleOverrides: current.styleOverrides };
  }

  /** The entry an area or surface shows, or null when it is drawn by the theme. */
  function resolveSurface(state, surface) {
    const own = state.surfaces[surface];
    const entry = AREAS.includes(surface) && !own.override ? state.global : own;
    return entry.preset === THEME_PRESET ? null : entry;
  }

  /** Areas that do not follow "All areas", in panel order. */
  function overriddenAreas(state) {
    return AREAS.filter((area) => state.surfaces[area].override);
  }

  /** A copy of `state` with every area following All areas again: what a change to All areas does. */
  function followAll(state) {
    const next = JSON.parse(JSON.stringify(state));
    for (const area of AREAS) next.surfaces[area].override = false;
    return next;
  }

  // ---- looks ----------------------------------------------------------------------------------

  const validateLook = (input) => appearance.validateLook(input, validateMaterial);
  const LOOKS = appearance.RAW_LOOKS.map((look) => appearance.validateLook(look, validateMaterial, { builtIn: true }));

  function findLook(id, customLooks) {
    return LOOKS.find((look) => look.id === id) || (customLooks || []).find((look) => look.id === id) || null;
  }

  // ---- import and export ----------------------------------------------------------------------

  /** Parse and validate text from a file: a whole appearance, one material, one look or a workspace theme. */
  function parseImport(text) {
    if (typeof text !== "string" || text.length > MAX_IMPORT_BYTES) {
      return { ok: false, error: "That file is too large to be appearance settings." };
    }
    let parsed;
    try {
      parsed = JSON.parse(text);
    } catch {
      return { ok: false, error: "That file is not valid JSON." };
    }
    const look = appearance.parseLookFile(parsed, validateMaterial);
    if (look) return look;
    // A complete workspace theme carries its materials under `materials`.
    const candidate = isObject(parsed) && parsed.format === THEME_FORMAT && isObject(parsed.materials) ? parsed.materials : parsed;
    if (isObject(candidate) && isObject(candidate.material) && !candidate.surfaces) {
      // A single shared preset: wrap it as a custom preset.
      const id = cleanId(candidate.id) || `shared-${Date.now().toString(36)}`;
      return {
        ok: true,
        preset: { id, name: cleanName(candidate.name, "Shared material"), material: validateMaterial(candidate.material) },
      };
    }
    return validateState(candidate);
  }

  const THEME_FORMAT = "recodeing-workspace-theme";

  /** A complete, shareable workspace look: environment, materials and theme choice. */
  function buildWorkspaceTheme(parts) {
    const wallpaper = isObject(parts.wallpaper) ? parts.wallpaper : {};
    const checked = validateState(parts.materials);
    return {
      format: THEME_FORMAT,
      version: VERSION,
      name: cleanName(parts.name, "My workspace"),
      theme: cleanId(parts.theme) || null,
      font: cleanId(parts.font) || null,
      // Only built-in scenes travel; a file wallpaper lives on one machine.
      wallpaper: {
        source: typeof wallpaper.source === "string" && /^(none|builtin:[a-z0-9-]{1,32})$/.test(wallpaper.source) ? wallpaper.source : "none",
        dim: snap(wallpaper.dim, [0, 90, 1, 35]),
        blur: snap(wallpaper.blur, [0, 40, 1, 0]),
        reactive: wallpaper.reactive !== false,
      },
      materials: checked.ok ? checked.state : defaultState(),
    };
  }

  /** Read a workspace theme back. Returns `{ ok, theme }` with every part validated. */
  function parseWorkspaceTheme(text) {
    let parsed;
    try {
      parsed = JSON.parse(text);
    } catch {
      return { ok: false, error: "That file is not valid JSON." };
    }
    if (!isObject(parsed) || parsed.format !== THEME_FORMAT) return { ok: false, error: "That is not a workspace theme." };
    if (typeof parsed.version === "number" && parsed.version > VERSION) {
      return { ok: false, error: "This theme was made by a newer version of Recodeing." };
    }
    return { ok: true, theme: buildWorkspaceTheme(parsed) };
  }

  // ---- moving between whole states ---------------------------------------------------------------

  /** Entries of `extra` whose ids are not in `list` yet, added after it, up to `max`. */
  function mergeById(list, extra, max) {
    const ids = new Set(list.map((entry) => entry.id));
    return [...list, ...extra.filter((entry) => !ids.has(entry.id))].slice(0, max);
  }

  /**
   * `earlier` with the materials, looks and Pick and Set styles saved in `current`. Cancel and
   * Restore previous go back in appearance only: they never delete what was saved since.
   */
  function withSavedFrom(earlier, current) {
    return { ...earlier, customPresets: current.customPresets, customLooks: current.customLooks, styleOverrides: current.styleOverrides };
  }

  /**
   * A copy of `state` after a hand edit, which no longer matches a look as a whole. `part`
   * ("material" or "buttons") also forgets which look that part came from.
   */
  function asEdited(state, part) {
    const look = { ...state.look, id: null };
    if (part === "material") look.material = null;
    if (part === "buttons") look.buttons = null;
    return { ...state, look };
  }

  /**
   * The appearance to show when this project stops having its own. It is the stored global
   * one, with the materials and looks saved while in the project added to it so none are lost.
   * `send` says whether the global copy changed and has to be stored again.
   */
  function leaveProject(storedGlobal, projectState) {
    const checked = isObject(storedGlobal) ? validateState(storedGlobal) : null;
    const global = checked?.ok ? checked.state : defaultState();
    const customPresets = mergeById(global.customPresets, projectState.customPresets, MAX_CUSTOM_PRESETS);
    const customLooks = mergeById(global.customLooks, projectState.customLooks, appearance.MAX_CUSTOM_LOOKS);
    const send = customPresets.length !== global.customPresets.length || customLooks.length !== global.customLooks.length;
    return { state: { ...global, customPresets, customLooks }, send };
  }

  /**
   * Which copy to show when the app's stored appearance arrives. This browser's copy wins when
   * it holds a change the app never stored, or when something was changed while waiting.
   */
  function chooseLoaded({ current, keepCurrent, stored }) {
    if (keepCurrent) return { state: current, send: true };
    const checked = stored ? validateState(stored) : null;
    return checked?.ok ? { state: checked.state, send: false } : { state: current, send: false };
  }

  function findPreset(id, customPresets) {
    return PRESETS.find((entry) => entry.id === id) || (customPresets || []).find((entry) => entry.id === id) || null;
  }

  return {
    withOwnStyles,
    VERSION,
    THEME_PRESET,
    THEME_FORMAT,
    NUMBER_FIELDS,
    COLOR_FIELDS,
    SURFACES,
    SURFACE_LABELS,
    AREAS,
    WINDOW_MATERIALS,
    READABILITY,
    LAYOUT_MODES,
    LAYOUT_WIDTH,
    PRESETS,
    MAX_CUSTOM_PRESETS,
    defaultMaterial,
    defaultState,
    validateMaterial,
    validateState,
    parseImport,
    buildWorkspaceTheme,
    parseWorkspaceTheme,
    findPreset,
    followAll,
    resolveSurface,
    overriddenAreas,
    LOOKS,
    findLook,
    validateLook,
    cleanName,
    cleanId,
    withSavedFrom,
    asEdited,
    leaveProject,
    chooseLoaded,
  };
});
