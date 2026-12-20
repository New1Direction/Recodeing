"use strict";

// Material renderer: the one place a validated material becomes something on screen.
//
// `render(state)` takes a whole validated state (see material-schema.js) and applies it: it adds
// two layers to each host surface, sets CSS custom properties on it, switches readability
// protection and layout attributes on the root, and keeps the "ambient" tint following the
// scene. Components never style themselves for a material; they are only told to host one.
//
// Every value written here comes from a validated material: clamped numbers and #rrggbb colours.
// The only strings built are filter lists and two tiny generated textures.
//
// Limits: bending the background needs a browser that accepts an SVG filter in
// `backdrop-filter` (Chromium does; Safari and Firefox fall back to plain blur). Without
// `backdrop-filter` at all, a material that relied on blur is given more fill so text stays
// readable. Ambient tint cannot read a sandboxed page wallpaper and uses the theme accent then.

(() => {
  const schema = globalThis.RecodeMaterialSchema;
  if (!schema) return;

  const HOSTS = {
    conversation: ".timeline-frame, .bots-chat",
    composer: "#composer, .bots-composer",
    sidebar: ".rail",
    topbar: ".topbar",
    botList: ".bots-list",
    inspector: ".inspector, .bots-side",
  };
  // Surfaces made of many small pieces take a simpler material through root variables.
  const SIMPLE = { userMessage: "mu", code: "mc", popover: "mp" };
  const SVG_NS = "http://www.w3.org/2000/svg";
  const AMBIENT_INTERVAL_MS = 3000;
  const FALLBACK_FILL = 72; // percent, when blur is unavailable
  const TONE_MIN_OPACITY = 55; // percent of fill above which the surface sets the text contrast
  const LIGHT_SURFACE = 0.55;
  const DARK_SURFACE = 0.25;
  const BAYER_4 = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
  // The composer is where text is typed. When it follows a see-through "All areas" material it
  // keeps at least this much fill and blur, so what is typed stays readable on any wallpaper.
  const INPUT_MIN_OPACITY = 70;
  const INPUT_MIN_BLUR = 12;

  const supports = {
    backdrop: CSS.supports("backdrop-filter", "blur(2px)") || CSS.supports("-webkit-backdrop-filter", "blur(2px)"),
    // Only Chromium takes an SVG filter here. Asking CSS.supports is not enough (it parses the
    // url() everywhere), so the engine is checked as well.
    refraction: CSS.supports("backdrop-filter", "url(#x)") && Boolean(globalThis.chrome),
  };
  const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  // ---- generated textures --------------------------------------------------------------------

  const svgUrl = (markup) => `url("data:image/svg+xml,${encodeURIComponent(markup)}")`;
  const grainCache = new Map();
  const ditherCache = new Map();

  /** Fine film grain: fractal noise at the given strength (0..1), cached by quantized alpha. */
  function grainImage(strength) {
    if (strength <= 0) return "none";
    const alpha = (strength * 0.5).toFixed(3);
    let cached = grainCache.get(alpha);
    if (!cached) {
      cached = svgUrl(
        `<svg xmlns="${SVG_NS}" width="180" height="180"><filter id="n"><feTurbulence type="fractalNoise" baseFrequency="0.9" numOctaves="2" stitchTiles="stitch"/><feColorMatrix values="0 0 0 0 1  0 0 0 0 1  0 0 0 0 1  0 0 0 ${alpha} 0"/></filter><rect width="180" height="180" filter="url(#n)"/></svg>`,
      );
      grainCache.set(alpha, cached);
    }
    return cached;
  }

  /** Ordered dither: a 4x4 Bayer matrix drawn as pixels, cached by quantized strength. */
  function ditherImage(strength) {
    if (strength <= 0) return "none";
    const key = strength.toFixed(3);
    let cached = ditherCache.get(key);
    if (!cached) {
      const cells = BAYER_4.map((threshold, index) => {
        const alpha = ((1 - threshold / 15) * strength * 0.5).toFixed(3);
        const light = threshold > 7;
        return `<rect x="${index % 4}" y="${Math.floor(index / 4)}" width="1" height="1" fill="${light ? "#fff" : "#000"}" fill-opacity="${alpha}"/>`;
      }).join("");
      cached = svgUrl(`<svg xmlns="${SVG_NS}" width="8" height="8" viewBox="0 0 4 4" shape-rendering="crispEdges">${cells}</svg>`);
      ditherCache.set(key, cached);
    }
    return cached;
  }

  // ---- refraction filters ---------------------------------------------------------------------

  let filterRoot = null;
  const filters = new Map();

  /** One displacement filter per surface, so each can bend the background by its own amount. */
  function refractionFilter(surface, strength) {
    if (!filterRoot) {
      filterRoot = document.createElementNS(SVG_NS, "svg");
      filterRoot.setAttribute("aria-hidden", "true");
      filterRoot.setAttribute("width", "0");
      filterRoot.setAttribute("height", "0");
      filterRoot.style.position = "absolute";
      document.body.append(filterRoot);
    }
    let entry = filters.get(surface);
    if (!entry) {
      const filter = document.createElementNS(SVG_NS, "filter");
      filter.id = `mat-refract-${surface}`;
      filter.setAttribute("color-interpolation-filters", "sRGB");
      // Without an explicit region the filter reads outside the surface and washes it out.
      for (const [name, value] of [["x", "0"], ["y", "0"], ["width", "100%"], ["height", "100%"]]) filter.setAttribute(name, value);
      const noise = document.createElementNS(SVG_NS, "feTurbulence");
      noise.setAttribute("type", "fractalNoise");
      noise.setAttribute("baseFrequency", "0.006 0.011");
      noise.setAttribute("numOctaves", "2");
      noise.setAttribute("seed", String(3 + filters.size * 7));
      noise.setAttribute("result", "waves");
      const displace = document.createElementNS(SVG_NS, "feDisplacementMap");
      displace.setAttribute("in", "SourceGraphic");
      displace.setAttribute("in2", "waves");
      displace.setAttribute("xChannelSelector", "R");
      displace.setAttribute("yChannelSelector", "G");
      filter.append(noise, displace);
      filterRoot.append(filter);
      entry = { id: filter.id, displace };
      filters.set(surface, entry);
    }
    entry.displace.setAttribute("scale", String(Math.round(strength * 70)));
    return entry.id;
  }

  // ---- mapping a material to properties -------------------------------------------------------

  function backdropFilter(material, surface, effects) {
    const liveWp = typeof document !== "undefined" && document.documentElement?.dataset?.wallpaperActive === "true";
    const parts = [];
    if (!liveWp && effects && supports.refraction && material.refraction > 0) {
      parts.push(`url(#${refractionFilter(surface, material.refraction / 100)})`);
    }
    const blurPx = liveWp && material.blur > 0 ? Math.min(material.blur, 10) : material.blur;
    if (blurPx > 0) parts.push(`blur(${blurPx}px)`);
    if (!liveWp) {
      if (material.saturation !== 100) parts.push(`saturate(${material.saturation}%)`);
      if (material.brightness !== 100) parts.push(`brightness(${material.brightness}%)`);
      if (material.contrast !== 100) parts.push(`contrast(${material.contrast}%)`);
    }
    return parts.length ? parts.join(" ") : "none";
  }

  /** Fill actually used: more when blur is unavailable and the material depended on it. */
  function effectiveOpacity(material, canBlur = supports.backdrop) {
    const reliesOnBlur = material.blur >= 10 && material.opacity > 0 && material.opacity < FALLBACK_FILL;
    return !canBlur && reliesOnBlur ? FALLBACK_FILL : material.opacity;
  }

  /**
   * A surface's material as drawn where blur is unavailable: inside a frame on another origin,
   * such as the Pressings gallery, which cannot blur the page behind it. Null when the theme
   * draws that surface.
   */
  function flat(surface, state = current) {
    const entry = state && resolve(state, surface);
    if (!entry) return null;
    const { material } = entry;
    return {
      tint: material.tint,
      tintPct: material.tintStrength,
      opacityPct: effectiveOpacity(material, false),
      borderColor: material.borderColor,
      borderPct: material.borderOpacity,
      radius: material.radius,
    };
  }

  function properties(material, surface, effects, tintOverride) {
    const animate = effects && !reducedMotion() && material.speed > 0 && material.iridescence > 0;
    return {
      "--m-tint": tintOverride || material.tint,
      "--m-tint-pct": `${material.tintStrength}%`,
      "--m-opacity-pct": `${effectiveOpacity(material)}%`,
      "--m-backdrop": backdropFilter(material, surface, effects),
      "--m-radius": `${material.radius}px`,
      "--m-border-width": `${material.borderWidth}px`,
      "--m-border-color": material.borderColor,
      "--m-border-pct": `${material.borderOpacity}%`,
      "--m-shadow-alpha": (material.shadow / 100) * 0.6,
      "--m-shadow-soft": `${material.shadowSoftness}px`,
      "--m-outer-glow": material.outerGlow / 100,
      "--m-inner-glow": material.innerGlow / 100,
      "--m-specular": material.specular / 100,
      "--m-rim": material.rim / 100,
      "--m-iridescence": material.iridescence / 100,
      "--m-aberration": material.aberration / 100,
      "--m-grain-image": effects ? grainImage(material.grain / 100) : "none",
      "--m-dither-image": effects ? ditherImage(material.dither / 100) : "none",
      // Faster motion means a shorter cycle: 100% is 8 s, 1% about two minutes.
      "--m-anim-duration": `${Math.round(8 + (100 - material.speed) * 1.1)}s`,
      "--m-anim-state": animate ? "running" : "paused",
    };
  }

  const hexToRgb = (hex) => [1, 3, 5].map((start) => parseInt(hex.slice(start, start + 2), 16) / 255);
  const luminance = ([red, green, blue]) => 0.2126 * red + 0.7152 * green + 0.0722 * blue;

  function themeColor(name, fallback) {
    const value = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
    return /^#[0-9a-f]{6}$/i.test(value) ? value : fallback;
  }

  /**
   * Whether text on this surface should be dark, light, or left to the theme.
   * Only a surface solid enough to decide the contrast by itself gets a say.
   */
  function surfaceTone(material, tint) {
    if (effectiveOpacity(material) < TONE_MIN_OPACITY) return "";
    const base = hexToRgb(themeColor("--panel", "#14151c"));
    const mixed = hexToRgb(tint || material.tint).map((channel, index) => base[index] + (channel - base[index]) * (material.tintStrength / 100));
    const surface = luminance(mixed);
    const themeIsDark = luminance(hexToRgb(themeColor("--bg", "#0b0c10"))) < 0.5;
    if (surface > LIGHT_SURFACE && themeIsDark) return "light";
    if (surface < DARK_SURFACE && !themeIsDark) return "dark";
    return "";
  }

  function ensureLayers(host) {
    if (host.querySelector(":scope > .mat-back")) return;
    // A host that is already fixed, sticky or absolute keeps that; only a plain one is made
    // a positioning context for the layers.
    if (getComputedStyle(host).position !== "static") host.classList.add("mat-positioned");
    const back = document.createElement("span");
    back.className = "mat-layer mat-back";
    const front = document.createElement("span");
    front.className = "mat-layer mat-front";
    for (const layer of [back, front]) layer.setAttribute("aria-hidden", "true");
    host.prepend(back, front);
  }

  function applyToHost(host, material, surface, effects, tintOverride) {
    ensureLayers(host);
    host.classList.add("mat-host");
    for (const [name, value] of Object.entries(properties(material, surface, effects, tintOverride))) {
      host.style.setProperty(name, String(value));
    }
    // A pale surface on a dark theme (paper, say) needs dark text, and the reverse.
    host.dataset.matTone = surfaceTone(material, tintOverride);
  }

  function clearHost(host) {
    host.classList.remove("mat-host");
    delete host.dataset.matTone;
  }

  /** Apply a material to any element. Used by the Studio's preview chips as well. */
  function paint(element, material, options = {}) {
    applyToHost(element, schema.validateMaterial(material), options.surface || "preview", options.effects !== false, options.tint);
  }

  function applySimple(prefix, attribute, entry, effects) {
    const root = document.documentElement;
    if (!entry) {
      root.removeAttribute(attribute);
      return;
    }
    const material = entry.material;
    root.setAttribute(attribute, "on");
    const set = (name, value) => root.style.setProperty(`--${prefix}-${name}`, String(value));
    set("tint", material.tint);
    set("tint-pct", `${material.tintStrength}%`);
    set("opacity-pct", `${effectiveOpacity(material)}%`);
    set("backdrop", backdropFilter({ ...material, refraction: 0 }, prefix, effects));
    set("border-width", `${material.borderWidth}px`);
    set("border-color", material.borderColor);
    set("border-pct", `${material.borderOpacity}%`);
    set("radius", `${material.radius}px`);
  }

  // ---- state ----------------------------------------------------------------------------------

  /** The material a surface shows: its own override, or "All areas". Null means the theme. */
  function resolve(state, surface) {
    const entry = schema.resolveSurface(state, surface);
    if (!entry || surface !== "composer" || state.surfaces.composer.override) return entry;
    const { material } = entry;
    if (material.opacity >= INPUT_MIN_OPACITY) return entry;
    return { ...entry, material: { ...material, opacity: INPUT_MIN_OPACITY, blur: Math.max(material.blur, INPUT_MIN_BLUR) } };
  }

  /** Text needs help when the panel behind it is nearly absent and does not blur much. */
  function needsProtection(state) {
    if (state.readability === "always") return true;
    if (state.readability === "off") return false;
    const entry = resolve(state, "conversation");
    if (!entry) return false;
    const { opacity, blur } = entry.material;
    return opacity < 15 || (opacity < 40 && blur < 12);
  }

  let current = schema.defaultState();
  let ambientTimer = 0;
  let ambientColor = null;

  // ---- ambient tint: take the surface's colour from the scene behind it ----------------------

  const toHex = (value) => Math.round(Math.min(255, Math.max(0, value))).toString(16).padStart(2, "0");

  function themeAccent() {
    const value = getComputedStyle(document.documentElement).getPropertyValue("--mint").trim();
    return /^#[0-9a-f]{6}$/i.test(value) ? value : "#4ade80";
  }

  let sceneProbe = null;
  let sceneProbeCtx = null;

  /** Average colour of whatever the wallpaper layer shows, or null when it cannot be read. */
  function sampleScene() {
    // A wallpaper engine may offer its own sampler (it can read its WebGL frame reliably).
    const offered = globalThis.RecodeWallpaper?.sampleColor?.();
    if (typeof offered === "string" && /^#[0-9a-f]{6}$/i.test(offered)) return offered;
    const source = document.querySelector(".wallpaper-media > .is-shown");
    if (!source || source.tagName === "IFRAME") return null;
    try {
      if (!sceneProbe) {
        sceneProbe = document.createElement("canvas");
        sceneProbe.width = sceneProbe.height = 8;
        sceneProbeCtx = sceneProbe.getContext("2d", { willReadFrequently: true });
      }
      if (!sceneProbeCtx) return null;
      sceneProbeCtx.drawImage(source, 0, 0, 8, 8);
      const data = sceneProbeCtx.getImageData(0, 0, 8, 8).data;
      let red = 0;
      let green = 0;
      let blue = 0;
      for (let index = 0; index < data.length; index += 4) {
        red += data[index];
        green += data[index + 1];
        blue += data[index + 2];
      }
      const count = data.length / 4;
      // A WebGL canvas read outside its frame comes back empty: treat black as "unknown".
      if (red + green + blue < count * 6) return null;
      return `#${toHex(red / count)}${toHex(green / count)}${toHex(blue / count)}`;
    } catch {
      return null; // a cross-origin or protected source
    }
  }

  function usesAmbient(state) {
    return Object.keys(HOSTS).some((surface) => resolve(state, surface)?.material.ambient);
  }

  function colorClose(a, b) {
    if (!a || !b || a.length !== 7 || b.length !== 7) return a === b;
    const dr = Math.abs(parseInt(a.slice(1, 3), 16) - parseInt(b.slice(1, 3), 16));
    const dg = Math.abs(parseInt(a.slice(3, 5), 16) - parseInt(b.slice(3, 5), 16));
    const db = Math.abs(parseInt(a.slice(5, 7), 16) - parseInt(b.slice(5, 7), 16));
    return dr + dg + db < 12;
  }

  function ambientTick() {
    const sampled = sampleScene() || themeAccent();
    if (colorClose(sampled, ambientColor)) return;
    ambientColor = sampled;
    applyHosts(current);
  }

  function syncAmbient(state) {
    const idle = document.documentElement?.dataset?.windowIdle === "true";
    const wanted = usesAmbient(state) && !document.hidden && !idle;
    if (wanted && !ambientTimer) {
      ambientTimer = window.setInterval(ambientTick, AMBIENT_INTERVAL_MS);
      ambientTick();
    } else if (!wanted && ambientTimer) {
      window.clearInterval(ambientTimer);
      ambientTimer = 0;
    }
  }

  // ---- render ---------------------------------------------------------------------------------

  function applyHosts(state) {
    for (const [surface, selector] of Object.entries(HOSTS)) {
      const entry = resolve(state, surface);
      for (const host of document.querySelectorAll(selector)) {
        if (!entry) clearHost(host);
        else applyToHost(host, entry.material, surface, state.effects, entry.material.ambient ? ambientColor : null);
      }
    }
  }

  function render(state) {
    current = state;
    const root = document.documentElement;
    applyHosts(state);
    applySimple(SIMPLE.userMessage, "data-mat-usermessage", resolve(state, "userMessage"), state.effects);
    applySimple(SIMPLE.code, "data-mat-code", resolve(state, "code"), state.effects);
    applySimple(SIMPLE.popover, "data-mat-popover", resolve(state, "popover"), state.effects);
    root.dataset.matProtect = needsProtection(state) ? "on" : "off";
    const layout = state.layout;
    const layoutChanged = layout.mode !== "default" || layout.width !== schema.LAYOUT_WIDTH[2];
    if (layoutChanged) root.dataset.matLayout = layout.mode;
    else delete root.dataset.matLayout;
    root.style.setProperty("--mat-width", `${layout.width}px`);
    root.dataset.matCompact = layout.compact ? "on" : "off";
    root.dataset.matJoined = layout.joined ? "on" : "off";
    syncAmbient(state);
    // Buttons, colours and hover are drawn by appearance-render.js from the same state.
    globalThis.RecodeAppearance?.render(state);
    globalThis.RecodeSnow?.render(state);
    // Your saved styles from Pick and Set go on the rules they name.
    globalThis.RecodePick?.render(state);
  }

  /** Paint hosts that were added to the page after the last render (the Bots view, say). */
  function refresh() {
    applyHosts(current);
  }

  document.addEventListener("visibilitychange", () => syncAmbient(current));
  window.addEventListener("focus", () => syncAmbient(current));
  window.addEventListener("blur", () => syncAmbient(current));
  window.addEventListener("recode:wallpaper-change", () => applyHosts(current));
  window.matchMedia("(prefers-reduced-motion: reduce)").addEventListener("change", () => render(current));

  globalThis.RecodeMaterial = { render, refresh, paint, flat, supports, needsProtection, resolve, sampleScene, HOSTS };
})();

// ---- One surface for the sidebar and the top bar -------------------------------------------
// With materials on, the sidebar and the top bar were two rounded panes that met at a notch.
// Here they are painted as one L-shaped pane with a curved inner corner. The pane takes the
// sidebar's material; the two hosts drop their own layers.
(() => {
  const SVG_NS = "http://www.w3.org/2000/svg";
  const MIN_WIDTH_PX = 781;
  const INNER_CORNER_PX = 22;
  const COPIED = [
    "--m-tint",
    "--m-tint-pct",
    "--m-opacity-pct",
    "--m-backdrop",
    "--m-border-width",
    "--m-border-color",
    "--m-border-pct",
    "--m-radius",
    "--m-specular",
    "--m-rim",
    "--m-iridescence",
    "--m-aberration",
    "--m-dither-image",
    "--m-grain-image",
    "--m-anim-duration",
    "--m-anim-state",
  ];

  let shell = null;
  let fillRail = null;
  let fillBar = null;
  let front = null;
  let rimPath = null;
  let scheduled = false;
  let lastMergeSig = "";

  const build = (host) => {
    shell = document.createElement("div");
    shell.className = "shell-merge";
    shell.setAttribute("aria-hidden", "true");
    fillRail = document.createElement("div");
    fillRail.className = "shell-merge-fill shell-merge-fill-rail";
    fillBar = document.createElement("div");
    fillBar.className = "shell-merge-fill shell-merge-fill-bar";
    const rim = document.createElementNS(SVG_NS, "svg");
    rim.setAttribute("class", "shell-merge-rim");
    rimPath = document.createElementNS(SVG_NS, "path");
    rim.append(rimPath);
    // The same highlight layer the panes use, once across the joined shape, so it has no seam.
    front = document.createElement("div");
    front.className = "mat-front shell-merge-front";
    shell.append(fillRail, fillBar, front, rim);
    host.prepend(shell);
  };

  // The outline of the two panes joined, clockwise from the top-left corner.
  const outline = (rail, bar, radius) => {
    const inset = 0.5;
    const left = rail.left + inset;
    const top = Math.min(rail.top, bar.top) + inset;
    const right = bar.right - inset;
    const barBottom = bar.bottom - inset;
    const railRight = rail.right - inset;
    const bottom = rail.bottom - inset;
    const r = Math.max(0, Math.min(radius, (railRight - left) / 2, (barBottom - top) / 2));
    const f = Math.max(0, Math.min(INNER_CORNER_PX, right - railRight - r, bottom - barBottom - r));
    return [
      `M${left + r} ${top}`,
      `H${right - r}`,
      `A${r} ${r} 0 0 1 ${right} ${top + r}`,
      `V${barBottom - r}`,
      `A${r} ${r} 0 0 1 ${right - r} ${barBottom}`,
      `H${railRight + f}`,
      `A${f} ${f} 0 0 0 ${railRight} ${barBottom + f}`,
      `V${bottom - r}`,
      `A${r} ${r} 0 0 1 ${railRight - r} ${bottom}`,
      `H${left + r}`,
      `A${r} ${r} 0 0 1 ${left} ${bottom - r}`,
      `V${top + r}`,
      `A${r} ${r} 0 0 1 ${left + r} ${top}`,
      "Z",
    ].join(" ");
  };

  const update = () => {
    scheduled = false;
    const host = document.querySelector(".app-shell");
    const rail = host?.querySelector(":scope > .rail");
    const bar = host?.querySelector(".main > .topbar");
    if (!host || !rail || !bar) return;
    const railBox = rail.getBoundingClientRect();
    const barBox = bar.getBoundingClientRect();
    const isJoinable =
      document.documentElement.dataset.matJoined !== "off" &&
      window.innerWidth >= MIN_WIDTH_PX &&
      rail.classList.contains("mat-host") &&
      bar.classList.contains("mat-host") &&
      railBox.width > 0 &&
      barBox.width > 0 &&
      barBox.left >= railBox.right - 1;
    rail.classList.toggle("shell-merged", isJoinable);
    bar.classList.toggle("shell-merged", isJoinable);
    if (!isJoinable) {
      if (shell) shell.hidden = true;
      lastMergeSig = "";
      return;
    }
    if (!shell) build(host);
    shell.hidden = false;
    const hostBox = host.getBoundingClientRect();
    const shift = (box) => ({
      left: box.left - hostBox.left,
      top: box.top - hostBox.top,
      right: box.right - hostBox.left,
      bottom: box.bottom - hostBox.top,
    });
    const rBox = shift(railBox);
    const bBox = shift(barBox);
    let computed = null;
    const readProp = (name) => {
      const inline = rail.style.getPropertyValue(name);
      if (inline) return inline;
      if (!computed) computed = getComputedStyle(rail);
      return computed.getPropertyValue(name);
    };
    const vals = COPIED.map(readProp);
    const sig = `${Math.round(rBox.left * 2)},${Math.round(rBox.top * 2)},${Math.round(rBox.right * 2)},${Math.round(rBox.bottom * 2)},${Math.round(bBox.left * 2)},${Math.round(bBox.top * 2)},${Math.round(bBox.right * 2)},${Math.round(bBox.bottom * 2)}|${vals.join("|")}`;
    if (sig === lastMergeSig) return;
    lastMergeSig = sig;
    for (let i = 0; i < COPIED.length; i += 1) shell.style.setProperty(COPIED[i], vals[i]);
    const radius = Number.parseFloat(readProp("--m-radius")) || 0;
    const path = outline(rBox, bBox, radius);
    const rW = Math.max(0, rBox.right - rBox.left);
    const rH = Math.max(0, rBox.bottom - rBox.top);
    const barLeft = Math.max(bBox.left, rBox.right);
    const bW = Math.max(0, bBox.right - barLeft);
    const bH = Math.max(0, bBox.bottom - bBox.top);
    Object.assign(fillRail.style, {
      left: `${rBox.left}px`,
      top: `${rBox.top}px`,
      width: `${rW}px`,
      height: `${rH}px`,
      borderRadius: `${radius}px 0 ${radius}px ${radius}px`,
    });
    Object.assign(fillBar.style, {
      left: `${barLeft}px`,
      top: `${bBox.top}px`,
      width: `${bW}px`,
      height: `${bH}px`,
      borderRadius: `0 ${radius}px ${radius}px 0`,
    });
    front.style.clipPath = `path("${path}")`;
    rimPath.setAttribute("d", path);
  };

  const schedule = () => {
    if (scheduled) return;
    scheduled = true;
    requestAnimationFrame(update);
  };

  const start = () => {
    const host = document.querySelector(".app-shell");
    const rail = host?.querySelector(":scope > .rail");
    const bar = host?.querySelector(".main > .topbar");
    if (!host || !rail || !bar) return;
    const sizes = new ResizeObserver(schedule);
    for (const node of [host, rail, bar]) sizes.observe(node);
    const changes = new MutationObserver(schedule);
    for (const node of [host, rail, bar]) {
      changes.observe(node, { attributes: true, attributeFilter: ["class", "style"] });
    }
    // The switch in Material Studio.
    changes.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-mat-joined"],
    });
    window.addEventListener("resize", schedule);
    schedule();
  };

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
})();
