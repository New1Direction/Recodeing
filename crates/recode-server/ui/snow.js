"use strict";

// Snow: flakes fall above the message box and settle in a pile on its top edge. The pile's
// height is how full the conversation's context is, from the same numbers as the context meter;
// when the context shrinks (a new or handed-off thread, say) the pile bursts and settles lower.
//
// Off unless the Snow switch in Appearance is on. Nothing here sends or stores anything; the
// switch is saved with the rest of the appearance.
//
// Limits: the pile is only as current as the last context reading, which arrives after each
// model reply. When the context size is not known the pile is not drawn, rather than drawn
// empty. Reduced motion stops the falling and the burst; the pile still shows the level.

(function (root, factory) {
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.RecodeSnow = api;
})(typeof globalThis !== "undefined" ? globalThis : this, () => {
  /** Tallest pile, in CSS pixels, when the context is full. */
  const MAX_PILE_PX = 18;
  /** A drop smaller than this many percentage points is noise, not a clear-out. */
  const DROP_POINTS = 2;

  /** The pile's height for a context percentage; null (unknown) draws no pile. */
  function pileHeight(percent, maxPx = MAX_PILE_PX) {
    if (typeof percent !== "number" || !Number.isFinite(percent)) return null;
    return (Math.min(100, Math.max(0, percent)) / 100) * maxPx;
  }

  /** True when the context went down enough to clear the pile with a burst. */
  function isClearOut(previous, next) {
    if (typeof previous !== "number" || typeof next !== "number") return false;
    return previous - next >= DROP_POINTS;
  }

  /** The words beside "hide snow": the reading the pile shows. */
  function label(percent) {
    return typeof percent === "number" && Number.isFinite(percent)
      ? `context ${Math.round(percent)}%`
      : "context unknown";
  }

  const api = { pileHeight, isClearOut, label, MAX_PILE_PX };
  if (typeof document === "undefined") return api;

  // ---- in the page -------------------------------------------------------------------------

  const FLAKES_PER_100PX = 7;
  const LAYER_HEIGHT_PX = 140;
  const RISE_PX_PER_SECOND = 6;
  const FALL_PX_PER_SECOND = 40;
  const BURST_MS = 1100;

  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  let enabled = false;
  let percent = null;
  let shownPile = null; // the height being drawn, easing towards the target
  let layer = null;
  let canvas = null;
  let meta = null;
  let flakes = [];
  let bursts = [];
  let frame = 0;
  let lastTime = 0;
  let size = { width: 0, height: 0, inset: 0, ratio: 1 };

  function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  /** Stable bumps along the pile, so its surface keeps its shape as it grows. */
  function surfaceAt(x, height) {
    if (!height) return 0;
    const wave = Math.sin(x / 23) * 0.18 + Math.sin(x / 9.5 + 1.7) * 0.1 + Math.sin(x / 51 + 0.4) * 0.14;
    return Math.max(0, height * (1 + wave));
  }

  function newFlake(anywhere) {
    return {
      x: Math.random() * size.width,
      y: anywhere ? Math.random() * size.height : -4 - Math.random() * 20,
      r: 0.8 + Math.random() * 1.7,
      vy: 14 + Math.random() * 22,
      sway: Math.random() * Math.PI * 2,
    };
  }

  function measure() {
    const composer = layer?.parentElement;
    if (!composer || !canvas) return;
    const ratio = Math.min(2, window.devicePixelRatio || 1);
    const width = composer.clientWidth;
    const radius = parseFloat(getComputedStyle(composer).borderTopLeftRadius) || 0;
    size = { width, height: LAYER_HEIGHT_PX, inset: Math.min(radius * 0.8, width / 4), ratio };
    canvas.width = Math.round(width * ratio);
    canvas.height = Math.round(LAYER_HEIGHT_PX * ratio);
    canvas.style.width = `${width}px`;
    canvas.style.height = `${LAYER_HEIGHT_PX}px`;
    const wanted = Math.round((width / 100) * FLAKES_PER_100PX);
    flakes = Array.from({ length: wanted }, (_, index) => flakes[index] || newFlake(true));
  }

  function burst(fromHeight) {
    if (reducedMotion.matches || !fromHeight) return;
    const count = Math.round((size.width / 12) * Math.min(1, fromHeight / 8));
    const born = performance.now();
    for (let index = 0; index < count; index++) {
      const x = size.inset + Math.random() * (size.width - size.inset * 2);
      bursts.push({
        x,
        y: size.height - surfaceAt(x, fromHeight) * Math.random(),
        vx: (Math.random() - 0.5) * 70,
        vy: -60 - Math.random() * 110,
        r: 0.8 + Math.random() * 1.8,
        born,
      });
    }
  }

  function drawPile(context, height) {
    if (!height || height < 0.3) return;
    const { width, inset } = size;
    const base = size.height;
    context.beginPath();
    context.moveTo(inset, base + 1);
    for (let x = inset; x <= width - inset; x += 3) {
      // Taper at the ends so the pile sits on the edge instead of ending in a wall.
      const edge = Math.min(1, (x - inset) / 14, (width - inset - x) / 14);
      context.lineTo(x, base - surfaceAt(x, height) * Math.max(0, edge));
    }
    context.lineTo(width - inset, base + 1);
    context.closePath();
    context.fillStyle = "rgba(236, 242, 250, 0.94)";
    context.shadowColor = "rgba(180, 205, 240, 0.35)";
    context.shadowBlur = 6;
    context.fill();
    context.shadowBlur = 0;
  }

  function step(now) {
    frame = 0;
    if (!enabled || !canvas) return;
    const seconds = Math.min(0.05, lastTime ? (now - lastTime) / 1000 : 0);
    lastTime = now;
    const target = pileHeight(percent);
    if (target === null) shownPile = null;
    else if (shownPile === null || reducedMotion.matches) shownPile = target;
    else if (shownPile < target) shownPile = Math.min(target, shownPile + RISE_PX_PER_SECOND * seconds);
    else shownPile = Math.max(target, shownPile - FALL_PX_PER_SECOND * seconds);

    const context = canvas.getContext("2d");
    if (!context) return;
    context.setTransform(size.ratio, 0, 0, size.ratio, 0, 0);
    context.clearRect(0, 0, size.width, size.height);
    if (!reducedMotion.matches) {
      context.fillStyle = "rgba(240, 245, 252, 0.82)";
      for (const flake of flakes) {
        flake.y += flake.vy * seconds;
        flake.sway += seconds * 1.3;
        const x = flake.x + Math.sin(flake.sway) * 6;
        if (flake.y >= size.height - surfaceAt(x, shownPile || 0)) Object.assign(flake, newFlake(false));
        context.beginPath();
        context.arc(x, flake.y, flake.r, 0, Math.PI * 2);
        context.fill();
      }
      bursts = bursts.filter((bit) => now - bit.born < BURST_MS);
      for (const bit of bursts) {
        bit.vy += 260 * seconds;
        bit.x += bit.vx * seconds;
        bit.y += bit.vy * seconds;
        context.fillStyle = `rgba(240, 245, 252, ${0.9 * (1 - (now - bit.born) / BURST_MS)})`;
        context.beginPath();
        context.arc(bit.x, bit.y, bit.r, 0, Math.PI * 2);
        context.fill();
      }
    }
    drawPile(context, shownPile);
    if (!reducedMotion.matches || bursts.length) schedule();
  }

  function schedule() {
    if (!frame && enabled && !document.hidden) frame = window.requestAnimationFrame(step);
  }

  function hideSnow() {
    const studio = globalThis.RecodeMaterialStudio?.current;
    if (!studio) {
      setEnabled(false);
      return;
    }
    studio.setState({ ...studio.getState(), snow: false });
  }

  function mount() {
    const composer = document.getElementById("composer");
    if (!composer) return false;
    layer = element("div", "snow-layer");
    layer.setAttribute("aria-hidden", "true");
    canvas = element("canvas");
    layer.append(canvas);
    meta = element("div", "snow-meta");
    const reading = element("span", "snow-reading", label(percent));
    const hide = element("button", "snow-hide", "hide snow ×");
    hide.type = "button";
    hide.title = "Turn snow off (Appearance > Material > Snow turns it back on)";
    hide.addEventListener("click", hideSnow);
    meta.append(reading, hide);
    composer.append(layer, meta);
    new ResizeObserver(() => {
      measure();
      schedule();
    }).observe(composer);
    measure();
    return true;
  }

  function setEnabled(on) {
    if (on === enabled) return;
    enabled = on;
    if (on && !layer && !mount()) {
      enabled = false;
      return;
    }
    if (!layer) return;
    layer.hidden = !on;
    meta.hidden = !on;
    document.documentElement.dataset.snow = on ? "on" : "off";
    lastTime = 0;
    if (on) {
      measure();
      schedule();
    } else if (frame) {
      window.cancelAnimationFrame(frame);
      frame = 0;
    }
  }

  /** The context meter's reading, as a percentage, or null when unknown. */
  function setContext(next) {
    const value = typeof next === "number" && Number.isFinite(next) ? next : null;
    if (isClearOut(percent, value)) burst(shownPile);
    percent = value;
    if (meta) meta.querySelector(".snow-reading").textContent = label(percent);
    schedule();
  }

  /** Called with every appearance state the page shows. */
  function render(state) {
    setEnabled(state?.snow === true);
  }

  document.addEventListener("visibilitychange", () => {
    lastTime = 0;
    schedule();
  });
  reducedMotion.addEventListener("change", () => {
    lastTime = 0;
    schedule();
  });

  return { ...api, render, setContext, setEnabled };
});
