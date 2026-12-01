"use strict";

// Material schema: what a surface material is, the built-in presets, and the only code that is
// allowed to turn outside data (a saved file, an import, a server reply) into a material.
//
// A material is plain data: numbers inside fixed ranges, colours as #rrggbb, and a few fixed
// words. Nothing here ever becomes CSS text, a URL or code, so an imported preset can change how
// a surface looks and nothing else. Unknown fields are dropped; out-of-range numbers are clamped;
// a file from a newer version is refused rather than half-understood.
//
// Runs in the page (as `RecodeMaterialSchema`) and under Node for the tests.
//
// Limits: validation checks shape and ranges, not taste. A valid material can still be
// unreadable; readability protection lives in the renderer.

(function (root, factory) {
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.RecodeMaterialSchema = api;
})(typeof globalThis !== "undefined" ? globalThis : this, () => {
  const VERSION = 1;
  const MAX_CUSTOM_PRESETS = 32;
  const MAX_NAME_LENGTH = 40;
  const MAX_IMPORT_BYTES = 256 * 1024;
  const HEX_COLOR = /^#[0-9a-f]{6}$/i;

  // Every numeric property: [min, max, step, default, label, unit, group].
  // Groups drive the Material Studio: "basic" is always shown, the rest sit under Advanced.
  const NUMBER_FIELDS = {
    opacity: [0, 100, 1, 72, "Opacity", "%", "basic"],
    blur: [0, 60, 1, 14, "Blur", "px", "basic"],
    tintStrength: [0, 100, 1, 0, "Tint amount", "%", "basic"],
    radius: [0, 36, 1, 12, "Corners", "px", "basic"],
    saturation: [0, 200, 1, 116, "Colour behind", "%", "backdrop"],
    brightness: [40, 160, 1, 100, "Brightness behind", "%", "backdrop"],
    contrast: [50, 150, 1, 100, "Contrast behind", "%", "backdrop"],
    borderWidth: [0, 3, 0.5, 1, "Border width", "px", "edge"],
    borderOpacity: [0, 100, 1, 9, "Border strength", "%", "edge"],
    innerGlow: [0, 100, 1, 0, "Inner glow", "%", "edge"],
    outerGlow: [0, 100, 1, 0, "Outer glow", "%", "edge"],
    shadow: [0, 100, 1, 0, "Shadow", "%", "depth"],
    shadowSoftness: [0, 80, 1, 32, "Shadow softness", "px", "depth"],
    grain: [0, 100, 1, 0, "Grain", "%", "texture"],
    dither: [0, 100, 1, 0, "Pixel texture", "%", "texture"],
    specular: [0, 100, 1, 0, "Highlight", "%", "optics"],
    refraction: [0, 100, 1, 0, "Bend the background", "%", "optics"],
    aberration: [0, 100, 1, 0, "Colour fringe", "%", "optics"],
    iridescence: [0, 100, 1, 0, "Shimmer", "%", "optics"],
    speed: [0, 100, 1, 30, "Motion", "%", "optics"],
  };
  const COLOR_FIELDS = {
    tint: ["#12141b", "Tint", "basic"],
    borderColor: ["#ffffff", "Border colour", "edge"],
  };
  // "theme" leaves a surface exactly as the active theme draws it. It is the default everywhere,
  // which is how the current look is preserved until someone picks a material.
  const THEME_PRESET = "theme";
  const SURFACES = ["conversation", "composer", "sidebar", "topbar", "userMessage", "code", "popover"];
  const SURFACE_LABELS = {
    conversation: "Conversation",
    composer: "Composer",
    sidebar: "Sidebar",
    topbar: "Top bar",
    userMessage: "Your messages",
    code: "Code blocks",
    popover: "Menus and dialogs",
  };
  // Surfaces that follow the conversation while "Link all surfaces" is on.
  const LINKED_SURFACES = ["composer", "sidebar", "topbar"];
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
    preset("frosted", "Frosted glass", "Soft and diffused", {
      opacity: 46, blur: 22, saturation: 135, brightness: 104, borderWidth: 1, borderOpacity: 14,
      radius: 14, specular: 14, grain: 8, shadow: 14,
    }),
    preset("smoked", "Smoked glass", "Dark tinted", {
      opacity: 58, blur: 10, saturation: 80, brightness: 62, contrast: 110, tint: "#07080b",
      tintStrength: 70, borderWidth: 1, borderOpacity: 10, radius: 12, specular: 8,
    }),
    preset("liquid", "Liquid glass", "Bends what is behind it", {
      opacity: 12, blur: 3, saturation: 150, brightness: 108, borderWidth: 1, borderOpacity: 30,
      radius: 26, specular: 70, refraction: 55, aberration: 30, innerGlow: 22, shadow: 26,
      shadowSoftness: 44, speed: 25,
    }),
    preset("obsidian", "Obsidian", "Matte black stone", {
      opacity: 96, blur: 0, tint: "#050506", tintStrength: 100, borderWidth: 1, borderOpacity: 7,
      radius: 8, specular: 5, shadow: 40, shadowSoftness: 28,
    }),
    preset("pearl", "Pearlescent", "A quiet shimmer", {
      opacity: 52, blur: 18, saturation: 120, tint: "#d9d4e6", tintStrength: 10, borderWidth: 1,
      borderOpacity: 22, radius: 18, iridescence: 34, specular: 26, speed: 18,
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
  function cleanName(value, fallback) {
    const text = typeof value === "string" ? value : "";
    const cleaned = text.replace(/[^\p{L}\p{N} ._'()-]/gu, "").replace(/\s+/g, " ").trim().slice(0, MAX_NAME_LENGTH);
    return cleaned || fallback;
  }

  function cleanId(value) {
    return typeof value === "string" && /^[a-z0-9][a-z0-9-]{0,39}$/.test(value) ? value : null;
  }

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

  function defaultState() {
    const surfaces = {};
    for (const surface of SURFACES) surfaces[surface] = { preset: THEME_PRESET, material: defaultMaterial() };
    return {
      version: VERSION,
      linked: true,
      readability: "auto",
      effects: true,
      layout: { width: LAYOUT_WIDTH[2], mode: "default", compact: false, joined: true },
      surfaces,
      customPresets: [],
    };
  }

  /**
   * Older saved shapes are brought up to the current one here, one version at a time.
   * Version 1 is the first, so there is nothing to do yet; the hook exists so a later change
   * never has to guess what an old file meant.
   */
  function migrate(input) {
    const version = typeof input.version === "number" ? input.version : 1;
    return { ...input, version: Math.min(version, VERSION) };
  }

  /**
   * Returns `{ ok: true, state }` or `{ ok: false, error }`. `state` contains only known,
   * in-range values.
   */
  function validateState(input) {
    if (!isObject(input)) return { ok: false, error: "This is not a material settings file." };
    if (typeof input.version === "number" && input.version > VERSION) {
      return { ok: false, error: "This file was made by a newer version of Recodeing." };
    }
    const source = migrate(input);
    const state = defaultState();
    const customPresets = validateCustomPresets(source.customPresets);
    const known = new Set([...PRESET_IDS, ...customPresets.map((entry) => entry.id)]);
    state.customPresets = customPresets;
    state.linked = source.linked !== false;
    state.effects = source.effects !== false;
    state.readability = READABILITY.includes(source.readability) ? source.readability : "auto";
    const layout = isObject(source.layout) ? source.layout : {};
    state.layout = {
      width: snap(layout.width, [LAYOUT_WIDTH[0], LAYOUT_WIDTH[1], 4, LAYOUT_WIDTH[2]]),
      mode: LAYOUT_MODES.includes(layout.mode) ? layout.mode : "default",
      compact: layout.compact === true,
      // On unless it was switched off: states saved before this option existed stay joined.
      joined: layout.joined !== false,
    };
    const surfaces = isObject(source.surfaces) ? source.surfaces : {};
    for (const surface of SURFACES) {
      const entry = isObject(surfaces[surface]) ? surfaces[surface] : {};
      state.surfaces[surface] = {
        preset: known.has(entry.preset) ? entry.preset : THEME_PRESET,
        material: validateMaterial(entry.material),
      };
    }
    return { ok: true, state };
  }

  /** Parse and validate text from a file or the clipboard. */
  function parseImport(text) {
    if (typeof text !== "string" || text.length > MAX_IMPORT_BYTES) {
      return { ok: false, error: "That file is too large to be material settings." };
    }
    let parsed;
    try {
      parsed = JSON.parse(text);
    } catch {
      return { ok: false, error: "That file is not valid JSON." };
    }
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

  function findPreset(id, customPresets) {
    return PRESETS.find((entry) => entry.id === id) || (customPresets || []).find((entry) => entry.id === id) || null;
  }

  return {
    VERSION,
    THEME_PRESET,
    THEME_FORMAT,
    NUMBER_FIELDS,
    COLOR_FIELDS,
    SURFACES,
    SURFACE_LABELS,
    LINKED_SURFACES,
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
    cleanName,
    cleanId,
  };
});
