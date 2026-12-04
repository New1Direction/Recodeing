"use strict";

// Appearance schema: hover styles, button styles, colours, and complete looks (presets).
//
// Like material-schema.js, this file is the only path from outside data to these settings:
// every value is a fixed word, a #rrggbb colour or a clamped number, and nothing here ever
// becomes CSS text, a URL or code. Materials inside a look are checked by the validator that
// material-schema.js passes in, so the two files share one rule for what a material is.
//
// Runs in the page (as `RecodeAppearanceSchema`) and under Node for the tests.
//
// Limits: a look names button styles and hover effects by word; the drawing of each lives in
// appearance.css and hover.css, so a look file cannot bring a new style with it.

(function (root, factory) {
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.RecodeAppearanceSchema = api;
})(typeof globalThis !== "undefined" ? globalThis : this, () => {
  const HEX_COLOR = /^#[0-9a-f]{6}$/i;
  const LOOK_FORMAT = "recodeing-look";
  const LOOK_VERSION = 1;
  const MAX_CUSTOM_LOOKS = 16;
  const MAX_NAME_LENGTH = 40;

  const HOVER_EFFECTS = [
    { id: "quiet", name: "Quiet", hint: "Brighter surface and edge. No movement." },
    { id: "edge", name: "Edge light", hint: "A faint light along the edge." },
    { id: "spotlight", name: "Glass spotlight", hint: "A soft reflection follows the pointer." },
    { id: "lift", name: "Soft lift", hint: "Rises about a pixel, with a small shadow." },
    { id: "inset", name: "Inset", hint: "Sinks in, with a brighter inner rim." },
    { id: "sheen", name: "Silver sheen", hint: "One reflection passes across, then settles." },
    { id: "off", name: "Off", hint: "Plain changes, no decoration or animation." },
  ];
  const HOVER_TARGETS = [
    { id: "nav", name: "Sidebar" },
    { id: "toolbar", name: "Toolbar" },
    { id: "tabs", name: "Tabs" },
    { id: "rows", name: "Cards and rows" },
    { id: "frames", name: "Window frames" },
  ];
  // The elements each hover setting covers. hover.css draws the effects for exactly these lists
  // (a test keeps the two in step); window frames are the material hosts in material-render.js.
  const HOVER_SELECTORS = {
    nav: [".rail-item", ".rail-new-chat-btn", ".rail-cmdk-btn", ".rail-conv-item"],
    toolbar: [".topbar .button", ".bots-head .button"],
    tabs: [".font-pill", ".orch-subtab", ".bots-tab", ".bots-chip", ".aside-tab-pill", ".editor-tab"],
    rows: [
      ".bots-item", ".bots-card", ".thread-card", ".cmdk-item", ".slash-item", ".files-tree-item", ".workspace-item",
      ".provider-row", ".swarm-card", ".receipt-card", ".inspector-card", ".wallpaper-item", ".ms-preset", ".ap-look",
    ],
  };
  // Effects that move, or follow the pointer. Reduced motion and low effects swap them for Quiet.
  const MOVING_EFFECTS = new Set(["spotlight", "lift", "sheen"]);
  // [min, max, step, default]
  const HOVER_NUMBERS = { intensity: [0, 100, 1, 60], speed: [0, 100, 1, 55] };

  const BUTTON_STYLES = [
    { id: "theme", name: "Theme", hint: "As the theme draws it" },
    { id: "recessed", name: "Recessed", hint: "Set into the panel" },
    { id: "capsule", name: "Capsule", hint: "Translucent pills" },
    { id: "key", name: "Soft key", hint: "Raised, presses in" },
    { id: "pearl", name: "Pearl", hint: "Rounded, pearl edge" },
    { id: "tile", name: "Icon tile", hint: "Icons on small tiles" },
    { id: "line", name: "Accent line", hint: "Plain rows, a line marks the choice" },
  ];
  const INPUT_STYLES = [
    { id: "theme", name: "Theme" },
    { id: "deep", name: "Deep" },
    { id: "clear", name: "Clear" },
  ];
  const BUTTON_IDS = BUTTON_STYLES.map((style) => style.id);
  const INPUT_IDS = INPUT_STYLES.map((style) => style.id);
  const EFFECT_IDS = HOVER_EFFECTS.map((effect) => effect.id);
  const TARGET_IDS = HOVER_TARGETS.map((target) => target.id);
  // What applyLook can take from a look. "material" and "buttons" are the parts that mix.
  const ALL_PARTS = ["material", "buttons", "palette", "hover", "spacing"];

  const isObject = (value) => Boolean(value) && typeof value === "object" && !Array.isArray(value);
  const clone = (value) => JSON.parse(JSON.stringify(value));
  const hexOrNull = (value) => (typeof value === "string" && HEX_COLOR.test(value) ? value.toLowerCase() : null);
  const oneOf = (value, allowed, fallback) => (allowed.includes(value) ? value : fallback);

  function snap(value, [min, max, step, fallback]) {
    const number = typeof value === "number" && Number.isFinite(value) ? value : fallback;
    return Math.round(Math.min(max, Math.max(min, number)) / step) * step;
  }

  function cleanName(value, fallback) {
    const text = typeof value === "string" ? value : "";
    const cleaned = text.replace(/[^\p{L}\p{N} .,_'()-]/gu, "").replace(/\s+/g, " ").trim().slice(0, MAX_NAME_LENGTH);
    return cleaned || fallback;
  }

  function cleanId(value) {
    return typeof value === "string" && /^[a-z0-9][a-z0-9-]{0,39}$/.test(value) ? value : null;
  }

  // ---- hover ----------------------------------------------------------------------------------

  /** Off until someone chooses: the theme's own hover stays exactly as it was. */
  function defaultHover() {
    return { enabled: false, nav: "quiet", toolbar: "quiet", tabs: "quiet", rows: "quiet", frames: "off", intensity: 60, speed: 55, low: false };
  }

  function validateHover(input) {
    const source = isObject(input) ? input : {};
    const fallback = defaultHover();
    const hover = { enabled: source.enabled === true };
    for (const target of TARGET_IDS) hover[target] = oneOf(source[target], EFFECT_IDS, fallback[target]);
    for (const [key, spec] of Object.entries(HOVER_NUMBERS)) hover[key] = snap(source[key], spec);
    hover.low = source.low === true;
    return hover;
  }

  /** The effect each kind of element really gets once motion preferences are applied. */
  function effectiveHover(hover, { reducedMotion }) {
    const calm = reducedMotion || hover.low;
    const result = {};
    for (const target of TARGET_IDS) {
      const chosen = hover[target];
      if (target === "frames" && hover.low) result[target] = "off";
      else result[target] = calm && MOVING_EFFECTS.has(chosen) ? "quiet" : chosen;
    }
    return result;
  }

  // ---- buttons and colours --------------------------------------------------------------------

  function defaultChrome() {
    return { nav: "theme", toolbar: "theme", accent: null, ink: null, glow: null, input: "theme" };
  }

  function validateChrome(input) {
    const source = isObject(input) ? input : {};
    return {
      nav: oneOf(source.nav, BUTTON_IDS, "theme"),
      toolbar: oneOf(source.toolbar, BUTTON_IDS, "theme"),
      accent: hexOrNull(source.accent),
      ink: hexOrNull(source.ink),
      glow: hexOrNull(source.glow),
      input: oneOf(source.input, INPUT_IDS, "theme"),
    };
  }

  // ---- looks ----------------------------------------------------------------------------------
  //
  // A look is a complete appearance: a material for every area (`all`), optional materials for
  // the conversation and composer, button styles and colours (`chrome`), hover, and spacing.
  // Materials are written as changes from the default material; validation fills in the rest.
  // `option` is one optional extra a built-in look offers, applied to the frame material only.

  const RAW_LOOKS = [
    {
      id: "smoked-chrome",
      name: "Smoked Chrome",
      hint: "Graphite glass, silver edges",
      materials: {
        all: {
          opacity: 66, blur: 18, saturation: 90, brightness: 70, contrast: 108, tint: "#15171c", tintStrength: 74,
          borderWidth: 1, borderColor: "#d5dbe4", borderOpacity: 22, radius: 12, specular: 34, rim: 14, shadow: 30, shadowSoftness: 36,
        },
        // Metal stays on the frame: the reading surface has no reflections.
        conversation: {
          opacity: 80, blur: 20, saturation: 90, brightness: 66, tint: "#14161a", tintStrength: 80,
          borderWidth: 1, borderColor: "#d5dbe4", borderOpacity: 10, radius: 12, rim: 4, shadow: 18, shadowSoftness: 32,
        },
      },
      chrome: { nav: "recessed", toolbar: "recessed", accent: "#a8f0cf", glow: "#e6edf5", input: "deep" },
      hover: { nav: "edge", toolbar: "edge", tabs: "edge", rows: "quiet", frames: "edge", intensity: 55, speed: 60 },
      compact: false,
    },
    {
      id: "frosted-aquarium",
      name: "Frosted Aquarium",
      hint: "Cloudy blue glass, seafoam",
      materials: {
        // The frame takes its tint from the wallpaper behind it.
        all: {
          opacity: 40, blur: 30, saturation: 135, brightness: 104, tint: "#7d92a8", tintStrength: 30, borderWidth: 1,
          borderColor: "#e8f4ff", borderOpacity: 18, radius: 22, specular: 12, shadow: 22, shadowSoftness: 56, ambient: true,
        },
        conversation: {
          opacity: 70, blur: 30, saturation: 120, brightness: 92, tint: "#1b2633", tintStrength: 58, borderWidth: 1,
          borderColor: "#e8f4ff", borderOpacity: 12, radius: 22, shadow: 16, shadowSoftness: 48,
        },
      },
      chrome: { nav: "capsule", toolbar: "capsule", accent: "#7fe3cc", glow: "#d9fbf3", input: "clear" },
      hover: { nav: "quiet", toolbar: "spotlight", tabs: "quiet", rows: "spotlight", frames: "quiet", intensity: 60, speed: 45 },
      compact: false,
    },
    {
      id: "soft-obsidian",
      name: "Soft Obsidian",
      hint: "Matte black ceramic, emerald",
      materials: {
        all: {
          opacity: 97, blur: 0, tint: "#141518", tintStrength: 100, borderWidth: 1, borderOpacity: 7, radius: 10,
          rim: 16, grain: 9, specular: 6, shadow: 42, shadowSoftness: 38,
        },
      },
      chrome: { nav: "key", toolbar: "key", accent: "#34c88f", input: "deep" },
      hover: { nav: "lift", toolbar: "lift", tabs: "inset", rows: "quiet", frames: "off", intensity: 60, speed: 55 },
      compact: false,
    },
    {
      id: "opal-os",
      name: "Opal OS",
      hint: "Smoky lavender, pearl edges",
      materials: {
        all: {
          opacity: 54, blur: 22, saturation: 115, tint: "#8c84a6", tintStrength: 32, borderWidth: 1, borderColor: "#efe6ff",
          borderOpacity: 30, radius: 16, iridescence: 20, specular: 22, aberration: 8, rim: 10, speed: 14, shadow: 20, shadowSoftness: 44,
        },
        // A neutral reading surface; the optics stay on the frame around it.
        conversation: {
          opacity: 84, blur: 14, tint: "#18171d", tintStrength: 70, borderWidth: 1, borderOpacity: 8, radius: 16, shadow: 12, shadowSoftness: 36,
        },
      },
      chrome: { nav: "pearl", toolbar: "pearl", accent: "#cdbcff", glow: "#f1e8ff" },
      hover: { nav: "spotlight", toolbar: "spotlight", tabs: "sheen", rows: "quiet", frames: "edge", intensity: 55, speed: 50 },
      compact: false,
    },
    {
      id: "memory-card",
      name: "Memory Card",
      hint: "Midnight blue, cyan markers",
      materials: {
        all: {
          opacity: 82, blur: 12, saturation: 110, tint: "#0c1a3d", tintStrength: 82, borderWidth: 1, borderColor: "#8ea6c9",
          borderOpacity: 20, radius: 18, rim: 8, specular: 10, shadow: 26, shadowSoftness: 46,
        },
        conversation: {
          opacity: 86, blur: 12, saturation: 110, tint: "#0b1530", tintStrength: 84, borderWidth: 1, borderColor: "#8ea6c9",
          borderOpacity: 14, radius: 18, shadow: 20, shadowSoftness: 40,
        },
      },
      chrome: { nav: "tile", toolbar: "tile", accent: "#5cd6ff", glow: "#7fe6ff" },
      hover: { nav: "edge", toolbar: "quiet", tabs: "edge", rows: "edge", frames: "edge", intensity: 60, speed: 35 },
      compact: false,
      option: { name: "Fine dithering", patch: { dither: 24 } },
    },
    {
      id: "phosphor",
      name: "Phosphor",
      hint: "Charcoal, green phosphor",
      materials: {
        all: {
          opacity: 95, blur: 0, tint: "#0d0f0e", tintStrength: 100, borderWidth: 1, borderColor: "#6f9a78", borderOpacity: 28,
          radius: 6, shadow: 10, shadowSoftness: 20,
        },
        // The same surface for reading, so the optional texture stays on the outer frame.
        conversation: {
          opacity: 95, blur: 0, tint: "#0d0f0e", tintStrength: 100, borderWidth: 1, borderColor: "#6f9a78", borderOpacity: 20,
          radius: 6, shadow: 10, shadowSoftness: 20,
        },
      },
      chrome: { nav: "line", toolbar: "line", accent: "#9be7a8", ink: "#c9d6ca", input: "deep" },
      hover: { nav: "quiet", toolbar: "quiet", tabs: "quiet", rows: "quiet", frames: "off", intensity: 50, speed: 70 },
      compact: true,
      option: { name: "Frame texture", patch: { grain: 14 } },
    },
  ];
  const BUILT_IN_LOOK_IDS = RAW_LOOKS.map((look) => look.id);

  /**
   * A look built only from known fields. `validateMaterial` is material-schema's validator.
   * `option` survives only on built-in looks: a file cannot add a patch of its own.
   */
  function validateLook(input, validateMaterial, { builtIn = false } = {}) {
    if (!isObject(input)) return null;
    const id = cleanId(input.id);
    if (!id) return null;
    const source = isObject(input.materials) ? input.materials : {};
    const material = (value) => (isObject(value) ? validateMaterial(value) : null);
    const look = {
      id,
      name: cleanName(input.name, "My look"),
      hint: cleanName(input.hint, ""),
      materials: { all: material(source.all), conversation: material(source.conversation), composer: material(source.composer) },
      chrome: validateChrome(input.chrome),
      hover: { ...validateHover({ ...input.hover, enabled: true }), enabled: true },
      compact: input.compact === true,
    };
    const option = builtIn && isObject(input.option) && isObject(input.option.patch) ? input.option : null;
    if (option) {
      const patch = {};
      for (const [key, value] of Object.entries(option.patch)) if (typeof value === "number") patch[key] = value;
      look.option = { name: cleanName(option.name, "Option"), patch };
    }
    return look;
  }

  function validateCustomLooks(input, validateMaterial) {
    if (!Array.isArray(input)) return [];
    const seen = new Set(BUILT_IN_LOOK_IDS);
    const looks = [];
    for (const entry of input) {
      if (looks.length >= MAX_CUSTOM_LOOKS) break;
      const look = validateLook(entry, validateMaterial);
      if (!look || seen.has(look.id)) continue;
      seen.add(look.id);
      looks.push(look);
    }
    return looks;
  }

  const custom = (material) => ({ preset: "custom", material: clone(material) });

  /**
   * A new state with the chosen parts of `look` applied. The state given is not changed; the
   * caller validates the result. `options.option` applies the look's optional extra.
   */
  function applyLook(state, look, parts, options = {}) {
    const next = clone(state);
    const take = new Set(parts);
    next.look = { id: null, material: null, buttons: null, ...next.look };
    if (take.has("material")) {
      const frame = look.materials.all ? { ...look.materials.all } : null;
      if (frame && options.option && look.option) Object.assign(frame, look.option.patch);
      next.global = frame ? custom(frame) : { preset: "theme", material: clone(state.global.material) };
      for (const area of Object.keys(next.surfaces)) {
        if ("override" in next.surfaces[area]) next.surfaces[area].override = false;
      }
      for (const area of ["conversation", "composer"]) {
        const own = look.materials[area];
        if (own && next.surfaces[area]) next.surfaces[area] = { ...custom(own), override: true };
      }
      next.look.material = look.id;
    }
    if (take.has("buttons")) {
      next.chrome = { ...next.chrome, nav: look.chrome.nav, toolbar: look.chrome.toolbar, glow: look.chrome.glow };
      next.look.buttons = look.id;
    }
    if (take.has("palette")) {
      next.chrome = { ...next.chrome, accent: look.chrome.accent, ink: look.chrome.ink, input: look.chrome.input };
    }
    if (take.has("hover")) next.hover = { ...clone(look.hover), enabled: true, low: Boolean(state.hover?.low) };
    if (take.has("spacing")) next.layout = { ...next.layout, compact: look.compact };
    const whole = ALL_PARTS.every((part) => take.has(part));
    next.look.id = whole ? look.id : null;
    return next;
  }

  /** The current appearance as a look, ready to be validated and kept. */
  function captureLook(state, name, id) {
    const own = (area) => {
      const entry = state.surfaces[area];
      return entry && entry.override && entry.preset !== "theme" ? clone(entry.material) : null;
    };
    return {
      id,
      name,
      hint: "",
      materials: { all: state.global.preset === "theme" ? null : clone(state.global.material), conversation: own("conversation"), composer: own("composer") },
      chrome: clone(state.chrome),
      hover: { ...clone(state.hover), enabled: true },
      compact: Boolean(state.layout?.compact),
    };
  }

  /** The file a single look is shared as. */
  function lookFile(look) {
    const { option, ...shared } = look;
    return { format: LOOK_FORMAT, version: LOOK_VERSION, look: shared };
  }

  /** `{ ok, look }` for a look file, `{ ok: false, error }` for a broken one, null for another format. */
  function parseLookFile(parsed, validateMaterial) {
    if (!isObject(parsed) || parsed.format !== LOOK_FORMAT) return null;
    if (typeof parsed.version === "number" && parsed.version > LOOK_VERSION) {
      return { ok: false, error: "This look was made by a newer version of Recodeing." };
    }
    const look = validateLook(parsed.look, validateMaterial);
    return look ? { ok: true, look } : { ok: false, error: "That look file is missing its name or id." };
  }

  return {
    LOOK_FORMAT,
    LOOK_VERSION,
    MAX_CUSTOM_LOOKS,
    HOVER_EFFECTS,
    HOVER_TARGETS,
    HOVER_NUMBERS,
    HOVER_SELECTORS,
    BUTTON_STYLES,
    INPUT_STYLES,
    ALL_PARTS,
    RAW_LOOKS,
    BUILT_IN_LOOK_IDS,
    defaultHover,
    validateHover,
    effectiveHover,
    defaultChrome,
    validateChrome,
    validateLook,
    validateCustomLooks,
    applyLook,
    captureLook,
    lookFile,
    parseLookFile,
    cleanName,
    cleanId,
  };
});
