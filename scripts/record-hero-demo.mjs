#!/usr/bin/env node
// Records the live Recodeing Hero Demo (`docs/assets/hero-demo.mp4`, `docs/assets/hero-demo.gif`,
// and `docs/assets/hero-poster.jpg`) from a real running `recode dashboard` server + headless
// Chrome over loopback CDP + `ffmpeg`. Zero npm dependencies required (Node 20+).

import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "..");
const ASSETS_DIR = path.join(ROOT, "docs", "assets");
const UI_DIR = path.join(ROOT, "crates", "recode-server", "ui");

const CHROME_CANDIDATES = [
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
  "/Applications/Chromium.app/Contents/MacOS/Chromium",
];

function findChrome() {
  for (const c of CHROME_CANDIDATES) {
    if (fs.existsSync(c)) return c;
  }
  throw new Error("No local Chrome/Brave/Chromium binary found.");
}

function findRecode() {
  const rel = path.join(ROOT, "target", "release", "recode");
  if (fs.existsSync(rel)) return rel;
  const local = path.join(os.homedir(), ".local", "bin", "recode");
  if (fs.existsSync(local)) return local;
  throw new Error("No built recode binary found.");
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

class CdpSession {
  constructor(wsUrl) {
    this.ws = new WebSocket(wsUrl);
    this.seq = 0;
    this.pending = new Map();
  }
  async connect() {
    await new Promise((resolve, reject) => {
      this.ws.addEventListener("open", () => resolve(), { once: true });
      this.ws.addEventListener("error", (e) => reject(e), { once: true });
    });
    this.ws.addEventListener("message", (ev) => {
      const msg = JSON.parse(String(ev.data));
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) reject(new Error(msg.error.message || JSON.stringify(msg.error)));
        else resolve(msg.result);
      }
    });
  }
  send(method, params = {}) {
    const id = ++this.seq;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  eval(expression) {
    return this.send("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
  }
  close() {
    try { this.ws.close(); } catch {}
  }
}

async function waitForDashboardUrl(proc) {
  let buf = "";
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`Timed out waiting for recode dashboard URL. Output: ${buf}`)), 15000);
    const onChunk = (chunk) => {
      buf += chunk.toString("utf8");
      const m = /(http:\/\/127\.0\.0\.1:\d+\/#[A-Za-z0-9_-]+)/.exec(buf);
      if (m) {
        clearTimeout(timer);
        resolve(m[1]);
      }
    };
    proc.stdout.on("data", onChunk);
    proc.stderr.on("data", onChunk);
    proc.on("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`recode dashboard exited early (${code}): ${buf}`));
    });
  });
}

async function waitForChromeWs(proc) {
  let buf = "";
  const port = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`Timed out waiting for Chrome DevTools port: ${buf}`)), 15000);
    const onChunk = (chunk) => {
      buf += chunk.toString("utf8");
      const m = /DevTools listening on ws:\/\/127\.0\.0\.1:(\d+)\//.exec(buf);
      if (m) {
        clearTimeout(timer);
        resolve(Number(m[1]));
      }
    };
    proc.stderr.on("data", onChunk);
    proc.stdout.on("data", onChunk);
  });
  for (let i = 0; i < 30; i += 1) {
    try {
      const res = await fetch(`http://127.0.0.1:${port}/json/list`);
      const targets = await res.json();
      const page = targets.find((t) => t.type === "page" && t.webSocketDebuggerUrl);
      if (page) return page.webSocketDebuggerUrl;
    } catch {}
    await sleep(150);
  }
  throw new Error("Could not find Chrome page target.");
}

