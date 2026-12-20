"use strict";

// Wallpaper picker stills are drawn ahead of time (scripts/build-wallpaper-stills.sh). Drawing
// all 24 in the page took about 0.75 s of main-thread time in Safari's engine, which made the
// Appearance menu stutter when it opened, and in slices made the tiles fill in slowly.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const UI = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(UI, file), "utf8");
const MAX_STILL_CHARS = 80 * 1024;
const MAX_FILE_BYTES = 900 * 1024; // 24 scene stills and the presets' larger ones

function sceneIds() {
  const context = vm.createContext({
    document: { createElement: () => ({}) },
    window: { matchMedia: () => ({ matches: false }), devicePixelRatio: 1 },
  });
  vm.runInContext(read("wallpaper-scenes.js"), context);
  // Copied into this realm's arrays so they compare with deepEqual.
  return Array.from(context.RecodeScenes.list(), (scene) => scene.id);
}

function stills() {
  const context = vm.createContext({});
  vm.runInContext(read("wallpaper-stills.js"), context);
  return context.RecodeWallpaperStills;
}

test("every built-in scene has a still drawn ahead of time, and there are no extra ones", () => {
  assert.deepEqual(Object.keys(stills()).sort(), sceneIds().sort());
});

test("stills are small JPEG images", () => {
  for (const [id, url] of Object.entries(stills())) {
    assert.match(url, /^data:image\/jpeg;base64,[A-Za-z0-9+/=]+$/, id);
    assert.ok(url.length < MAX_STILL_CHARS, `${id} is ${url.length} characters`);
  }
  assert.ok(fs.statSync(path.join(UI, "wallpaper-stills.js")).size < MAX_FILE_BYTES);
});

test("the picker shows the stills and never draws scenes for them", () => {
  const picker = read("wallpaper.js");
  assert.ok(picker.includes("RecodeWallpaperStills"));
  assert.ok(!/\.thumbnail\(|thumbnailJob/.test(picker), "the picker must not draw stills in the page");
});

test("the page lazy-loads the stills on demand instead of blocking initial load", () => {
  const html = read("index.html");
  assert.equal(html.indexOf('src="/wallpaper-stills.js"'), -1, "index.html must not eagerly load wallpaper-stills.js");
  assert.ok(html.indexOf('src="/wallpaper.js"') > 0, "index.html loads wallpaper.js");
  const dashboard = read("dashboard.js");
  assert.ok(dashboard.includes("./wallpaper-stills.js"), "dashboard.js lazy-loads ./wallpaper-stills.js");
  const sw = read("sw.js");
  assert.ok(sw.includes('"./wallpaper-stills.js"'), "sw.js caches ./wallpaper-stills.js for offline use");
});

test("the offline worker caches every script and stylesheet the page loads", () => {
  const loaded = [...read("index.html").matchAll(/(?:src|href)="\/([\w.-]+\.(?:js|css))"/g)].map((m) => m[1]);
  const cached = new Set([...read("sw.js").matchAll(/"\.\/([\w./-]+)"/g)].map((m) => m[1]));
  assert.deepEqual(loaded.filter((file) => !cached.has(file)), []);
});

test("koi and fireflies run steady-state frames without per-frame clip masks, gradient allocations, or GPU readbacks", () => {
  let clips = 0;
  let gradients = 0;
  let strokes = 0;
  const makeCtx = (canvas) => ({
    canvas,
    fillStyle: "",
    strokeStyle: "",
    lineWidth: 1,
    lineCap: "butt",
    globalAlpha: 1,
    globalCompositeOperation: "source-over",
    beginPath() {},
    closePath() {},
    moveTo() {},
    lineTo() {},
    arc() {},
    ellipse() {},
    quadraticCurveTo() {},
    fill() {},
    stroke() { strokes += 1; },
    clip() { clips += 1; },
    save() {},
    restore() {},
    translate() {},
    scale() {},
    setTransform() {},
    clearRect() {},
    fillRect() {},
    drawImage() {},
    createPattern: () => ({}),
    createImageData: (w, h) => ({ data: new Uint8ClampedArray(w * h * 4) }),
    putImageData() {},
    createLinearGradient: () => ({ addColorStop() {} }),
    createRadialGradient: () => { gradients += 1; return { addColorStop() {} }; },
  });
  const makeCanvas = (w = 640, h = 400) => {
    const c = { width: w, height: h, clientWidth: w, clientHeight: h, style: {}, getBoundingClientRect: () => ({ left: 0, top: 0, width: w, height: h }) };
    c.getContext = () => makeCtx(c);
    return c;
  };
  let rafCalls = 0;
  const context = vm.createContext({
    Path2D: class { moveTo() {} quadraticCurveTo() {} closePath() {} },
    performance: { now: () => 16 },
    requestAnimationFrame: () => { rafCalls += 1; return rafCalls; },
    cancelAnimationFrame() {},
    document: { hidden: false, hasFocus: () => false, documentElement: { dataset: {} }, addEventListener() {}, removeEventListener() {}, createElement: () => makeCanvas(64, 64) },
    window: {
      devicePixelRatio: 2,
      setTimeout: () => { throw new Error("visible window must use VSync rAF, not 8fps setTimeout, even when document.hasFocus() is false"); },
      clearTimeout() {},
      addEventListener() {},
      removeEventListener() {},
      matchMedia: () => ({ matches: true, addEventListener() {}, removeEventListener() {} }),
    },
  });
  vm.runInContext(read("wallpaper-scenes.js"), context);
  const colors = () => ({ bg: [0.04, 0.06, 0.08], a: [0.25, 0.85, 0.65], b: [0.55, 0.45, 0.95] });

  const koiCanvas = makeCanvas(800, 500);
  const env = { colors, reactive: true, paused: false };
  const koiPlayer = context.RecodeScenes.play(koiCanvas, "koi", env);
  assert.ok(rafCalls >= 1, "explicitly chosen live wallpaper must animate smoothly even when macOS reduceMotion is on");
  assert.ok(koiCanvas.width <= 460, `Canvas2D DPR cap keeps koi buffer compact, got ${koiCanvas.width}`);
  clips = 0; gradients = 0;
  koiPlayer.drawNow(1 / 60);
  assert.equal(clips, 0, "koi steady-state frame must not call ctx.clip()");
  assert.equal(gradients, 0, "koi steady-state frame must reuse pre-baked lily pad sprites");
  env.paused = true;
  const beforePauseRaf = rafCalls;
  koiPlayer.sync();
  assert.equal(rafCalls, beforePauseRaf, "explicit Pause wallpaper motion toggle stops rAF loop");
  koiPlayer.dispose();

  const flyCanvas = makeCanvas(800, 500);
  const flyPlayer = context.RecodeScenes.play(flyCanvas, "fireflies", { colors, reactive: true });
  gradients = 0; strokes = 0;
  flyPlayer.drawNow(1 / 30);
  assert.equal(gradients, 0, "fireflies steady-state frame must reuse pre-baked glow sprite");
  assert.ok(strokes <= 64, `fireflies batches trail segments cleanly, got ${strokes} strokes`);
  flyPlayer.dispose();

  const wpSource = read("wallpaper.js");
  assert.equal(wpSource.includes("current.player?.drawNow()"), false, "sampleColor must not force synchronous drawNow readback");
  const matRender = read("material-render.js");
  assert.ok(matRender.includes("shell-merge-fill-rail") && matRender.includes("shell-merge-fill-bar"), "shell-merge splits backdrop into tight rects");
});
