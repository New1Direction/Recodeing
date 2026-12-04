"use strict";

// Wallpaper picker stills: made a slice at a time so opening the picker never stalls the page.
// Safari has no requestIdleCallback and a simulated scene can need 130 ms of drawing, which used
// to land in one go when the Appearance menu first opened.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const UI = path.join(__dirname, "..", "ui");
const COLORS = { bg: [0.04, 0.05, 0.07], a: [0.3, 0.9, 0.5], b: [0.6, 0.5, 1] };

/** A page with a clock that only moves when a scene draws, and canvases that count read-backs. */
function fakePage() {
  const page = { now: 0, readBacks: 0, encodes: 0 };
  const canvas = () => ({
    width: 0,
    height: 0,
    getContext: (type) => (type === "2d" ? { getImageData: () => (page.readBacks += 1) } : null),
    toDataURL: () => {
      page.encodes += 1;
      return "data:image/jpeg;base64,STILL";
    },
  });
  page.context = vm.createContext({
    performance: { now: () => page.now },
    document: { createElement: () => canvas(), hidden: false },
    window: { matchMedia: () => ({ matches: false }), devicePixelRatio: 1 },
  });
  vm.runInContext(fs.readFileSync(path.join(UI, "wallpaper-scenes.js"), "utf8"), page.context);
  page.scenes = page.context.RecodeScenes;
  return page;
}

/** A scene whose every draw costs `costMs` on the page clock. */
function slowScene(page, { id = "slow", warmup = 40, costMs = 1 } = {}) {
  const scene = { id, name: id, note: "", family: "test", warmup, draws: [], disposed: 0 };
  scene.create = (canvas) => {
    canvas.getContext("2d");
    return {
      draw(frame) {
        scene.draws.push(frame.time);
        page.now += costMs;
      },
      dispose() {
        scene.disposed += 1;
      },
    };
  };
  page.scenes.register(scene);
  return scene;
}

test("a still is made in slices that stop once the time budget is spent", () => {
  const page = fakePage();
  const scene = slowScene(page);
  const job = page.scenes.thumbnailJob("slow", COLORS, 240, 135);
  let slices = 0;
  let longest = 0;
  for (;;) {
    const before = page.now;
    const done = job.step(6);
    slices += 1;
    longest = Math.max(longest, page.now - before);
    if (done) break;
  }
  assert.ok(slices >= 6, `expected several slices, got ${slices}`);
  assert.ok(longest <= 6, `a slice ran ${longest} ms`);
  // The same frames as before: the warm-up, then the frame the still shows.
  assert.deepEqual(scene.draws, Array.from({ length: 41 }, (_, index) => 12 + index / 30));
  assert.equal(job.url, "data:image/jpeg;base64,STILL");
  assert.equal(page.encodes, 1);
  assert.equal(scene.disposed, 1);
});

test("each draw is read back so its GPU work finishes in the slice that queued it", () => {
  const page = fakePage();
  const scene = slowScene(page, { warmup: 10 });
  const job = page.scenes.thumbnailJob("slow", COLORS, 240, 135);
  while (!job.step(3));
  assert.equal(page.readBacks, scene.draws.length);
});

test("thumbnail() still makes the same still in one go", () => {
  const page = fakePage();
  const scene = slowScene(page, { warmup: 5 });
  assert.equal(page.scenes.thumbnail("slow", COLORS, 240, 135), "data:image/jpeg;base64,STILL");
  assert.equal(scene.draws.length, 6);
  assert.equal(scene.disposed, 1);
});

test("an unknown scene, or one that cannot draw here, gives no still at once", () => {
  const page = fakePage();
  page.scenes.register({ id: "no-gl", name: "", note: "", family: "test", create: () => null });
  for (const id of ["missing", "no-gl"]) {
    const job = page.scenes.thumbnailJob(id, COLORS, 240, 135);
    assert.equal(job.step(6), true, id);
    assert.equal(job.url, null, id);
  }
});

test("cancelling a half-made still releases the scene once", () => {
  const page = fakePage();
  const scene = slowScene(page);
  const job = page.scenes.thumbnailJob("slow", COLORS, 240, 135);
  assert.equal(job.step(2), false);
  job.cancel();
  job.cancel();
  assert.equal(scene.disposed, 1);
  assert.equal(job.step(6), true);
});

/** wallpaper.js with a fake scene list and hand-run turns, with or without requestIdleCallback. */
function fakePicker({ idle }) {
  const turns = [];
  const made = [];
  const window = {
    requestAnimationFrame: (work) => turns.push({ kind: "frame", work }),
    setTimeout: (work) => turns.push({ kind: "timeout", work }),
  };
  if (idle) window.requestIdleCallback = (work) => turns.push({ kind: "idle", work });
  const scenes = {
    thumbnailJob(id) {
      const job = { id, slices: [], url: null };
      job.step = (budget) => {
        job.slices.push(budget);
        if (job.slices.length < 3) return false;
        job.url = `still:${id}`;
        return true;
      };
      made.push(job);
      return job;
    },
  };
  const context = vm.createContext({ window, RecodeScenes: scenes, document: {} });
  vm.runInContext(fs.readFileSync(path.join(UI, "wallpaper.js"), "utf8"), context);
  const run = (deadline) => {
    const turn = turns.shift();
    if (!turn) return false;
    turn.work(turn.kind === "idle" ? deadline : undefined);
    return true;
  };
  return { thumbnailer: context.RecodeWallpaper.createThumbnailer(), turns, made, run };
}

test("without requestIdleCallback, each slice runs just after a frame and is kept small", () => {
  const picker = fakePicker({ idle: false });
  const shown = [];
  picker.thumbnailer.request(
    ["aurora", "koi"].map((id) => ({ id, done: (url) => shown.push(url) })),
    COLORS,
  );
  // Nothing runs during the click itself: the first slice waits for a frame.
  assert.equal(picker.made.length, 0);
  assert.equal(picker.turns[0].kind, "frame");
  let guard = 0;
  while (picker.run() && guard++ < 100);
  assert.deepEqual(shown, ["still:aurora", "still:koi"]);
  for (const job of picker.made) assert.deepEqual(job.slices, [6, 6, 6]);
});

test("with requestIdleCallback, a slice never takes more than the idle time left", () => {
  const picker = fakePicker({ idle: true });
  picker.thumbnailer.request([{ id: "aurora", done() {} }], COLORS);
  let guard = 0;
  while (picker.run({ timeRemaining: () => 3 }) && guard++ < 100);
  assert.deepEqual(picker.made[0].slices, [3, 3, 3]);
});

test("a still already made for these colours is shown again without drawing it", () => {
  const picker = fakePicker({ idle: false });
  const shown = [];
  const ask = () => picker.thumbnailer.request([{ id: "aurora", done: (url) => shown.push(url) }], COLORS);
  ask();
  let guard = 0;
  while (picker.run() && guard++ < 100);
  ask();
  while (picker.run() && guard++ < 100);
  assert.deepEqual(shown, ["still:aurora", "still:aurora"]);
  assert.equal(picker.made.length, 1);
});