async function main() {
  const workRoot = fs.mkdtempSync(path.join(os.tmpdir(), "recode-hero-rec-"));
  const welcomeDir = path.join(workRoot, "welcome");
  const recodeHome = path.join(workRoot, "recode-home");
  const chromeProfile = path.join(workRoot, "chrome-profile");
  const framesDir = path.join(workRoot, "frames");
  fs.mkdirSync(welcomeDir, { recursive: true });
  fs.mkdirSync(recodeHome, { recursive: true });
  fs.mkdirSync(chromeProfile, { recursive: true });
  fs.mkdirSync(framesDir, { recursive: true });
  fs.mkdirSync(ASSETS_DIR, { recursive: true });

  const recodeBin = findRecode();
  const chromeBin = findChrome();

  const serverProc = spawn(recodeBin, ["dashboard", "--project", welcomeDir], {
    cwd: welcomeDir,
    env: {
      ...process.env,
      HOME: workRoot,
      RECODE_HOME: recodeHome,
      RECODE_UI_DIR: UI_DIR,
    },
    stdio: ["ignore", "pipe", "pipe"],
  });

  let chromeProc = null;
  let cdp = null;
  try {
    const rawUrl = await waitForDashboardUrl(serverProc);
    const [originSlash, hashTok] = rawUrl.split("#");
    const targetUrl = `${originSlash}?mode=builder#${hashTok}`;
    console.log(`recode dashboard ready at ${originSlash}`);

    chromeProc = spawn(
      chromeBin,
      [
        "--headless=new",
        "--remote-debugging-port=0",
        `--user-data-dir=${chromeProfile}`,
        "--window-size=1280,800",
        "--force-device-scale-factor=2",
        "--enable-webgl",
        "--ignore-gpu-blocklist",
        "--use-angle=metal",
        "--no-first-run",
        "--no-default-browser-check",
        "--hide-scrollbars",
        "about:blank",
      ],
      { stdio: ["ignore", "pipe", "pipe"] },
    );

    const wsUrl = await waitForChromeWs(chromeProc);
    cdp = new CdpSession(wsUrl);
    await cdp.connect();
    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("Emulation.setDeviceMetricsOverride", {
      width: 1280,
      height: 800,
      deviceScaleFactor: 2,
      mobile: false,
    });

    await cdp.send("Page.navigate", { url: targetUrl });
    await sleep(1800);

    // Prepare initial serene state: open Appearance briefly to load preset stills + apply Northern Lights glass, then open Home.
    await cdp.eval(`(async () => {
      const livePill = document.getElementById("live-ui-pill");
      if (livePill) livePill.hidden = true;
      document.getElementById("theme-trigger")?.click();
      await new Promise((r) => setTimeout(r, 450));
      document.querySelector('[data-preset="northern-lights"]')?.click();
      await new Promise((r) => setTimeout(r, 350));
      document.getElementById("theme-close")?.click();
      document.getElementById("nav-home")?.click();
      await new Promise((r) => setTimeout(r, 500));
    })()`);

    const FPS = 12;
    let frameIdx = 0;
    const captureBeats = async (durationMs) => {
      const count = Math.max(1, Math.round((durationMs / 1000) * FPS));
      const interval = durationMs / count;
      for (let i = 0; i < count; i += 1) {
        const t0 = Date.now();
        const shot = await cdp.send("Page.captureScreenshot", {
          format: "jpeg",
          quality: 92,
          optimizeForSpeed: true,
        });
        const outPath = path.join(framesDir, `f_${String(frameIdx++).padStart(5, "0")}.jpg`);
        fs.writeFileSync(outPath, Buffer.from(shot.data, "base64"));
        const elapsed = Date.now() - t0;
        if (elapsed < interval) await sleep(interval - elapsed);
      }
    };

    console.log("Beat 1: Serene Open-Canvas Home with Aurora Frosted Glass...");
    await captureBeats(3400);

    console.log("Beat 2: 1-Click Client Quotes & Invoices Starter (<1s Live Split App Preview)...");
    await cdp.eval(`(() => {
      const tile = document.querySelector("#home-view .rebot-starter-tile");
      tile?.click();
    })()`);
    await sleep(750);
    await captureBeats(2600);

    // Save crisp Retina poster frame right here (Chat + Live Split Quotes App over Aurora Glass)
    await cdp.eval(`(() => { const p = document.getElementById("live-ui-pill"); if (p) p.hidden = true; })()`);
    const posterShot = await cdp.send("Page.captureScreenshot", {
      format: "jpeg",
      quality: 90,
    });
    const posterTmp = path.join(workRoot, "poster-raw.jpg");
    fs.writeFileSync(posterTmp, Buffer.from(posterShot.data, "base64"));
    spawnSync(
      "ffmpeg",
      ["-y", "-i", posterTmp, "-vf", "scale=1280:800:flags=lanczos", "-q:v", "3", path.join(ASSETS_DIR, "hero-poster.jpg")],
      { stdio: "inherit" },
    );

    // Open Data (Records & CSV) drawer inside Live App Preview to show real persisted business records!
    await cdp.eval(`(() => {
      const livePill = document.getElementById("live-ui-pill");
      if (livePill) livePill.hidden = true;
      document.getElementById("app-records-csv-btn")?.click();
    })()`);
    await captureBeats(2200);
    await cdp.eval(`(() => {
      document.getElementById("app-records-csv-btn")?.click();
    })()`);

    // The appearance presets and built-in scenes were removed, so the `[data-preset]` clicks in
    // this script find nothing. Redo these shots with looks before using it again.
    console.log("Beat 3: 0ms Turbo Appearance Presets & Glass Theme Switching...");
    await cdp.eval(`(() => { document.getElementById("theme-trigger")?.click(); })()`);
    await captureBeats(1200);
    for (const presetId of ["outrun", "gold-seam", "midnight-rain"]) {
      await cdp.eval(`(() => { document.querySelector('[data-preset="${presetId}"]')?.click(); })()`);
      await captureBeats(1350);
    }
    await cdp.eval(`(() => { document.getElementById("theme-close")?.click(); })()`);
    await captureBeats(700);

    console.log("Beat 4: 1-Click Cloud Site Publish Modal...");
    await cdp.eval(`(() => { globalThis.RecodeShip?.openModal?.("app"); })()`);
    await sleep(350);
    await captureBeats(2800);

    console.log(`Captured ${frameIdx} Retina frames. Encoding MP4 & GIF...`);
    const mp4Out = path.join(ASSETS_DIR, "hero-demo.mp4");
    const gifOut = path.join(ASSETS_DIR, "hero-demo.gif");
    const palettePath = path.join(workRoot, "palette.png");

    const mp4Res = spawnSync(
      "ffmpeg",
      [
        "-y",
        "-framerate",
        String(FPS),
        "-i",
        path.join(framesDir, "f_%05d.jpg"),
        "-vf",
        "scale=1280:800:flags=lanczos",
        "-c:v",
        "libx264",
        "-preset",
        "slow",
        "-crf",
        "24",
        "-pix_fmt",
        "yuv420p",
        "-movflags",
        "+faststart",
        mp4Out,
      ],
      { stdio: "inherit" },
    );
    if (mp4Res.status !== 0) throw new Error("ffmpeg MP4 encode failed");

    const palRes = spawnSync(
      "ffmpeg",
      [
        "-y",
        "-i",
        mp4Out,
        "-vf",
        "fps=10,scale=960:-1:flags=lanczos,palettegen=stats_mode=diff",
        palettePath,
      ],
      { stdio: "inherit" },
    );
    if (palRes.status !== 0) throw new Error("ffmpeg palettegen failed");

    const gifRes = spawnSync(
      "ffmpeg",
      [
        "-y",
        "-i",
        mp4Out,
        "-i",
        palettePath,
        "-lavfi",
        "fps=10,scale=960:-1:flags=lanczos[x];[x][1:v]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle",
        gifOut,
      ],
      { stdio: "inherit" },
    );
    if (gifRes.status !== 0) throw new Error("ffmpeg GIF encode failed");

    for (const f of ["hero-demo.mp4", "hero-demo.gif", "hero-poster.jpg"]) {
      const sz = (fs.statSync(path.join(ASSETS_DIR, f)).size / 1024).toFixed(1);
      console.log(`  Built docs/assets/${f} (${sz} KB)`);
    }
  } finally {
    cdp?.close();
    try { chromeProc?.kill("SIGKILL"); } catch {}
    try { serverProc?.kill("SIGTERM"); } catch {}
    fs.rmSync(workRoot, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
