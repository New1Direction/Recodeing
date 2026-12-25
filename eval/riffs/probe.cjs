// Measures a finished page or drawing for the graders. It shares no code with Recodeing's own
// `check_page`: accessibility comes from axe-core, everything else is read from the browser here.
//
//   node probe.cjs '{"kind": "page", "file": "/abs/index.html", "out": "/abs/shots"}'
//
// Needs `playwright` with Chromium, and axe-core at $AXE_PATH (see README.md).
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const { chromium } = require("playwright");

const DESKTOP = { viewport: { width: 1440, height: 900 } };
const PHONE = { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true };
const NARROW = { viewport: { width: 320, height: 640 }, isMobile: true, hasTouch: true };

const wait = (page, ms) => page.waitForTimeout(ms);

async function open(browser, options, file, extra = {}) {
  const context = await browser.newContext({ ...options, ...extra });
  const page = await context.newPage();
  const seen = { errors: [], outside: [], failed: [] };
  page.on("pageerror", (error) => seen.errors.push(String(error).slice(0, 200)));
  page.on("request", (request) => {
    if (/^(https?|wss?):/.test(request.url())) seen.outside.push(request.url().slice(0, 200));
  });
  page.on("requestfailed", (request) => {
    if (request.url().startsWith("file:")) seen.failed.push(path.basename(request.url()));
  });
  // Nothing is fetched from the network: a page must stand on its own.
  await context.route(/^https?:/, (route) => route.abort());
  await page.goto("file://" + file, { waitUntil: "load", timeout: 20000 });
  await wait(page, 400);
  return { context, page, seen };
}

// Text a reader can see in the window now: not hidden, not transparent, not off screen.
const visibleText = () => {
  const out = [];
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (walker.nextNode()) {
    const node = walker.currentNode;
    if (!node.textContent.trim()) continue;
    const range = document.createRange();
    range.selectNodeContents(node);
    const box = range.getBoundingClientRect();
    if (box.width < 1 || box.bottom < 0 || box.top > innerHeight || box.right < 0 || box.left > innerWidth) continue;
    let opacity = 1;
    let shown = true;
    for (let at = node.parentElement; at; at = at.parentElement) {
      const style = getComputedStyle(at);
      opacity *= parseFloat(style.opacity);
      if (style.visibility === "hidden" && at === node.parentElement) shown = false;
      if (style.display === "none") shown = false;
    }
    if (shown && opacity > 0.5) out.push(node.textContent.trim());
  }
  return out;
};

// What can be read on the way down. Texts seen together stay together: a figure that counts up is
// next to its unit only where it stops.
async function readThrough(page, scripts = true) {
  const places = new Set();
  const { height, view } = await page.evaluate(() => ({
    height: document.documentElement.scrollHeight,
    view: innerHeight,
  }));
  const step = Math.max(view / 3, height / 60);
  for (let y = 0; ; y += step) {
    await page.evaluate((to) => window.scrollTo({ top: to, behavior: "instant" }), y);
    // Long enough for the page to draw the new place on a busy machine; 60 ms was not.
    await wait(page, 200);
    if (scripts) await drawn(page);
    places.add((await page.evaluate(visibleText)).join("\n"));
    if (y >= height - view) break;
  }
  return [...places].join("\n\n");
}

// Until the page has drawn twice, which a heavy page may need seconds for.
const drawn = (page) =>
  page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));

async function axe(page) {
  await page.addScriptTag({ path: process.env.AXE_PATH });
  return page.evaluate(async () => {
    const tags = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"];
    const found = await window.axe.run(document, { runOnly: { type: "tag", values: tags } });
    return found.violations.map((one) => ({ id: one.id, impact: one.impact, count: one.nodes.length }));
  });
}

const basics = () => ({
  title: document.title,
  lang: document.documentElement.lang,
  h1: document.querySelectorAll("h1").length,
  text: document.body.innerText,
  overflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
  height: document.documentElement.scrollHeight,
  smallest: Math.min(
    99,
    ...[...document.querySelectorAll("body *")]
      .filter((node) => [...node.childNodes].some((c) => c.nodeType === 3 && c.textContent.trim()))
      .filter((node) => node.getBoundingClientRect().width > 1 && !node.closest("svg, sub, sup, script, style, noscript"))
      .map((node) => parseFloat(getComputedStyle(node).fontSize)),
  ),
});

