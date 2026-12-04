"use strict";

// Appearance presets: one click sets the whole look of the dashboard at once, the colour theme,
// font, glass, buttons, hover and a live wallpaper, chosen to suit each other. They lead the
// Appearance menu; the separate controls sit under Customize.
//
// A card shows the preset's wallpaper drawn ahead of time in the preset's own colours (by
// scripts/build-wallpaper-stills.sh, so opening the menu draws nothing) under a small window in
// the preset's glass. Undo goes back one preset at a time to how things were before.
//
// Runs in the page (as `RecodeAppearancePresets`) and under Node for the tests.
//
// Limits: a preset names a built-in colour theme, look and scene, so a theme removed from the
// app leaves its presets refusing with a message. Undo lasts for this visit. A card's window is
// drawn with flat colour, without the glass's blur or texture.

(function (root, factory) {
  if (typeof module === "object" && module.exports) {
    module.exports = factory(require("./appearance-schema.js"), require("./material-schema.js"));
  } else {
    root.RecodeAppearancePresets = factory(root.RecodeAppearanceSchema, root.RecodeMaterialSchema);
  }
})(typeof globalThis !== "undefined" ? globalThis : this, (appearance, schema) => {
  const FONTS = ["clean-sans", "geometric", "editorial", "studio-mono"];
  const STILL_WIDTH = 384;
  const STILL_HEIGHT = 216;
  const UNDO_LIMIT = 12;
  const MINI_RADIUS_SCALE = 0.4;
  const MINI_MAX_RADIUS = 9;
  const MINI_MIN_FILL = 0.42; // a nearly clear glass still reads as a window in a small card
  const FALLBACK_ACCENT = "#a7f3d0";

  // Each preset: a colour theme (by id, from the app's built-in themes), a font, a look (by id,
  // from appearance-schema.js), the wallpaper scene with its dim and blur, and optional changes
  // to the look's materials so the glass suits the colours. `accent` stays the theme's unless set.
  const PRESETS = [
    {
      id: "midnight-rain",
      name: "Midnight Rain",
      hint: "City lights through wet glass",
      theme: "tokyo-night",
      font: "clean-sans",
      look: "smoked-chrome",
      wallpaper: { scene: "rain-glass", dim: 15, blur: 0 },
      glow: "#c9d8ff",
    },
    {
      id: "gold-seam",
      name: "Gold Seam",
      hint: "Black ceramic mended with gold",
      theme: "sunfield",
      font: "editorial",
      look: "soft-obsidian",
      wallpaper: { scene: "kintsugi", dim: 10, blur: 0 },
      glow: "#ffe7a3",
    },
    {
      id: "event-horizon",
      name: "Event Horizon",
      hint: "Light bent round a black hole",
      theme: "moon-keep",
      font: "geometric",
      look: "opal-os",
      wallpaper: { scene: "event-horizon", dim: 5, blur: 0 },
    },
    {
      id: "outrun",
      name: "Outrun",
      hint: "A neon grid at midnight",
      theme: "synthwave",
      font: "studio-mono",
      look: "memory-card",
      wallpaper: { scene: "lattice", dim: 10, blur: 0 },
      glow: "#ff9be6",
      patch: { all: { tint: "#1c0f38", borderColor: "#b18cff" }, conversation: { tint: "#150b2b", borderColor: "#b18cff" } },
    },
    {
      id: "northern-lights",
      name: "Northern Lights",
      hint: "Aurora behind frosted glass",
      theme: "nord-frost",
      font: "clean-sans",
      look: "frosted-aquarium",
      wallpaper: { scene: "aurora", dim: 10, blur: 0 },
    },
    {
      id: "koi-pond",
      name: "Koi Pond",
      hint: "Koi under lily pads",
      theme: "deep-reef",
      font: "editorial",
      look: "frosted-aquarium",
      wallpaper: { scene: "koi", dim: 20, blur: 0 },
    },
    {
      id: "amber-terminal",
      name: "Amber Terminal",
      hint: "A phosphor beam in amber",
      theme: "amber-crt",
      font: "studio-mono",
      look: "phosphor",
      option: true,
      wallpaper: { scene: "phosphor", dim: 0, blur: 0 },
      glow: "#ffcf66",
      patch: { all: { tint: "#100c06", borderColor: "#b8842c" }, conversation: { tint: "#100c06", borderColor: "#b8842c" } },
    },
    {
      id: "sumi-ink",
      name: "Sumi Ink",
      hint: "Ink rings on dark water",
      theme: "catppuccin-mocha",
      font: "editorial",
      look: "opal-os",
      wallpaper: { scene: "suminagashi", dim: 15, blur: 0 },
    },
    {
      id: "night-surf",
      name: "Night Surf",
      hint: "Glowing surf at midnight",
      theme: "low-orbit",
      font: "geometric",
      look: "memory-card",
      wallpaper: { scene: "sea-sparkle", dim: 10, blur: 0 },
    },
    {
      id: "forge",
      name: "Forge",
      hint: "Sparks rising over black ceramic",
      theme: "hermes-ares",
      font: "studio-mono",
      look: "soft-obsidian",
      wallpaper: { scene: "embers", dim: 10, blur: 0 },
      glow: "#ffb38a",
    },
    {
      id: "oil-slick",
      name: "Oil Slick",
      hint: "Rainbow film, smoked chrome",
      theme: "prism",
      font: "geometric",
      look: "smoked-chrome",
      wallpaper: { scene: "soap-film", dim: 30, blur: 0 },
    },
    {
      id: "one-bit-dusk",
      name: "1-Bit Dusk",
      hint: "A one-bit lake at sundown",
      theme: "gas-station",
      font: "studio-mono",
      look: "phosphor",
      wallpaper: { scene: "dither-dusk", dim: 25, blur: 0 },
    },
  ];
  for (const preset of PRESETS) Object.freeze(preset);
  Object.freeze(PRESETS);

  const clone = (value) => JSON.parse(JSON.stringify(value));

  /** The preset's look with its material changes applied, or null when the look is unknown. */
  function lookFor(preset) {
    const base = schema.findLook(preset.look);
    if (!base) return null;
    const look = clone(base);
    for (const [area, changes] of Object.entries(preset.patch || {})) {
      if (look.materials[area]) look.materials[area] = { ...look.materials[area], ...changes };
    }
    return look;
  }

  /** A new appearance state with the preset's look, accent and glow; `state` is not changed. */
  function materialsFor(state, preset) {
    const look = lookFor(preset);
    if (!look) return null;
    const next = appearance.applyLook(state, look, appearance.ALL_PARTS, { option: preset.option === true });
    // The theme's own accent and text: the wallpaper is drawn in the theme's colours too.
    next.chrome = { ...next.chrome, accent: null, ink: null, glow: preset.glow || next.chrome.glow };
    return next;
  }

  /** The wallpaper choice for the preset, keeping whether it reacts to the agent. */
  function selectionFor(preset, current) {
    const { scene, dim, blur } = preset.wallpaper;
    return { source: `builtin:${scene}`, dim, blur, reactive: !current || current.reactive !== false };
  }

  /** Whether the dashboard looks like the preset now: same theme, wallpaper and look. */
  function isInUse(preset, now) {
    return (
      now.themeId === preset.theme && now.wallpaperSource === `builtin:${preset.wallpaper.scene}` && now.lookId === preset.look
    );
  }

  /** What a preset's still was drawn from; a different key means the still is out of date. */
  function stillKey(preset, colors) {
    return [preset.wallpaper.scene, colors.bg, colors.accent, colors.secondary].map((part) => String(part).toLowerCase()).join("|");
  }

  /** `#rrggbb` as 0..1 channels, the form scenes take their colours in. */
  function channels(hex) {
    const value = parseInt(String(hex).slice(1), 16);
    return [((value >> 16) & 255) / 255, ((value >> 8) & 255) / 255, (value & 255) / 255];
  }

  function rgba(hex, alpha) {
    const [red, green, blue] = channels(hex).map((part) => Math.round(part * 255));
    return `rgba(${red}, ${green}, ${blue}, ${Math.min(1, Math.max(0, alpha)).toFixed(2)})`;
  }

  // ---- the panel ------------------------------------------------------------------------------

  function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  /** A small window in the preset's glass, over its wallpaper. */
  function miniWindow(look, accent) {
    const frame = look.materials.all;
    const content = look.materials.conversation || frame;
    const pane = element("span", "ap-preset-window");
    pane.setAttribute("aria-hidden", "true");
    const fill = (material) => rgba(material.tint, Math.max(MINI_MIN_FILL, material.opacity / 100));
    pane.style.setProperty("--pw-frame", fill(frame));
    pane.style.setProperty("--pw-content", fill(content));
    pane.style.setProperty("--pw-edge", rgba(frame.borderColor, frame.borderOpacity / 100 + 0.06));
    pane.style.setProperty("--pw-radius", `${Math.min(MINI_MAX_RADIUS, Math.round(frame.radius * MINI_RADIUS_SCALE))}px`);
    pane.style.setProperty("--pw-accent", accent);
    const side = element("span", "ap-preset-side");
    for (let index = 0; index < 3; index++) side.append(element("i", index === 0 ? "is-on" : ""));
    const main = element("span", "ap-preset-main");
    main.append(element("i", "ap-preset-line"), element("i", "ap-preset-line is-short"), element("i", "ap-preset-send"));
    pane.append(side, main);
    return pane;
  }

  function init(options) {
    const mount = document.getElementById("appearance-presets");
    const themes = options && options.themes;
    if (!mount || !themes) return null;
    const stills = globalThis.RecodePresetStills || {};
    const sceneStills = globalThis.RecodeWallpaperStills || {};
    const history = [];
    const cards = new Map();

    const head = element("div", "theme-pop-label");
    const undoButton = element("button", "button quiet btn-xs ap-presets-undo", "Undo");
    undoButton.type = "button";
    undoButton.disabled = true;
    head.append(element("span", "", "Presets"), undoButton);
    const grid = element("div", "ap-presets");
    grid.setAttribute("role", "group");
    grid.setAttribute("aria-label", "Appearance presets");
    const status = element("p", "ap-presets-status");
    status.setAttribute("aria-live", "polite");

    function say(message, tone) {
      status.textContent = message;
      status.dataset.tone = tone || "";
    }

    function now() {
      const studio = globalThis.RecodeMaterialStudio?.current;
      return {
        themeId: themes.current().id,
        wallpaperSource: globalThis.RecodeWallpaper?.currentSelection?.()?.source || "none",
        lookId: studio ? studio.getState().look?.id || null : null,
      };
    }

    function sync() {
      const live = now();
      for (const { preset, button, pane } of cards.values()) {
        const on = isInUse(preset, live);
        button.classList.toggle("active", on);
        button.setAttribute("aria-pressed", on ? "true" : "false");
        // The themes arrive after the panel is built, so the accent is filled in here.
        pane?.style.setProperty("--pw-accent", themes.colors(preset.theme)?.accent || FALLBACK_ACCENT);
      }
      undoButton.disabled = history.length === 0;
    }

    function card(preset) {
      const look = lookFor(preset);
      const button = element("button", "ap-preset");
      button.type = "button";
      button.dataset.preset = preset.id;
      const art = element("span", "ap-preset-art");
      const still = stills[preset.id]?.url || sceneStills[preset.wallpaper.scene];
      if (still) art.style.backgroundImage = `url("${still}")`;
      const shade = element("span", "ap-preset-shade");
      shade.style.opacity = String(preset.wallpaper.dim / 100);
      const pane = look ? miniWindow(look, FALLBACK_ACCENT) : null;
      art.append(shade);
      if (pane) art.append(pane);
      const text = element("span", "ap-preset-text");
      text.append(element("span", "ap-preset-name", preset.name), element("span", "ap-preset-hint", preset.hint));
      const badge = element("span", "ap-preset-badge", "In use");
      badge.setAttribute("aria-hidden", "true"); // the button's pressed state says it
      button.append(art, text, badge);
      button.addEventListener("click", () => void apply(preset));
      return { preset, button, pane };
    }

    function snapshot(studio) {
      return {
        theme: themes.current(),
        wallpaper: globalThis.RecodeWallpaper?.currentSelection?.() || null,
        materials: studio.getState(),
      };
    }

    async function apply(preset) {
      const studio = globalThis.RecodeMaterialStudio?.current;
      if (!studio) {
        say("The appearance is still loading. Try again in a moment.", "error");
        return;
      }
      await themes.ready();
      const next = materialsFor(studio.getState(), preset);
      if (!themes.has(preset.theme) || !next || !schema.validateState(next).ok) {
        say(`${preset.name} needs a theme or look this version does not have.`, "error");
        return;
      }
      const before = snapshot(studio);
      themes.set(preset.theme, preset.font);
      studio.setState(next);
      globalThis.RecodeWallpaper?.applySelection?.(selectionFor(preset, before.wallpaper));
      history.push(before);
      if (history.length > UNDO_LIMIT) history.shift();
      say(`Using ${preset.name}.`);
      sync();
    }

    function undo() {
      const studio = globalThis.RecodeMaterialStudio?.current;
      const before = history.pop();
      if (!studio || !before) return;
      themes.set(before.theme.id, before.theme.font);
      // Back in appearance only: looks and materials saved in the meantime stay saved.
      studio.setState(schema.withSavedFrom(before.materials, studio.getState()));
      if (before.wallpaper) globalThis.RecodeWallpaper?.applySelection?.(before.wallpaper);
      say("Back to how it was.");
      sync();
    }

    for (const preset of PRESETS) {
      const made = card(preset);
      cards.set(preset.id, made);
      grid.append(made.button);
    }
    undoButton.addEventListener("click", undo);
    mount.replaceChildren(head, grid, status);
    // Other controls change the appearance too: check which preset matches when the menu opens.
    document.getElementById("theme-trigger")?.addEventListener("click", () => window.setTimeout(sync));
    window.addEventListener("recode:wallpaper-change", sync);
    sync();
    return { sync, apply: (id) => apply(PRESETS.find((preset) => preset.id === id)) };
  }

  return { PRESETS, FONTS, STILL_WIDTH, STILL_HEIGHT, lookFor, materialsFor, selectionFor, isInUse, stillKey, channels, init };
});
