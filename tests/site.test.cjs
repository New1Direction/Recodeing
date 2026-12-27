// The GitHub Pages site: the landing page at the root, the browser app under app/, and the two
// service workers. scripts/assemble-web.sh lays the site out from files already in the repo, so
// these tests build it into a temp folder without compiling anything or touching the network.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const vm = require("node:vm");
const { spawnSync } = require("node:child_process");
const { dashboardScript } = require("../crates/recode-server/tests/page_script.cjs");

const ROOT = path.join(__dirname, "..");
const INSTALL_COMMAND =
  "curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh";
const HEADLINE = "Give your coding agent a task and walk away.";

let built;
function site() {
  if (built) return built;
  const out = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "recode-site-test-")), "site");
  const r = spawnSync("bash", [path.join(ROOT, "scripts", "assemble-web.sh"), out], {
    encoding: "utf8",
  });
  assert.equal(r.status, 0, r.stderr);
  built = out;
  return out;
}

const localRefs = (html) =>
  [...html.matchAll(/(?:href|src)="([^"#]+)"/g)]
    .map((m) => m[1])
    .filter((ref) => !/^[a-z]+:/.test(ref));

test("the landing page is at the root and the browser app is under app/", () => {
  const out = site();

  const landing = fs.readFileSync(path.join(out, "index.html"), "utf8");
  const app = fs.readFileSync(path.join(out, "app", "index.html"), "utf8");

  assert.match(landing, /<h1[^>]*>[^<]+<\/h1>/);
  assert.match(landing, /href="\.\/app\/"/);
  assert.match(app, /id="composer"/);
  for (const file of ["sw.js", "dashboard.js", "manifest.webmanifest", "wasm/recode_wasm_bg.wasm"]) {
    assert.ok(fs.existsSync(path.join(out, "app", file)), `app/${file}`);
  }
});

test("every file the landing page and the app page point to is in the site", () => {
  const out = site();

  for (const [page, dir] of [["index.html", out], ["app/index.html", path.join(out, "app")]]) {
    const html = fs.readFileSync(path.join(out, page), "utf8");
    for (const ref of localRefs(html)) {
      assert.ok(!ref.startsWith("/"), `${page} uses a root path, which breaks under /Recodeing/: ${ref}`);
      const file = path.join(dir, ref.split("?")[0]);
      assert.ok(fs.existsSync(file) && (fs.statSync(file).isFile() || ref.endsWith("/")), `${page} -> ${ref}`);
    }
  }
});

test("the landing page shows the same install command as install.sh and the README", () => {
  const landing = fs.readFileSync(path.join(site(), "index.html"), "utf8");
  const installSh = fs.readFileSync(path.join(ROOT, "install.sh"), "utf8");
  const readme = fs.readFileSync(path.join(ROOT, "README.md"), "utf8");

  assert.match(landing, /<code id="command">([^<]+)<\/code>/);
  assert.equal(landing.match(/<code id="command">([^<]+)<\/code>/)[1], INSTALL_COMMAND);
  assert.ok(installSh.includes(INSTALL_COMMAND));
  assert.ok(readme.includes(INSTALL_COMMAND));
});

test("the landing page and the README lead with the same sentence", () => {
  const landing = fs.readFileSync(path.join(site(), "index.html"), "utf8");
  const readme = fs.readFileSync(path.join(ROOT, "README.md"), "utf8");

  assert.equal(landing.match(/<h1[^>]*>([^<]+)<\/h1>/)[1], HEADLINE);
  assert.equal(readme.match(/^\*\*(.+)\*\*$/m)[1], HEADLINE);
});

test("the landing page loads nothing from other sites", () => {
  const landing = fs.readFileSync(path.join(site(), "index.html"), "utf8");
  const css = fs.readFileSync(path.join(site(), "landing.css"), "utf8");
  const machinesCss = fs.readFileSync(path.join(site(), "landing-machines.css"), "utf8");

  assert.doesNotMatch(landing, /(?:src|href)="https?:\/\/(?!github\.com\/New1Direction\/Recodeing)/);
  assert.doesNotMatch(css, /url\(\s*["']?https?:/);
  assert.doesNotMatch(machinesCss, /url\(\s*["']?https?:/);
  assert.match(landing, /http-equiv="Content-Security-Policy"/);
});

test("the landing page's hero media is the live walk-away video and its poster, both in the site", () => {
  const landing = fs.readFileSync(path.join(site(), "index.html"), "utf8");
  const media = [...landing.matchAll(/<(?:img|video)\b[^>]*\bsrc="([^"]+)"/g)]
    .map((m) => m[1])
    .filter((src) => src !== "orb.png");
  const poster = landing.match(/<video\b[^>]*\bposter="([^"]+)"/);

  assert.deepEqual(media, ["walkaway-proof.mp4"]);
  assert.ok(poster, "hero video sets a poster image");
  assert.equal(poster[1], "walkaway-proof-receipt.png");
  assert.match(landing, /media-src 'self'/);
  assert.ok(fs.existsSync(path.join(site(), "walkaway-proof.mp4")));
  assert.ok(fs.existsSync(path.join(site(), "walkaway-proof-receipt.png")));
});

// Runs landing.js against a small stand-in for the page.
function runLanding({ search = "", hash = "", clipboard } = {}) {
  const replaced = [];
  const listeners = {};
  const elements = {
    command: { textContent: ` ${INSTALL_COMMAND}\n` },
    copy: {
      textContent: "Copy",
      dataset: {},
      addEventListener: (type, fn) => (listeners[`copy:${type}`] = fn),
    },
    "copy-status": { textContent: "" },
  };
  const win = {
    location: { search, hash, replace: (url) => replaced.push(url) },
    navigator: { clipboard },
    document: {
      readyState: "loading",
      getElementById: (id) => elements[id] || null,
      addEventListener: (type, fn) => (listeners[`doc:${type}`] = fn),
    },
    setTimeout: () => 1,
    clearTimeout: () => {},
    URLSearchParams,
  };
  vm.runInNewContext(fs.readFileSync(path.join(ROOT, "site", "landing.js"), "utf8"), {
    window: win,
    URLSearchParams,
  });
  return { replaced, listeners, elements };
}

test("an old link to the browser app (?mode=web) still opens the app", () => {
  const old = runLanding({ search: "?mode=web", hash: "#files" });
  const plain = runLanding();

  assert.deepEqual(old.replaced, ["./app/?mode=web#files"]);
  assert.deepEqual(plain.replaced, []);
});

test("Copy puts exactly the install command on the clipboard and says so", async () => {
  const copied = [];
  const page = runLanding({ clipboard: { writeText: async (text) => copied.push(text) } });

  page.listeners["doc:DOMContentLoaded"]();
  await page.listeners["copy:click"]();

  assert.deepEqual(copied, [INSTALL_COMMAND]);
  assert.equal(page.elements.copy.textContent, "Copied");
  assert.match(page.elements["copy-status"].textContent, /Copied/);
});

// Loads a service worker script with a stand-in `self` and `caches`, then fires one event.
async function fireWorker(file, type, cacheNames = []) {
  const listeners = {};
  const deleted = [];
  let unregistered = false;
  const self = {
    location: { origin: "https://example.test" },
    registration: { unregister: async () => (unregistered = true) },
    skipWaiting: async () => {},
    clients: { claim: async () => {} },
    addEventListener: (name, fn) => (listeners[name] = fn),
  };
  const caches = {
    keys: async () => cacheNames,
    delete: async (name) => deleted.push(name),
    open: async () => ({ addAll: async () => {}, put: async () => {} }),
  };
  vm.runInNewContext(fs.readFileSync(file, "utf8"), { self, caches, fetch, URL, Promise });
  const waits = [];
  if (listeners[type]) listeners[type]({ waitUntil: (p) => waits.push(p) });
  await Promise.all(waits);
  return { listeners, deleted, unregistered };
}

test("the root's service worker takes over from the app's old one, serves nothing and removes itself", async () => {
  const worker = await fireWorker(path.join(ROOT, "site", "sw.js"), "activate");

  assert.equal(worker.unregistered, true);
  assert.equal(worker.listeners.fetch, undefined);
});

test("the app's service worker deletes only its own old caches, not other sites' on the same origin", async () => {
  const sw = path.join(ROOT, "crates", "recode-server", "ui", "sw.js");
  const current = fs.readFileSync(sw, "utf8").match(/CACHE_NAME = "([^"]+)"/)[1];

  const worker = await fireWorker(sw, "activate", [
    "recodeing-browser-os-v1",
    "another-pages-site",
    current,
  ]);

  assert.deepEqual(worker.deleted, ["recodeing-browser-os-v1"]);
});

test("the app loads its on-demand views from relative paths, so they work under /Recodeing/app/", () => {
  const dashboard = dashboardScript();

  const rootPaths = dashboard.match(/\.(?:src|href) = "\/[\w.-]+\.(?:js|css|mjs)"/g) || [];

  assert.deepEqual(rootPaths, []);
});

// Only ever aimed at a scratch folder: a broken guard must not be able to delete anything real.
test("assemble-web.sh refuses an empty argument or the folder it runs in", () => {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "recode-site-guard-"));
  fs.writeFileSync(path.join(work, "keep.txt"), "keep");

  for (const out of [".", "", work, `${work}/`]) {
    const r = spawnSync("bash", [path.join(ROOT, "scripts", "assemble-web.sh"), out], {
      cwd: work,
      encoding: "utf8",
    });
    assert.notEqual(r.status, 0, JSON.stringify(out));
  }
  assert.equal(fs.readFileSync(path.join(work, "keep.txt"), "utf8"), "keep");
});