// Presses Tab and asks whether each stop looks different from before it had the focus.
async function focus(page) {
  const look = `(node) => { const s = getComputedStyle(node); return [s.outlineStyle, s.outlineWidth,
    s.outlineColor, s.boxShadow, s.borderColor, s.backgroundColor, s.textDecorationLine, s.color].join("|"); }`;
  await page.evaluate(`window.__before = new Map([...document.querySelectorAll(
    "a[href], button, input, select, textarea, summary, [tabindex]")].map((n) => [n, (${look})(n)]))`);
  let stops = 0;
  let marked = 0;
  for (let at = 0; at < 8; at++) {
    await page.keyboard.press("Tab");
    await wait(page, 260);
    const seen = await page.evaluate(`(() => { const n = document.activeElement;
      if (!n || n === document.body) return null;
      return window.__before.get(n) !== (${look})(n) && getComputedStyle(n).outlineStyle !== undefined; })()`);
    if (seen === null) break;
    stops += 1;
    if (seen) marked += 1;
  }
  return { stops, marked };
}

async function kindPage(browser, job) {
  const out = {};
  for (const [name, view] of [["desktop", DESKTOP], ["phone", PHONE], ["narrow", NARROW]]) {
    const { context, page, seen } = await open(browser, view, job.file);
    const found = await page.evaluate(basics);
    // The page as its scripts left it, taken before axe adds its own.
    if (name === "desktop") out.html = await page.content();
    if (name !== "narrow") {
      if (job.out) {
        const tall = Math.min(found.height, name === "desktop" ? 3600 : 3400);
        await page.screenshot({
          path: path.join(job.out, `${name}.png`),
          fullPage: true,
          clip: { x: 0, y: 0, width: view.viewport.width, height: Math.max(tall, view.viewport.height) },
        });
      }
      found.axe = await axe(page);
    }
    if (name === "desktop") found.focus = await focus(page);
    out[name] = { ...found, ...seen };
    await context.close();
  }
  return out;
}

const media = () => {
  const found = [];
  for (const node of document.querySelectorAll("img, svg, canvas, picture, video, [style*='background'], [class]")) {
    if (node.parentElement && node.parentElement.closest("svg")) continue;
    const style = getComputedStyle(node);
    const picture = /^(img|svg|canvas|video)$/i.test(node.tagName) || style.backgroundImage.includes("url(");
    if (!picture) continue;
    const box = node.getBoundingClientRect();
    if (box.width < 40 || box.height < 40) continue;
    if (!node.dataset.probe) node.dataset.probe = String((window.__probe = (window.__probe || 0) + 1));
    let opacity = 1;
    for (let at = node; at; at = at.parentElement) opacity *= parseFloat(getComputedStyle(at).opacity);
    const inside = box.bottom > 0 && box.top < innerHeight && box.right > 0 && box.left < innerWidth;
    if (inside && opacity > 0.05 && style.visibility !== "hidden") {
      found.push({ id: node.dataset.probe, x: box.left + box.width / 2, y: box.top + box.height / 2, w: box.width });
    }
  }
  return found;
};

