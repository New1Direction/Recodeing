#!/usr/bin/env node
// Captures crisp Retina documentation & landing-page screenshots directly from a real running
// `recode dashboard` server + headless Chrome over loopback CDP + `ffmpeg` (zero npm deps):
//   - docs/assets/looks.jpg (1936x1216 2x2 mosaic: Event Horizon, Koi Pond, Northern Lights, Night Surf)
//   - docs/assets/files-ide.png (1440x900 Pro Dev Files & Editor view)
//   - docs/assets/history-threads.png (1440x900 Parallel isolated Git worktree runs + spend cap receipt)
//   - docs/assets/swarms-graph.png (1440x900 Multi-Agent Swarms Flow & Mentions Graph)
//   - docs/assets/cloud-orbs-and-phone.png (1936x1080 Remote agents window + QR Phone Pairing)
//   - docs/assets/browser-os.png (1440x900 1-row Live Split App Preview + RecodeDB CSV drawer)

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
    const timer = setTimeout(() => reject(new Error(`Timed out waiting for recode dashboard URL: ${buf}`)), 15000);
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

function runFfmpeg(args) {
  const res = spawnSync("ffmpeg", args, { stdio: "pipe" });
  if (res.status !== 0) {
    throw new Error(`ffmpeg failed (${res.status}): ${res.stderr?.toString("utf8") || ""}`);
  }
}

function seedProjectDir(projDir) {
  fs.mkdirSync(path.join(projDir, "src"), { recursive: true });
  fs.mkdirSync(path.join(projDir, "tests"), { recursive: true });
  fs.writeFileSync(
    path.join(projDir, "README.md"),
    "# recode-cache\n\nBounded TTL + LRU cache with token-bucket rate limiting.\n",
  );
  fs.writeFileSync(
    path.join(projDir, "src", "cache.py"),
    [
      "from collections import OrderedDict",
      "import time",
      "",
      "class TtlCache:",
      "    def __init__(self, max_entries: int = 256, ttl_seconds: float = 60.0):",
      "        self._max = max_entries",
      "        self._ttl = ttl_seconds",
      "        self._entries: OrderedDict[str, tuple[float, object]] = OrderedDict()",
      "",
      "    def get(self, key: str, now: float | None = None):",
      "        ts = time.monotonic() if now is None else now",
      "        item = self._entries.get(key)",
      "        if item is None:",
      "            return None",
      "        expires_at, value = item",
      "        if ts >= expires_at:",
      "            self._entries.pop(key, None)",
      "            return None",
      "        self._entries.move_to_end(key)",
      "        return value",
      "",
      "    def set(self, key: str, value: object, now: float | None = None) -> None:",
      "        ts = time.monotonic() if now is None else now",
      "        self._entries[key] = (ts + self._ttl, value)",
      "        self._entries.move_to_end(key)",
      "        while len(self._entries) > self._max:",
      "            self._entries.popitem(last=False)",
      "",
    ].join("\n"),
  );
  fs.writeFileSync(
    path.join(projDir, "src", "rate_limit.py"),
    [
      "import time",
      "",
      "class TokenBucket:",
      "    def __init__(self, rate: float, capacity: int):",
      "        self.rate = rate",
      "        self.capacity = capacity",
      "        self.tokens = float(capacity)",
      "        self.updated_at = time.monotonic()",
      "",
      "    def allow(self, cost: float = 1.0) -> bool:",
      "        now = time.monotonic()",
      "        self.tokens = min(self.capacity, self.tokens + (now - self.updated_at) * self.rate)",
      "        self.updated_at = now",
      "        if self.tokens < cost:",
      "            return False",
      "        self.tokens -= cost",
      "        return True",
      "",
    ].join("\n"),
  );
  fs.writeFileSync(
    path.join(projDir, "tests", "test_cache.py"),
    [
      "from src.cache import TtlCache",
      "",
      "def test_ttl_expiry_and_lru_eviction():",
      "    c = TtlCache(max_entries=2, ttl_seconds=10.0)",
      "    c.set('a', 1, now=0.0)",
      "    c.set('b', 2, now=1.0)",
      "    assert c.get('a', now=2.0) == 1",
      "    c.set('c', 3, now=3.0)",
      "    assert c.get('b', now=4.0) is None",
      "    assert c.get('a', now=15.0) is None",
      "",
    ].join("\n"),
  );
  spawnSync("git", ["init", "-q", "-b", "main"], { cwd: projDir });
  spawnSync("git", ["config", "user.email", "dev@recodeing.local"], { cwd: projDir });
  spawnSync("git", ["config", "user.name", "Recodeing"], { cwd: projDir });
  spawnSync("git", ["add", "-A"], { cwd: projDir });
  spawnSync("git", ["commit", "-q", "-m", "init recode-cache"], { cwd: projDir });
}

