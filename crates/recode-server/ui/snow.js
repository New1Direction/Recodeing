"use strict";

// Snow: flakes fall above the message box and settle in a pile on its top edge. The pile's
// height is how full the conversation's context is, from the same numbers as the context meter;
// when the context shrinks (a new or handed-off thread, say) the pile bursts and settles lower.
//
// Turbo-optimized: cached 2D context, single batched path fill for all flakes, zero software
// shadowBlur, 36 FPS paced wakeup, and automatic pause when the window is unfocused.

(function (root, factory) {
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.RecodeSnow = api;
})(typeof globalThis !== "undefined" ? globalThis : this, () => {
  const MAX_PILE_PX = 18;
  const DROP_POINTS = 2;

  function pileHeight(percent, maxPx = MAX_PILE_PX) {
    if (typeof percent !== "number" || !Number.isFinite(percent)) return null;
    return (Math.min(100, Math.max(0, percent)) / 100) * maxPx;
  }

  function isClearOut(previous, next) {
    if (typeof previous !== "number" || typeof next !== "number") return false;
    return previous - next >= DROP_POINTS;
  }

  function label(percent) {
    return typeof percent === "number" && Number.isFinite(percent)
      ? `context ${Math.round(percent)}%`
      : "context unknown";
  }

  const api = { pileHeight, isClearOut, label, MAX_PILE_PX };
  if (typeof document === "undefined") return api;

  const FLAKES_PER_100PX = 7;
  const LAYER_HEIGHT_PX = 140;
  const RISE_PX_PER_SECOND = 6;
  const FALL_PX_PER_SECOND = 40;
  const BURST_MS = 1100;
  const SNOW_FRAME_MS = 27; // ~36 FPS smooth falling snow without 120Hz CPU spin
  const TWO_PI = Math.PI * 2;

  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  let enabled = false;
  let percent = null;
  let shownPile = null;
  let layer = null;
  let canvas = null;
  let ctx = null;
  let meta = null;
  let flakes = [];
  let bursts = [];
  let frame = 0;
  let timer = 0;
  let lastTime = 0;
  let size = { width: 0, height: 0, inset: 0, ratio: 1 };

  function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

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
      sway: Math.random() * TWO_PI,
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
    if (ctx) ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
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

  function tracePilePath(context, height, liftPx) {
    const { width, inset } = size;
    const base = size.height;
    context.beginPath();
    context.moveTo(inset, base + 1);
    for (let x = inset; x <= width - inset; x += 3) {
      const edge = Math.min(1, (x - inset) / 14, (width - inset - x) / 14);
      context.lineTo(x, base - (surfaceAt(x, height) + liftPx) * Math.max(0, edge));
    }
    context.lineTo(width - inset, base + 1);
    context.closePath();
  }

  function drawPile(context, height) {
    if (!height || height < 0.3) return;
    // Fast dual-pass soft glow without software shadowBlur rasterization overhead.
    tracePilePath(context, height, 1.4);
    context.fillStyle = "rgba(180, 205, 240, 0.22)";
    context.fill();
    tracePilePath(context, height, 0);
    context.fillStyle = "rgba(236, 242, 250, 0.94)";
    context.fill();
  }

  function isIdle() {
    return document.hidden || document.documentElement?.dataset?.windowIdle === "true";
  }

  function cancelPending() {
    if (timer) { window.clearTimeout(timer); timer = 0; }
    if (frame) { window.cancelAnimationFrame(frame); frame = 0; }
  }

  function step(now) {
    frame = 0;
    if (!enabled || !canvas) return;
    if (!ctx) {
      ctx = canvas.getContext("2d");
      if (!ctx) return;
      ctx.setTransform(size.ratio, 0, 0, size.ratio, 0, 0);
    }
    const seconds = Math.min(0.06, lastTime ? (now - lastTime) / 1000 : 0);
    lastTime = now;
    const target = pileHeight(percent);
    if (target === null) shownPile = null;
    else if (shownPile === null || reducedMotion.matches) shownPile = target;
    else if (shownPile < target) shownPile = Math.min(target, shownPile + RISE_PX_PER_SECOND * seconds);
    else shownPile = Math.max(target, shownPile - FALL_PX_PER_SECOND * seconds);

    ctx.clearRect(0, 0, size.width, size.height);
    if (!reducedMotion.matches) {
      ctx.fillStyle = "rgba(240, 245, 252, 0.82)";
      ctx.beginPath();
      const pileNow = shownPile || 0;
      for (const flake of flakes) {
        flake.y += flake.vy * seconds;
        flake.sway += seconds * 1.3;
        const x = flake.x + Math.sin(flake.sway) * 6;
        if (flake.y >= size.height - surfaceAt(x, pileNow)) Object.assign(flake, newFlake(false));
        ctx.moveTo(x + flake.r, flake.y);
        ctx.arc(x, flake.y, flake.r, 0, TWO_PI);
      }
      ctx.fill();

      if (bursts.length) {
        bursts = bursts.filter((bit) => now - bit.born < BURST_MS);
        for (const bit of bursts) {
          bit.vy += 260 * seconds;
          bit.x += bit.vx * seconds;
          bit.y += bit.vy * seconds;
          ctx.fillStyle = `rgba(240, 245, 252, ${0.9 * (1 - (now - bit.born) / BURST_MS)})`;
          ctx.beginPath();
          ctx.arc(bit.x, bit.y, bit.r, 0, TWO_PI);
          ctx.fill();
        }
      }
    }
    drawPile(ctx, shownPile);
    if ((!reducedMotion.matches || bursts.length) && !isIdle()) schedule();
  }

  function schedule() {
    if (frame || timer || !enabled || isIdle()) return;
    const wait = lastTime > 0 ? SNOW_FRAME_MS - (performance.now() - lastTime) : 0;
    if (wait > 10) {
      timer = window.setTimeout(() => {
        timer = 0;
        if (!frame && enabled && !isIdle()) frame = window.requestAnimationFrame(step);
      }, Math.floor(wait - 4));
    } else {
      frame = window.requestAnimationFrame(step);
    }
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
    ctx = canvas.getContext("2d");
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
      if (enabled && !frame && !timer) step(performance.now());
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
      if (isIdle()) step(performance.now());
      else schedule();
    } else {
      cancelPending();
    }
  }

  function setContext(next) {
    const value = typeof next === "number" && Number.isFinite(next) ? next : null;
    if (isClearOut(percent, value)) burst(shownPile);
    percent = value;
    if (meta) meta.querySelector(".snow-reading").textContent = label(percent);
    schedule();
  }

  function render(state) {
    setEnabled(state?.snow === true);
  }

  const wake = () => {
    lastTime = 0;
    if (!enabled) return;
    if (isIdle()) cancelPending();
    else schedule();
  };
  document.addEventListener("visibilitychange", wake);
  window.addEventListener("focus", wake);
  window.addEventListener("blur", wake);
  reducedMotion.addEventListener("change", wake);

  return { ...api, render, setContext, setEnabled };
});