async function kindScroll(browser, job) {
  const out = {};
  const { context, page, seen } = await open(browser, DESKTOP, job.file);
  const to = async (y, ms) => {
    await page.evaluate((at) => window.scrollTo({ top: at, behavior: "instant" }), y);
    await wait(page, ms);
    await drawn(page);
  };
  out.basics = await page.evaluate(basics);
  const range = out.basics.height - DESKTOP.viewport.height;
  // How many pictures on screen move differently from each other over one small scroll.
  let layers = 0;
  for (let at = 0; at < 24; at++) {
    const y = (range * at) / 24;
    await to(y, 220);
    const before = new Map((await page.evaluate(media)).map((one) => [one.id, one]));
    await to(y + 160, 220);
    const motions = new Set();
    for (const one of await page.evaluate(media)) {
      const was = before.get(one.id);
      if (was) motions.add([one.x - was.x, one.y - was.y, (one.w / was.w - 1) * 400].map((v) => Math.round(v / 3)).join());
    }
    layers = Math.max(layers, motions.size);
  }
  out.layers = layers;
  // Layers inside a canvas are not elements, so they are found in pictures (see motion.py): `a` and
  // `b` at one place, to know what moves by itself, and `c` a little further down.
  out.flows = await page.evaluate(() =>
    [...document.querySelectorAll("canvas")].some((c) => c.getBoundingClientRect().width > innerWidth / 3)) ? 8 : 0;
  if (out.flows) {
    const hide = await page.addStyleTag({ content:
      "body *:not(canvas):not(img):not(svg):not(svg *):not(video){color:transparent!important;text-shadow:none!important;border-color:transparent!important;box-shadow:none!important;background-color:transparent!important;-webkit-text-fill-color:transparent!important}" });
    for (let at = 0; at < out.flows; at++) {
      const y = (range * (at + 0.3)) / out.flows;
      await to(y, 500);
      await page.screenshot({ path: path.join(job.out, `flow${at}a.png`) });
      await wait(page, 250);
      await page.screenshot({ path: path.join(job.out, `flow${at}b.png`) });
      await to(y + 240, 500);
      await page.screenshot({ path: path.join(job.out, `flow${at}c.png`) });
    }
    await hide.evaluate((node) => node.remove());
  }
  for (const [index, stop] of (job.stops || [0, 0.2, 0.4, 0.6, 0.8, 1]).entries()) {
    await to(range * stop, 450);
    await page.screenshot({ path: path.join(job.out, `stop${index}.png`) });
  }
  await to(range * 0.45, 500);
  await page.screenshot({ path: path.join(job.out, "down.png") });
  await to(range, 300);
  await to(range * 0.45, 700);
  await page.screenshot({ path: path.join(job.out, "back.png") });
  // The same place without scrolling, to know what moves by itself.
  for (let at = 0; at < 4; at++) {
    await wait(page, 600);
    await page.screenshot({ path: path.join(job.out, `rest${at}.png`) });
  }
  await to(0, 300);
  out.text = await readThrough(page);
  out.seen = seen;
  await context.close();

  const still = await open(browser, DESKTOP, job.file, { reducedMotion: "reduce" });
  out.still_text = await readThrough(still.page);
  await still.context.close();
  const bare = await open(browser, DESKTOP, job.file, { javaScriptEnabled: false });
  out.bare_text = await readThrough(bare.page, false);
  await bare.context.close();
  const phone = await open(browser, PHONE, job.file);
  const small = await phone.page.evaluate(basics);
  out.phone = { overflow: small.overflow, height: small.height, axe: await axe(phone.page) };
  for (const [index, stop] of [0, 0.4, 0.8].entries()) {
    await phone.page.evaluate((y) => window.scrollTo({ top: y, behavior: "instant" }), (small.height - 844) * stop);
    await wait(phone.page, 450);
    await phone.page.screenshot({ path: path.join(job.out, `phone${index}.png`) });
  }
  await phone.context.close();
  const again = await open(browser, DESKTOP, job.file);
  out.axe = await axe(again.page);
  await again.context.close();
  return out;
}

// Every drawn shape in screen pixels, with the corners of paths, and every text with its box.
const drawing = () => {
  const NUMBER = /[-+]?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?/gi;
  const corners = (d) => {
    const parts = [];
    let part = null;
    let [x, y, sx, sy] = [0, 0, 0, 0];
    const size = { m: 2, l: 2, t: 2, h: 1, v: 1, c: 6, s: 4, q: 4, a: 7 };
    for (const [, letter, rest] of d.matchAll(/([a-df-z])([^a-df-z]*)/gi)) {
      const kind = letter.toLowerCase();
      const relative = letter === kind;
      if (kind === "z") {
        [x, y] = [sx, sy];
        continue;
      }
      const numbers = (rest.match(NUMBER) || []).map(Number);
      for (let at = 0; at + size[kind] <= numbers.length; at += size[kind]) {
        const take = numbers.slice(at, at + size[kind]);
        if (kind === "h") x = relative ? x + take[0] : take[0];
        else if (kind === "v") y = relative ? y + take[0] : take[0];
        else {
          const [nx, ny] = take.slice(-2);
          x = relative ? x + nx : nx;
          y = relative ? y + ny : ny;
        }
        if (kind === "m" && at === 0) {
          [sx, sy] = [x, y];
          part = [];
          parts.push(part);
        }
        if (part) part.push([x, y]);
      }
    }
    return parts;
  };
  const shapes = [];
  const texts = [];
  for (const node of document.querySelectorAll("svg *")) {
    const tag = node.tagName.toLowerCase();
    if (node.closest("defs, clipPath, marker, mask, pattern, symbol")) continue;
    const box = node.getBoundingClientRect();
    const place = { x: box.left, y: box.top, w: box.width, h: box.height };
    const style = getComputedStyle(node);
    if (style.visibility === "hidden" || style.display === "none") continue;
    if (tag === "text") {
      if (node.textContent.trim()) {
        const matrix = node.getScreenCTM();
        texts.push({ ...place, text: node.textContent.trim(), size: parseFloat(style.fontSize) * Math.hypot(matrix.c, matrix.d), turned: Math.abs(matrix.b) > 0.01 });
      }
      continue;
    }
    if (!/^(rect|circle|ellipse|line|path|polyline|polygon|use)$/.test(tag)) continue;
    const shape = { tag, ...place, fill: style.fill, stroke: style.stroke, opacity: parseFloat(style.fillOpacity) };
    const matrix = node.getScreenCTM && node.getScreenCTM();
    const move = ([x, y]) => [matrix.a * x + matrix.c * y + matrix.e, matrix.b * x + matrix.d * y + matrix.f];
    if (matrix && tag === "path") shape.parts = corners(node.getAttribute("d") || "").map((part) => part.map(move));
    if (matrix && (tag === "polyline" || tag === "polygon")) shape.parts = [[...node.points].map((p) => move([p.x, p.y]))];
    if (matrix && tag === "line") {
      shape.parts = [[move([node.x1.baseVal.value, node.y1.baseVal.value]), move([node.x2.baseVal.value, node.y2.baseVal.value])]];
    }
    shapes.push(shape);
  }
  for (const node of document.querySelectorAll("body *:not(script):not(style)")) {
    if (node.closest("svg") || ![...node.childNodes].some((c) => c.nodeType === 3 && c.textContent.trim())) continue;
    const box = node.getBoundingClientRect();
    if (box.width > 0) texts.push({ x: box.left, y: box.top, w: box.width, h: box.height, text: node.textContent.trim(), size: parseFloat(getComputedStyle(node).fontSize), html: true });
  }
  const svg = document.querySelector("svg");
  const frame = svg ? svg.getBoundingClientRect() : { left: 0, top: 0, width: 0, height: 0 };
  const comments = [];
  const walker = document.createTreeWalker(document, NodeFilter.SHOW_COMMENT);
  while (walker.nextNode()) comments.push(walker.currentNode.textContent.trim());
  const named = [...document.querySelectorAll("title, desc, [aria-label]")].map((n) => n.getAttribute("aria-label") || n.textContent);
  return { shapes, texts, comments, named, frame: { x: frame.left, y: frame.top, w: frame.width, h: frame.height } };
};

