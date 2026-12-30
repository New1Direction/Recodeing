/**
 * What the browser version of the page (`/Recodeing/app/`) answers for the app that is made in it: a new app with its
 * preview and data, the walk through the changes and the checks. What needs Recodeing on a computer says so.
 */

import { changedFiles } from "./browser_changes";
import {
  getMountedFolderInfo,
  mountRealLocalFolder,
  syncAllWasmToMountedDisk,
  trySynthesizeByokAppHtml,
  unmountLocalFolder,
} from "./browser_studio_live";

export interface StudioV19Context {
  readonly mod: any;
  readonly pathname: string;
  readonly method: string;
  readonly body: Record<string, any>;
  syncOpfs(): Promise<void>;
  replaceOpfs(): Promise<void>;
  setProjectName(name: string): void;
}

function json(data: unknown, status = 200): Response {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "content-type": "application/json; charset=utf-8" },
  });
}

interface AppDbState {
  slug: string;
  collections: Record<string, Array<Record<string, any>>>;
  kv: Record<string, unknown>;
}

const appDb: AppDbState = {
  slug: "studio-app",
  collections: {
    tasks: [
      { id: "tsk-1", title: "Make a first app", done: true },
      { id: "tsk-2", title: "Press a part of the app and say what to change", done: false },
    ],
  },
  kv: { theme: "obsidian", mode: "browser-studio" },
};

let currentPreviewBlobUrl: string | null = null;
const pins: Array<Record<string, any>> = [];
const lessons: Array<Record<string, any>> = [
  {
    id: "les-1",
    rule: "Run commands in the sandbox only, and look at every check before the app is published.",
    scope: "workspace",
    verified: true,
  },
];

function listFiles(mod: any): Array<{ path: string; content: string }> {
  let names: string[] = [];
  try {
    names = JSON.parse(mod.ws_list_files());
  } catch {
    names = [];
  }
  const out: Array<{ path: string; content: string }> = [];
  for (const p of names) {
    try {
      const r = JSON.parse(mod.ws_read_file(p));
      if (r?.ok && typeof r.content === "string") out.push({ path: p, content: r.content });
    } catch {}
  }
  return out;
}

function buildRecodeDbShimScript(slug: string): string {
  const seed = JSON.stringify({ collections: appDb.collections, kv: appDb.kv });
  return `<script>
(() => {
  const KEY = "recode_browser_app_db_" + ${JSON.stringify(slug)};
  let state;
  try { state = JSON.parse(localStorage.getItem(KEY) || "null"); } catch { state = null; }
  if (!state || typeof state !== "object") state = ${seed};
  const subs = new Set();
  const save = (evt) => {
    try { localStorage.setItem(KEY, JSON.stringify(state)); } catch {}
    subs.forEach((fn) => { try { fn(evt); } catch {} });
  };
  window.RecodeDB = {
    collection(name) {
      state.collections[name] = Array.isArray(state.collections[name]) ? state.collections[name] : [];
      return {
        async list() { return [...state.collections[name]]; },
        async insert(doc) {
          const row = { id: "id-" + Math.random().toString(36).slice(2, 8), ...doc };
          state.collections[name].push(row);
          save({ type: "insert", collection: name, item: row });
          return row;
        },
        async add(doc) { return this.insert(doc); },
        async update(id, patch) {
          const hit = state.collections[name].find((r) => r.id === id);
          if (hit) Object.assign(hit, patch);
          save({ type: "update", collection: name, id, item: hit });
          return hit || null;
        },
        async remove(id) {
          state.collections[name] = state.collections[name].filter((r) => r.id !== id);
          save({ type: "remove", collection: name, id });
          return { ok: true };
        }
      };
    },
    kv: {
      async get(k) { return state.kv[k] ?? null; },
      async set(k, v) { state.kv[k] = v; save({ type: "kv", key: k, value: v }); return v; }
    },
    subscribe(fn) { subs.add(fn); return () => subs.delete(fn); }
  };
  let tapOn = false;
  window.addEventListener("message", (ev) => {
    if (ev.data && ev.data.type === "recode-tap-mode") {
      tapOn = Boolean(ev.data.enabled);
      document.documentElement.style.cursor = tapOn ? "crosshair" : "";
    }
  });
  document.addEventListener("click", (ev) => {
    if (!tapOn) return;
    ev.preventDefault();
    ev.stopPropagation();
    const el = ev.target;
    if (!(el instanceof Element)) return;
    const tag = el.tagName.toLowerCase();
    const id = el.id ? "#" + el.id : "";
    const cls = el.className && typeof el.className === "string" ? "." + el.className.trim().split(/\\s+/).slice(0, 2).join(".") : "";
    window.parent.postMessage({
      type: "recode-element-picked",
      selector: tag + id + cls,
      text: (el.textContent || "").trim().slice(0, 90)
    }, "*");
  }, true);
  // Without the file and line: all files of the app are one page here, so the browser would name a line that is in none.
  const tell = (kind, message) => window.parent.postMessage({ type: "recode-runtime-error", entry: { kind, message: String(message) } }, "*");
  window.addEventListener("error", (ev) => { if (ev.message) tell("uncaught_error", ev.message); });
  window.addEventListener("unhandledrejection", (ev) => tell("unhandled_rejection", ev.reason?.message || ev.reason));
})();
</script>`;
}