async function capturePng(cdp, rawTmpPath, finalOutPath, width = 1440, height = 900) {
  const shot = await cdp.send("Page.captureScreenshot", { format: "png" });
  fs.writeFileSync(rawTmpPath, Buffer.from(shot.data, "base64"));
  runFfmpeg([
    "-y",
    "-i",
    rawTmpPath,
    "-vf",
    `scale=${width}:${height}:flags=lanczos`,
    finalOutPath,
  ]);
}

async function main() {
  const workRoot = fs.mkdtempSync(path.join(os.tmpdir(), "recode-docs-shots-"));
  const projDir = path.join(workRoot, "recode-cache");
  const recodeHome = path.join(workRoot, "recode-home");
  const chromeProfile = path.join(workRoot, "chrome-profile");
  fs.mkdirSync(projDir, { recursive: true });
  fs.mkdirSync(recodeHome, { recursive: true });
  fs.mkdirSync(chromeProfile, { recursive: true });
  fs.mkdirSync(ASSETS_DIR, { recursive: true });
  seedProjectDir(projDir);

  const recodeBin = findRecode();
  const chromeBin = findChrome();

  const serverProc = spawn(recodeBin, ["dashboard", "--project", projDir], {
    cwd: projDir,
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
    console.log(`recode dashboard ready at ${originSlash}`);

    chromeProc = spawn(
      chromeBin,
      [
        "--headless=new",
        "--remote-debugging-port=0",
        `--user-data-dir=${chromeProfile}`,
        "--window-size=1440,900",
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
      width: 1440,
      height: 900,
      deviceScaleFactor: 2,
      mobile: false,
    });

    // Load Builder mode first and connect a clean provider entry so no "Demo mode" banner shows.
    await cdp.send("Page.navigate", { url: `${originSlash}?mode=builder#${hashTok}` });
    await sleep(1800);

    await cdp.eval(`(async () => {
      const tok = sessionStorage.getItem("recode-session-token") || "";
      const headers = { "Content-Type": "application/json" };
      if (tok) headers.Authorization = "Bearer " + tok;
      await fetch("/api/providers/connect", {
        method: "POST",
        headers,
        body: JSON.stringify({ provider: "local", base_url: "http://127.0.0.1:11434/v1", token: "local" }),
      }).catch(() => {});
      await fetch("/api/providers/custom-models", {
        method: "POST",
        headers,
        body: JSON.stringify({ action: "add", provider: "local", model: "claude-opus-5.5", label: "Claude Opus 5.5" }),
      }).catch(() => {});
      const demoBar = document.getElementById("demo-bar");
      if (demoBar) demoBar.hidden = true;
      const livePill = document.getElementById("live-ui-pill");
      if (livePill) livePill.hidden = true;
      document.getElementById("nav-session")?.click();
    })()`);
    await sleep(700);

    // The appearance presets and built-in scenes were removed, so the `[data-preset]` clicks in
    // this script find nothing. Redo these shots with looks before using it again.
    // 1. Capture 4 preset panels for docs/assets/looks.jpg (1936x1216)
    console.log("1/6 Capturing 4-theme mosaic (docs/assets/looks.jpg)...");
    const lookPresets = ["event-horizon", "koi-pond", "northern-lights", "night-surf"];
    const lookFiles = [];
    for (const presetId of lookPresets) {
      await cdp.eval(`(async () => {
        document.getElementById("nav-session")?.click();
        document.getElementById("theme-trigger")?.click();
        await new Promise((r) => setTimeout(r, 320));
        document.querySelector('[data-preset="${presetId}"]')?.click();
        await new Promise((r) => setTimeout(r, 400));
        document.getElementById("theme-close")?.click();
        const demoBar = document.getElementById("demo-bar");
        if (demoBar) demoBar.hidden = true;
        const livePill = document.getElementById("live-ui-pill");
        if (livePill) livePill.hidden = true;
      })()`);
      await sleep(750);
      const rawP = path.join(workRoot, `look-${presetId}-raw.png`);
      const scaledP = path.join(workRoot, `look-${presetId}.png`);
      await capturePng(cdp, rawP, scaledP, 956, 596);
      lookFiles.push(scaledP);
    }
    runFfmpeg([
      "-y",
      "-i", lookFiles[0],
      "-i", lookFiles[1],
      "-i", lookFiles[2],
      "-i", lookFiles[3],
      "-filter_complex",
      "[0:v]pad=968:608:8:8:color=#0b0c10[tl];" +
      "[1:v]pad=968:608:4:8:color=#0b0c10[tr];" +
      "[2:v]pad=968:608:8:4:color=#0b0c10[bl];" +
      "[3:v]pad=968:608:4:4:color=#0b0c10[br];" +
      "[tl][tr][bl][br]xstack=inputs=4:layout=0_0|w0_0|0_h0|w0_h0[out]",
      "-map", "[out]",
      "-q:v", "3",
      path.join(ASSETS_DIR, "looks.jpg"),
    ]);

    // 2. Capture the Remote agents window + QR Phone Pairing (docs/assets/cloud-orbs-and-phone.png)
    console.log("2/6 Capturing remote agents & QR Phone Pairing (docs/assets/cloud-orbs-and-phone.png)...");
    await cdp.eval(`(async () => {
      document.getElementById("theme-trigger")?.click();
      await new Promise((r) => setTimeout(r, 250));
      document.querySelector('[data-preset="midnight-rain"]')?.click();
      await new Promise((r) => setTimeout(r, 300));
      document.getElementById("theme-close")?.click();
      const tok = sessionStorage.getItem("recode-session-token") || "";
      const headers = { "Content-Type": "application/json" };
      if (tok) headers.Authorization = "Bearer " + tok;
      await fetch("/api/orbs", {
        method: "POST",
        headers,
        body: JSON.stringify({
          prompt: "Harden TTL cache eviction & run regression suite",
          driver: "worktree",
          max_usd: 5.0,
        }),
      }).catch(() => {});
      await globalThis.RecodeOrbFleet?.open?.("Implement OAuth PKCE callback & run cargo test --workspace", "orbs");
    })()`);
    await sleep(900);
    const orbRaw = path.join(workRoot, "orb-raw.png");
    const orbHalf = path.join(workRoot, "orb-half.png");
    await capturePng(cdp, orbRaw, orbHalf, 1440, 900);

    await cdp.eval(`(async () => {
      Array.from(document.querySelectorAll("button"))
        .filter((b) => (b.textContent || "").trim() === "Close")
        .forEach((b) => b.click());
      await new Promise((r) => setTimeout(r, 150));
      await globalThis.RecodePhonePair?.openModal?.();
    })()`);
    await sleep(900);
    const phoneRaw = path.join(workRoot, "phone-raw.png");
    const phoneHalf = path.join(workRoot, "phone-half.png");
    await capturePng(cdp, phoneRaw, phoneHalf, 1440, 900);

    // Crop centered modal windows from each 1440x900 capture and place side-by-side (1936x1080)
    runFfmpeg([
      "-y",
      "-i", orbHalf,
      "-i", phoneHalf,
      "-filter_complex",
      "[0:v]crop=920:860:260:20,scale=950:1048:flags=lanczos,pad=968:1080:12:16:color=#0b0c10[l];" +
      "[1:v]crop=920:860:260:20,scale=950:1048:flags=lanczos,pad=968:1080:6:16:color=#0b0c10[r];" +
      "[l][r]hstack=inputs=2[out]",
      "-map", "[out]",
      path.join(ASSETS_DIR, "cloud-orbs-and-phone.png"),
    ]);

    // Close modals and switch to Pro Dev mode for Harness / Files / Background Runs / Swarms shots!
    await cdp.eval(`(async () => {
      Array.from(document.querySelectorAll("button"))
        .filter((b) => (b.textContent || "").trim() === "Close")
        .forEach((b) => b.click());
      await new Promise((r) => setTimeout(r, 150));
      globalThis.RecodeExperienceMode?.setMode?.("dev");
      const demoBar = document.getElementById("demo-bar");
      if (demoBar) demoBar.hidden = true;
      const livePill = document.getElementById("live-ui-pill");
      if (livePill) livePill.hidden = true;
    })()`);
    await sleep(600);

    // 3. Capture Pro Dev Files & Editor IDE (docs/assets/files-ide.png)
    console.log("3/6 Capturing Pro Dev Files & Editor (docs/assets/files-ide.png)...");
    await cdp.eval(`(async () => {
      document.getElementById("nav-files")?.click();
      await new Promise((r) => setTimeout(r, 500));
      globalThis.RecodeStudioHub?.openInEditor?.("src/cache.py", 1);
      const fileRows = Array.from(document.querySelectorAll("#files-view button, #files-view [data-path], #files-view .file-row"));
      const cacheRow = fileRows.find((el) => (el.dataset?.path || el.textContent || "").includes("cache.py"));
      cacheRow?.click();
    })()`);
    await sleep(900);
    await capturePng(cdp, path.join(workRoot, "files-raw.png"), path.join(ASSETS_DIR, "files-ide.png"), 1440, 900);

    // 4. Capture Parallel Isolated Worktree Runs / Background Runs (docs/assets/history-threads.png)
    console.log("4/6 Capturing Parallel Worktree Background Runs (docs/assets/history-threads.png)...");
    await cdp.eval(`(async () => {
      const toolsToggle = document.getElementById("rail-tools-toggle");
      const toolsList = document.getElementById("rail-tools-list");
      if (toolsToggle && toolsList && toolsList.hidden) toolsToggle.click();
      await new Promise((r) => setTimeout(r, 200));
      document.getElementById("nav-walkaway")?.click();
      await new Promise((r) => setTimeout(r, 500));
      document.querySelector('#wa-demo-menu [data-demo="race"]')?.click();
    })()`);
    await sleep(2600);
    await capturePng(cdp, path.join(workRoot, "runs-raw.png"), path.join(ASSETS_DIR, "history-threads.png"), 1440, 900);

    // 5. Capture Multi-Agent Swarms Flow & Mentions Graph (docs/assets/swarms-graph.png)
    console.log("5/6 Capturing Multi-Agent Swarms Graph (docs/assets/swarms-graph.png)...");
    await cdp.eval(`(async () => {
      document.getElementById("nav-swarms")?.click();
      await new Promise((r) => setTimeout(r, 600));
      const loadDemoBtn = Array.from(document.querySelectorAll("#swarms-view button")).find((b) =>
        (b.textContent || "").includes("Load Demo"),
      );
      loadDemoBtn?.click();
      await new Promise((r) => setTimeout(r, 900));
      const graphTab = Array.from(document.querySelectorAll("#swarms-view button")).find(
        (b) => (b.textContent || "").trim() === "Graph",
      );
      graphTab?.click();
    })()`);
    await sleep(1100);
    await capturePng(cdp, path.join(workRoot, "swarms-raw.png"), path.join(ASSETS_DIR, "swarms-graph.png"), 1440, 900);

    // 6. Capture clean 1-row Live Split App Preview + RecodeDB Drawer (docs/assets/browser-os.png)
    console.log("6/6 Capturing 1-row Live Split App Preview + RecodeDB (docs/assets/browser-os.png)...");
    await cdp.eval(`(async () => {
      globalThis.RecodeExperienceMode?.setMode?.("builder");
      document.getElementById("theme-trigger")?.click();
      await new Promise((r) => setTimeout(r, 250));
      document.querySelector('[data-preset="northern-lights"]')?.click();
      await new Promise((r) => setTimeout(r, 300));
      document.getElementById("theme-close")?.click();
      document.getElementById("nav-home")?.click();
      await new Promise((r) => setTimeout(r, 450));
      document.querySelector("#home-view .rebot-starter-tile")?.click();
      await new Promise((r) => setTimeout(r, 750));
      document.getElementById("app-records-csv-btn")?.click();
      const demoBar = document.getElementById("demo-bar");
      if (demoBar) demoBar.hidden = true;
      const livePill = document.getElementById("live-ui-pill");
      if (livePill) livePill.hidden = true;
    })()`);
    await sleep(900);
    await capturePng(cdp, path.join(workRoot, "split-raw.png"), path.join(ASSETS_DIR, "browser-os.png"), 1440, 900);

    for (const f of [
      "looks.jpg",
      "cloud-orbs-and-phone.png",
      "files-ide.png",
      "history-threads.png",
      "swarms-graph.png",
      "browser-os.png",
    ]) {
      const kb = (fs.statSync(path.join(ASSETS_DIR, f)).size / 1024).toFixed(1);
      console.log(`  Built docs/assets/${f} (${kb} KB)`);
    }
  } finally {
    if (cdp) cdp.close();
    if (chromeProc) chromeProc.kill("SIGTERM");
    serverProc.kill("SIGTERM");
    await sleep(250);
    fs.rmSync(workRoot, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
