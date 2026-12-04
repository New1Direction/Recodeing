"use strict";

// Appearance renderer: button styles, colours and hover, drawn from the same validated state as
// the materials. material-render.js calls `render(state)` after it paints the surfaces.
//
// Everything here becomes data attributes and custom properties on the page: the drawing of
// each button style and hover effect is in appearance.css and hover.css. The only values
// written are fixed words, #rrggbb colours (as channels) and numbers.
//
// Hover stays idle without interaction: no timers run, and the pointer is followed only while
// it is over an element whose effect needs the pointer's position (Glass spotlight, and Edge
// light or Glass spotlight on window frames), one update per animation frame at most.
//
// Limits: the text tint applies only on a dark theme, read when the appearance is rendered, so
// switching to a light theme afterwards keeps the tint until the next change. Accent colours
// written by a theme straight into an element's style are not changed.

(() => {
  const appearance = globalThis.RecodeAppearanceSchema;
  if (!appearance) return;

  const WEIGHTS = { quiet: "q", edge: "e", spotlight: "s", lift: "l", inset: "i", sheen: "w" };
  const BUTTON_TARGETS = ["nav", "toolbar", "tabs", "rows"];
  const DARK_THEME_LUMINANCE = 0.5;
  const ACCENT_SOFT_ALPHA = 0.12;
  const ACCENT_BORDER_ALPHA = 0.36;
  // Intensity 60 (the default) is the effects as drawn; 100 is two thirds stronger.
  const INTENSITY_REFERENCE = 60;
  // Speed 0..100 maps to 360..60 ms.
  const SLOWEST_MS = 360;
  const MS_PER_SPEED_STEP = 3;
  const BODY_PROPERTIES = ["--mint", "--mint-soft", "--mint-border", "--mint-ink", "--text", "--muted", "--dim"];

  const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const rgbOf = (hex) => [1, 3, 5].map((start) => parseInt(hex.slice(start, start + 2), 16));
  const luminance = (hex) => {
    const [red, green, blue] = rgbOf(hex).map((channel) => channel / 255);
    return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
  };
  const rgba = (hex, alpha) => `rgba(${rgbOf(hex).join(", ")}, ${alpha})`;

  function themeIsDark() {
    const value = getComputedStyle(document.documentElement).getPropertyValue("--bg").trim();
    return !/^#[0-9a-f]{6}$/i.test(value) || luminance(value) < DARK_THEME_LUMINANCE;
  }

  function setData(element, name, value) {
    if (value) element.dataset[name] = value;
    else delete element.dataset[name];
  }

  // ---- colours and button styles --------------------------------------------------------------

  /**
   * Accent and text tint are set on <body>, below the theme's own values on <html>, so a theme
   * change cannot overwrite them and removing them gives the theme back.
   */
  function applyColours(chrome) {
    const body = document.body;
    for (const name of BODY_PROPERTIES) body.style.removeProperty(name);
    if (chrome.accent) {
      body.style.setProperty("--mint", chrome.accent);
      body.style.setProperty("--mint-soft", rgba(chrome.accent, ACCENT_SOFT_ALPHA));
      body.style.setProperty("--mint-border", rgba(chrome.accent, ACCENT_BORDER_ALPHA));
      body.style.setProperty("--mint-ink", luminance(chrome.accent) > 0.45 ? "#07120c" : "#f4fff8");
    }
    if (chrome.ink && themeIsDark()) {
      body.style.setProperty("--text", chrome.ink);
      body.style.setProperty("--muted", `color-mix(in srgb, ${chrome.ink} 64%, var(--bg))`);
      body.style.setProperty("--dim", `color-mix(in srgb, ${chrome.ink} 42%, var(--bg))`);
    }
    const glow = chrome.glow || "#ffffff";
    document.documentElement.style.setProperty("--hv-glow-rgb", rgbOf(glow).join(" "));
  }

  function applyButtons(chrome) {
    const root = document.documentElement;
    setData(root, "apNav", chrome.nav === "theme" ? "" : chrome.nav);
    setData(root, "apToolbar", chrome.toolbar === "theme" ? "" : chrome.toolbar);
    setData(root, "apInput", chrome.input === "theme" ? "" : chrome.input);
  }

  // ---- hover ----------------------------------------------------------------------------------

  let effects = null; // effective effect per target, or null while hover is the theme's own
  let tracking = false;
  let previewing = false; // the Appearance panel is open, so its sample buttons need the pointer

  /** One weight per effect per target: 1 for the chosen effect, 0 for the rest. */
  function applyHover(hover) {
    const root = document.documentElement;
    if (!hover.enabled) {
      effects = null;
      delete root.dataset.hv;
      delete root.dataset.hvOff;
      syncTracking();
      return;
    }
    effects = appearance.effectiveHover(hover, { reducedMotion: reducedMotion() });
    root.dataset.hv = "on";
    const off = [];
    for (const [target, effect] of Object.entries(effects)) {
      for (const [name, letter] of Object.entries(WEIGHTS)) {
        root.style.setProperty(`--hv-${target}-${letter}`, effect === name ? "1" : "0");
      }
      const sheen = target === "frames" ? "hv-frame-sheen" : "hv-sheen";
      root.style.setProperty(`--hv-${target}-anim`, effect === "sheen" ? sheen : "none");
      if (effect === "off") off.push(target);
    }
    setData(root, "hvOff", off.join(" "));
    root.style.setProperty("--hv-k", String(hover.intensity / INTENSITY_REFERENCE));
    root.style.setProperty("--hv-dur", `${Math.round(SLOWEST_MS - hover.speed * MS_PER_SPEED_STEP)}ms`);
    syncTracking();
  }

  // ---- window frames: decorative layers, added the first time the pointer comes in ------------

  const frameSelector = () => Object.values(globalThis.RecodeMaterial?.HOSTS || {}).join(", ");

  function ensureFrameLayers(host) {
    if (host.querySelector(":scope > .hv-frame-rim")) return;
    if (getComputedStyle(host).position === "static") host.classList.add("hv-frame-relative");
    host.classList.add("hv-frame-host");
    const glow = document.createElement("span");
    glow.className = "hv-frame-glow";
    const rim = document.createElement("span");
    rim.className = "hv-frame-rim";
    for (const layer of [glow, rim]) layer.setAttribute("aria-hidden", "true");
    host.append(glow, rim);
  }

  // ---- following the pointer -----------------------------------------------------------------

  let pointer = null;
  let followed = [];
  let frame = 0;

  /** Selector for the elements that need the pointer's position right now. */
  function spotlightSelector() {
    const parts = effects
      ? BUTTON_TARGETS.filter((target) => effects[target] === "spotlight").flatMap((target) => appearance.HOVER_SELECTORS[target])
      : [];
    if (previewing) parts.push('.hv-demo[data-effect="spotlight"]', ".hv-demo.is-frame");
    return parts.join(", ");
  }

  const framesFollow = () => Boolean(effects) && (effects.frames === "edge" || effects.frames === "spotlight");

  function place() {
    frame = 0;
    if (!pointer) return;
    for (const element of followed) {
      const box = element.getBoundingClientRect();
      element.style.setProperty("--hv-x", `${Math.round(pointer.clientX - box.left)}px`);
      element.style.setProperty("--hv-y", `${Math.round(pointer.clientY - box.top)}px`);
    }
  }

  function release(elements) {
    for (const element of elements) {
      element.style.removeProperty("--hv-x");
      element.style.removeProperty("--hv-y");
    }
  }

  function onOver(event) {
    if (!(event.target instanceof Element)) return;
    const next = [];
    const selector = spotlightSelector();
    const button = selector ? event.target.closest(selector) : null;
    if (button) next.push(button);
    const frames = effects && effects.frames !== "off" ? frameSelector() : "";
    const host = frames ? event.target.closest(frames) : null;
    if (host) {
      ensureFrameLayers(host);
      if (framesFollow()) next.push(host);
    }
    release(followed.filter((element) => !next.includes(element)));
    followed = next;
  }

  function onMove(event) {
    pointer = event;
    if (followed.length && !frame) frame = requestAnimationFrame(place);
  }

  function onLeaveWindow() {
    release(followed);
    followed = [];
  }

  /** Listen only while hover is on or the panel's samples are showing. */
  function syncTracking() {
    const wanted = Boolean(effects) || previewing;
    if (wanted === tracking) return;
    tracking = wanted;
    const method = wanted ? "addEventListener" : "removeEventListener";
    document[method]("pointerover", onOver, { passive: true });
    document[method]("pointermove", onMove, { passive: true });
    document.documentElement[method]("pointerleave", onLeaveWindow, { passive: true });
    if (!wanted) onLeaveWindow();
  }

  // ---- render ---------------------------------------------------------------------------------

  let last = null;

  function render(state) {
    last = state;
    applyColours(state.chrome);
    applyButtons(state.chrome);
    applyHover(state.hover);
  }

  window.matchMedia("(prefers-reduced-motion: reduce)").addEventListener("change", () => {
    if (last) applyHover(last.hover);
  });

  /** The Appearance panel says when it is open, so its samples can follow the pointer. */
  function setPreviewing(on) {
    previewing = Boolean(on);
    syncTracking();
  }

  globalThis.RecodeAppearance = { render, setPreviewing };
})();
