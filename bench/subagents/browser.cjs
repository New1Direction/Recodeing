// What a person feels on the page with a great many subagents: opening Home and the session, the longest
// time the page did not answer, typing, and memory. Prints one JSON line. Used by bench.py.
//
//   node browser.cjs LINK SESSION_TITLE
"use strict";
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");

/** Collects how long the page was busy without a break, over 50 ms, since the last call. */
const watch = () => {
  globalThis.busy = [];
  new PerformanceObserver((list) => { for (const one of list.getEntries()) globalThis.busy.push(one.duration); })
    .observe({ type: "longtask", buffered: true });
};

async function main([link, title]) {
  const options = process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {};
  const browser = await chromium.launch(options);
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
  page.setDefaultTimeout(60000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.addInitScript(watch);
  const longest = () => page.evaluate(() => Math.round(Math.max(0, ...globalThis.busy.splice(0))));
  const said = {};

  let began = Date.now();
  await page.goto(link);
  await page.waitForSelector(".rebot-prompt-area");
  await page.getByText(title).first().waitFor();
  said.home_ms = Date.now() - began;
  // Home asks again every five seconds.
  await page.waitForTimeout(6000);
  said.home_busy_ms = await longest();

  began = Date.now();
  await page.locator(".rebot-activity-row", { hasText: title }).first().click();
  await page.waitForFunction(() => document.querySelectorAll("#timeline .entry, .timeline .entry, .entry").length > 1);
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  said.session_ms = Date.now() - began;
  said.session_busy_ms = await longest();
  said.rows = await page.locator(".entry").count();
  said.nodes = await page.evaluate(() => document.getElementsByTagName("*").length);

  // From a key to the frame that shows it.
  await page.locator("#prompt").focus();
  await page.evaluate(() => {
    globalThis.keys = [];
    document.getElementById("prompt").addEventListener("beforeinput", () => {
      const at = performance.now();
      requestAnimationFrame(() => setTimeout(() => globalThis.keys.push(performance.now() - at)));
    });
  });
  await page.keyboard.type("Which sources do not support the claim?", { delay: 25 });
  await page.waitForTimeout(200);
  said.key_ms = await page.evaluate(() => Math.round(Math.max(...globalThis.keys)));
  const session = await page.context().newCDPSession(page);
  await session.send("HeapProfiler.collectGarbage");
  said.heap_mib = Math.round((await session.send("Runtime.getHeapUsage")).usedSize / 1048576);
  said.errors = errors;
  console.log(JSON.stringify(said));
  await browser.close();
}

main(process.argv.slice(2)).catch((error) => { console.error(String(error).slice(0, 800)); process.exit(1); });