function buildPreviewBlob(mod: any, slug: string): string {
  const files = listFiles(mod);
  const byPath = new Map(files.map((f) => [f.path, f.content]));
  let html =
    byPath.get("index.html") ||
    `<!doctype html><html><body style="background:#0b0c10;color:#eceef2;font-family:system-ui;padding:24px"><h1>${slug}</h1><p>There is no index.html yet. Write one under Files, or ask for one in the chat.</p></body></html>`;
  const css = byPath.get("styles.css") || byPath.get("style.css") || "";
  const js = byPath.get("app.js") || byPath.get("main.js") || "";
  if (css) {
    html = html.replace(/<link[^>]+href=["']\.?\/?styles?\.css["'][^>]*>/gi, "");
    html = html.replace("</head>", () => `<style>${css}</style></head>`);
  }
  // The app's scripts use its data at once, so it is there before them.
  const shim = buildRecodeDbShimScript(slug);
  const sdk = /<script[^>]+src=["']\/?recode-app-sdk\.js["'][^>]*><\/script>/i;
  if (sdk.test(html)) html = html.replace(sdk, () => shim);
  else if (html.includes("<head>")) html = html.replace("<head>", () => `<head>${shim}`);
  else html = html.replace(/^(\s*<!doctype[^>]*>)?/i, (doctype) => doctype + shim);
  if (js) {
    html = html.replace(/<script[^>]+src=["']\.?\/?(?:app|main)\.js["'][^>]*><\/script>/gi, "");
    html = html.replace("</body>", () => `<script>${js}</script></body>`);
  }
  if (currentPreviewBlobUrl) {
    try { URL.revokeObjectURL(currentPreviewBlobUrl); } catch {}
  }
  currentPreviewBlobUrl = URL.createObjectURL(new Blob([html], { type: "text/html;charset=utf-8" }));
  return currentPreviewBlobUrl;
}

function scaffoldStarterApp(mod: any, title: string, idea: string, slug: string): void {
  const safeTitle = title.replace(/[<>&"]/g, "");
  const safeIdea = (idea || "A list to start from").replace(/[<>&"]/g, "");
  const indexHtml = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>${safeTitle}</title>
  <link rel="stylesheet" href="styles.css" />
  <script src="/recode-app-sdk.js"></script>
</head>
<body>
  <main class="shell">
    <header class="top">
      <div>
        <span class="eyebrow">Made with Recodeing</span>
        <h1>${safeTitle}</h1>
        <p class="sub">${safeIdea}</p>
      </div>
      <span class="pill" id="count-pill">0 items</span>
    </header>
    <form id="add-form" class="bar">
      <input id="item-input" aria-label="New item" placeholder="Water the plants" required />
      <button type="submit">Add item</button>
    </form>
    <section id="list" class="list" aria-live="polite"></section>
  </main>
  <script src="app.js"></script>
</body>
</html>
`;
  const stylesCss = `:root { color-scheme: dark; }
body { margin: 0; background: #0b0c10; color: #eceef2; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif; }
.shell { max-width: 680px; margin: 0 auto; padding: 32px 20px; }
.top { display: flex; justify-content: space-between; align-items: flex-start; gap: 16px; margin-bottom: 22px; }
.eyebrow { display: inline-block; color: #a5b4fc; font: 600 11px/1.4 ui-monospace, SFMono-Regular, monospace; text-transform: uppercase; letter-spacing: 0.08em; }
h1 { margin: 6px 0 6px; font-size: 26px; letter-spacing: -0.025em; }
.sub { margin: 0; color: #9aa0ad; font-size: 14px; }
.pill { padding: 5px 11px; border-radius: 999px; background: rgba(74, 222, 128, 0.12); border: 1px solid rgba(74, 222, 128, 0.32); color: #4ade80; font: 600 12px/1 ui-monospace, monospace; white-space: nowrap; }
.bar { display: flex; gap: 10px; margin-bottom: 18px; }
.bar input { flex: 1; padding: 11px 14px; border-radius: 10px; border: 1px solid rgba(255,255,255,0.12); background: #14151c; color: #eceef2; font-size: 14px; }
.bar button { padding: 11px 16px; border-radius: 10px; border: 0; background: #eceef2; color: #0b0c10; font-weight: 600; cursor: pointer; }
.list { display: grid; gap: 10px; }
.card { display: flex; justify-content: space-between; align-items: center; gap: 12px; padding: 13px 16px; border-radius: 12px; border: 1px solid rgba(255,255,255,0.09); background: #14151c; }
.card.is-done span { text-decoration: line-through; color: #9aa0ad; }
.card button { padding: 5px 10px; border-radius: 8px; border: 1px solid rgba(255,255,255,0.12); background: transparent; color: #a5b4fc; font-size: 12px; cursor: pointer; }
`;
  const appJs = `const col = window.RecodeDB.collection("tasks");
const listEl = document.getElementById("list");
const pillEl = document.getElementById("count-pill");
const formEl = document.getElementById("add-form");
const inputEl = document.getElementById("item-input");

async function render() {
  const rows = await col.list();
  pillEl.textContent = rows.length + (rows.length === 1 ? " item" : " items");
  listEl.replaceChildren();
  for (const item of rows) {
    const row = document.createElement("div");
    row.className = "card" + (item.done ? " is-done" : "");
    const label = document.createElement("span");
    label.textContent = item.title;
    const toggle = document.createElement("button");
    toggle.type = "button";
    toggle.textContent = item.done ? "Not done" : "Done";
    toggle.addEventListener("click", async () => {
      await col.update(item.id, { done: !item.done });
      await render();
    });
    row.append(label, toggle);
    listEl.append(row);
  }
}

formEl.addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const title = inputEl.value.trim();
  if (!title) return;
  inputEl.value = "";
  await col.insert({ title, done: false });
  await render();
});

window.RecodeDB.subscribe(() => { void render(); });
void render();
`;
  mod.ws_write_file("index.html", indexHtml);
  mod.ws_write_file("styles.css", stylesCss);
  mod.ws_write_file("app.js", appJs);
}

/** The part of the app that a file belongs to, in the order in which a reader needs them. */
function chapterOf(path: string): { order: number; chapter: string; narrative: string } {
  const low = path.toLowerCase();
  if (low.includes("test") || low.includes("spec")) return { order: 4, chapter: "Its tests", narrative: "What is checked." };
  if (low.endsWith(".toml") || low.endsWith(".json") || low.endsWith(".yml") || low.endsWith(".md")) {
    return { order: 5, chapter: "Settings and notes", narrative: "What is set, and what is written down." };
  }
  if (low.endsWith(".html") || low.endsWith(".css") || low.includes("ui/")) {
    return { order: 3, chapter: "What it shows", narrative: "What people see of the app." };
  }
  if (low.includes("main.") || low.includes("index.") || low.includes("server.") || low.includes("api")) {
    return { order: 1, chapter: "Where it starts", narrative: "What runs or opens first." };
  }
  return { order: 2, chapter: "What it does", narrative: "What the change does." };
}

/** Looks whether a page keeps its text. No command runs here, so a check with one stays as it is: not looked at. */
function lookAt(pin: Record<string, any>, mod: any): void {
  if (pin.kind !== "web_dom") {
    pin.last_passed = null;
    pin.last_detail = "The browser version does not run this command. Recodeing on your computer does.";
    return;
  }
  const page = listFiles(mod).find((f) => f.path === pin.target);
  const missing = pin.must_contain.filter((text: string) => !page?.content.includes(text));
  pin.last_passed = Boolean(page) && missing.length === 0;
  pin.last_detail = !page ? `There is no ${pin.target}.` : missing.length > 0 ? `${pin.target} does not have: ${missing.join(", ")}` : `${pin.target} has what it should.`;
}

/** What the page cannot do without Recodeing on a computer, and what it says to somebody who asks for it. */
const NEEDS_A_COMPUTER: ReadonlyArray<readonly [string, string]> = [
  ["/api/visual/audit", "The browser version does not look through the app by itself. What goes wrong while you use the app shows under it."],
  ["/api/visual/url-blueprint", "The browser version cannot read other pages. Recodeing on your computer can."],
  ["/api/orbs", "Remote agents start from Recodeing on your computer. The browser version has none."],
  ["/api/phone-pair", "A phone connects to Recodeing on your computer. The browser version has nothing to connect to."],
  ["/api/multiplayer/rooms", "This page runs only in your browser, so others cannot open it. Share from Recodeing on your computer."],
  ["/api/bakeoff", "Two versions side by side need Recodeing on your computer. The browser version makes one at a time."],
  ["/api/ship/", "An app can be published from the Recodeing app, or from the page that recode dashboard opens."],
];

/** What there is of these things here: nothing. */
const NOTHING: Readonly<Record<string, Record<string, unknown>>> = {
  "/api/orbs/status": { active_count: 0, config: { default_driver: "auto" }, drivers: { fly: { ready: false }, ssh_docker: { ready: false }, hosted_fleet: { ready: false }, local_orb: { ready: false } } },
  "/api/orbs": { orbs: [], triggers: [] },
  "/api/phone-pair": { active: false, ticket_active: false, candidates: [], qr_data_urls: {}, paired_devices: [], pending_prompts: 0 },
  "/api/phone-pair/inbox": { prompts: [] },
  "/api/multiplayer/rooms": { rooms: [] },
  "/api/bakeoff": { bakeoffs: [] },
};

export async function handleBrowserStudioV19Api(ctx: StudioV19Context): Promise<Response | null> {
  const { mod, pathname, method, body } = ctx;

  if (method === "GET" && NOTHING[pathname]) return json({ ok: true, ...NOTHING[pathname] });
  const why = NEEDS_A_COMPUTER.find(([route]) => pathname === route || pathname.startsWith(route.endsWith("/") ? route : `${route}/`))?.[1];
  if (why) return json({ ok: false, error: "needs_a_computer", message: why }, 400);

  if (pathname === "/api/apps/create" && method === "POST") {
    const rawName = String(body.name || body.idea || "My app").trim();
    const title = rawName.slice(0, 44) || "My app";
    const slug =
      title.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 28) || "studio-app";
    appDb.slug = slug;
    scaffoldStarterApp(mod, title, String(body.idea || ""), slug);
    const liveHtml = await trySynthesizeByokAppHtml(title, String(body.idea || ""));
    if (liveHtml) {
      mod.ws_write_file("index.html", liveHtml);
    }
    await ctx.syncOpfs();
    await syncAllWasmToMountedDisk(mod);
    ctx.setProjectName(title);
    const previewUrl = buildPreviewBlob(mod, slug);
    return json({
      ok: true,
      slug,
      project_name: title,
      preview_url: previewUrl,
      synthesized_live: Boolean(liveHtml),
      kickoff_prompt: "",
    });
  }

  if (pathname === "/api/browser/disk-folder") {
    if (method === "POST") {
      const act = String(body.action || "mount");
      if (act === "unmount") {
        unmountLocalFolder();
        return json({ ok: true, ...getMountedFolderInfo() });
      }
      if (act === "sync") {
        const written = await syncAllWasmToMountedDisk(mod);
        return json({ ok: true, written, ...getMountedFolderInfo() });
      }
      const mounted = await mountRealLocalFolder(mod, ctx.replaceOpfs, ctx.setProjectName);
      return json({ ...mounted, ...getMountedFolderInfo() }, mounted.ok ? 200 : 400);
    }
    return json({ ok: true, ...getMountedFolderInfo() });
  }

  if (pathname === "/api/browser/byok") {
    const gpu = (globalThis as any).RecodeWebGPU;
    if (method === "POST" && gpu) {
      const cfg = body.clear ? gpu.clearByokConfig() : gpu.setByokConfig(body);
      return json({ ok: true, enabled: cfg.enabled, provider: cfg.provider, model: cfg.model, has_key: Boolean(cfg.apiKey) });
    }
    const cur = gpu?.getByokConfig?.();
    return json({ ok: true, enabled: Boolean(cur?.enabled), provider: cur?.provider || "openrouter", model: cur?.model || "", has_key: Boolean(cur?.apiKey) });
  }

  if (pathname === "/api/apps/preview") {
    return json({ ok: true, preview_url: buildPreviewBlob(mod, appDb.slug) });
  }

  if (pathname === "/api/app-db") {
    const cols = Object.entries(appDb.collections).map(([name, rows]) => ({
      name,
      count: rows.length,
      sample: rows.slice(0, 3),
    }));
    return json({ ok: true, slug: appDb.slug, collections: cols, kv: appDb.kv });
  }

  if (pathname.startsWith("/app-db/") && method === "POST") {
    const parts = pathname.split("/").filter(Boolean);
    const colName = parts[2] || "items";
    appDb.collections[colName] = appDb.collections[colName] || [];
    const item = { id: `row-${Date.now().toString(36)}`, ...body };
    appDb.collections[colName].push(item);
    return json({ ok: true, item });
  }

  if (pathname === "/api/runtime/telemetry") {
    return json({ ok: true, errors: [] });
  }

  if (pathname === "/api/changes/tour/ranges") {
    return json({
      ok: true,
      presets: [{ id: "working", label: "What changed here" }],
    });
  }

  if (pathname === "/api/changes/tour" && method === "POST") {
    const changed = changedFiles(mod);
    // Without a change there is still something to read: how each file begins, which is not shown as new.
    const beginnings = (): typeof changed => listFiles(mod).map(({ path, content }) => {
      const lines = content.split("\n").slice(0, 28).map((line) => ` ${line}`);
      const header = `@@ -1,${lines.length} +1,${lines.length} @@`;
      return { path, status: "M", added: 0, removed: 0, untracked: false, truncated: false, diff: "", hunks: [{ index: 0, header, added: 0, removed: 0, lines }] };
    });
    const steps = (changed.length > 0 ? changed : beginnings())
      .map((file) => ({ file, ...chapterOf(file.path) }))
      .sort((a, b) => a.order - b.order || a.file.path.localeCompare(b.file.path))
      .map(({ file, chapter, narrative }, index) => ({
        ...file,
        step: index + 1,
        chapter,
        anchor_line: 1,
        headline: file.path.slice(file.path.lastIndexOf("/") + 1),
        narrative: changed.length > 0 ? narrative : "How this file begins.",
        symbols: [],
        risks: [],
      }));
    const overview = changed.length > 0
      ? `${steps.length === 1 ? "1 file" : `${steps.length} files`} changed. They stand in the order in which the app uses them, its tests and settings last.`
      : "Nothing has changed yet. This is how each file of the app begins.";
    return json({ ok: true, range: "working", overview, synthesized: false, summary_error: body.synthesize ? "The browser version asks no model for it." : null, steps });
  }

  if (pathname === "/api/pins") {
    if (method === "POST") {
      const target = String(body.target || "index.html");
      const pin = {
        id: `pin-${Math.random().toString(36).slice(2, 8)}`,
        kind: String(body.kind || "web_dom"),
        title: String(body.title || `The page ${target}`),
        target,
        must_contain: Array.isArray(body.must_contain) ? body.must_contain : ["<html"],
      };
      lookAt(pin, mod);
      pins.unshift(pin);
      return json({ ok: true, pin });
    }
    return json({ ok: true, pins });
  }

  if (pathname === "/api/pins/verify" && method === "POST") {
    for (const pin of pins) lookAt(pin, mod);
    return json({ ok: true, pins });
  }

  if (pathname.startsWith("/api/pins/") && method === "DELETE") {
    const id = decodeURIComponent(pathname.slice("/api/pins/".length));
    const idx = pins.findIndex((p) => p.id === id);
    if (idx >= 0) pins.splice(idx, 1);
    return json({ ok: true });
  }

  if (pathname === "/api/lessons") {
    if (method === "POST" && body.rule) {
      const item = {
        id: `les-${Math.random().toString(36).slice(2, 7)}`,
        rule: String(body.rule),
        scope: "workspace",
        verified: true,
      };
      lessons.unshift(item);
      return json({ ok: true, lesson: item, lessons });
    }
    return json({ ok: true, lessons });
  }

  return null;
}