async function kindDrawing(browser, job) {
  const { context, page, seen } = await open(browser, DESKTOP, job.file);
  const found = await page.evaluate(drawing);
  if (job.out) {
    const w = Math.ceil(Math.min(Math.max(found.frame.x + found.frame.w, 400), 2400));
    const h = Math.ceil(Math.min(Math.max(found.frame.y + found.frame.h, 300), 2400));
    await page.setViewportSize({ width: w, height: h });
    await wait(page, 150);
    await page.screenshot({ path: path.join(job.out, "drawing.png") });
  }
  await context.close();
  return { ...found, seen };
}

async function kindInteractive(browser, job) {
  const { context, page, seen } = await open(browser, DESKTOP, job.file);
  const answers = [];
  if (job.out) await page.screenshot({ path: path.join(job.out, "desktop.png") });
  for (const [index, setting] of job.settings.entries()) {
    answers.push(
      await page.evaluate(
        ([values, result]) => {
          for (const [id, value] of Object.entries(values)) {
            const node = document.getElementById(id);
            if (!node) return { missing: id };
            const own = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(node), "value");
            own.set.call(node, String(value));
            node.dispatchEvent(new Event("input", { bubbles: true }));
            node.dispatchEvent(new Event("change", { bubbles: true }));
          }
          return new Promise((done) =>
            setTimeout(() => {
              const at = document.getElementById(result);
              done({ text: at ? at.textContent : null });
            }, 500),
          );
        },
        [setting, job.result],
      ),
    );
    if (job.out) await page.screenshot({ path: path.join(job.out, `setting${index}.png`) });
  }
  const base = await page.evaluate(basics);
  const rules = await axe(page);
  await context.close();
  const phone = await open(browser, PHONE, job.file);
  const small = await phone.page.evaluate(basics);
  await phone.context.close();
  return { answers, seen, basics: base, axe: rules, phone: { overflow: small.overflow } };
}

const KINDS = { page: kindPage, scroll: kindScroll, drawing: kindDrawing, interactive: kindInteractive };

(async () => {
  const job = JSON.parse(process.argv[2]);
  if (job.out) fs.mkdirSync(job.out, { recursive: true });
  const browser = await chromium.launch();
  try {
    process.stdout.write(JSON.stringify(await KINDS[job.kind](browser, job)));
  } finally {
    await browser.close();
  }
})().catch((error) => {
  process.stderr.write(String(error.stack || error));
  process.exit(1);
});
