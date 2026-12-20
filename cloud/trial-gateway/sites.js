// Zero-CLI 1-Click Cloud Site Hosting (`/api/sites/publish`, `/s/:slug/*`),
// Shared Multi-User Customer `RecodeDB` (`/app-db/:slug/:col(/:id)`), and
// Owner-Authenticated Customer Records Export (`/api/sites/:slug/export`).
// Pure WinterCG Fetch + KV; zero external dependencies.

const RESERVED_SLUGS = new Set(["api", "v1", "s", "app-db", "admin", "billing", "trial"]);
const MAX_BUNDLE_BYTES = 1536 * 1024;
const MAX_FILES_PER_SITE = 24;
const MAX_ITEMS_PER_COLLECTION = 500;
const MAX_ITEM_BYTES = 32 * 1024;

export function cleanSiteSlug(raw) {
  const s = String(raw || "")
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, "-")
    .replace(/-+/g, "-")
    .replace(/^-|-$/g, "")
    .slice(0, 40);
  if (s.length < 2 || RESERVED_SLUGS.has(s)) return "";
  return s;
}

function cleanCollectionName(raw) {
  const s = String(raw || "").trim().replace(/[^A-Za-z0-9_-]/g, "").slice(0, 40);
  return s || "";
}

function normalizeRelPath(raw) {
  const cleaned = String(raw || "")
    .replace(/\\/g, "/")
    .replace(/^\.?\//, "")
    .trim();
  if (!cleaned || cleaned.includes("..") || cleaned.startsWith("/")) return "";
  return cleaned;
}

function contentTypeFor(relPath) {
  const p = relPath.toLowerCase();
  if (p.endsWith(".html") || p.endsWith(".htm")) return "text/html; charset=utf-8";
  if (p.endsWith(".css")) return "text/css; charset=utf-8";
  if (p.endsWith(".js") || p.endsWith(".mjs")) return "text/javascript; charset=utf-8";
  if (p.endsWith(".json") || p.endsWith(".webmanifest")) return "application/json; charset=utf-8";
  if (p.endsWith(".svg")) return "image/svg+xml";
  if (p.endsWith(".csv")) return "text/csv; charset=utf-8";
  return "text/plain; charset=utf-8";
}

function buildFallbackCloudSdkJs(slug, origin) {
  return `"use strict";
(() => {
  const slug = ${JSON.stringify(slug)};
  const baseOrigin = ${JSON.stringify(origin)};
  async function call(method, path, body) {
    const headers = body !== undefined ? { "Content-Type": "application/json" } : {};
    const res = await fetch(baseOrigin + path, {
      method,
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.error || ("HTTP " + res.status));
    return data;
  }
  globalThis.RecodeDB = {
    slug,
    mode: () => "cloud",
    collection(name) {
      const col = encodeURIComponent(String(name || "items"));
      const root = "/app-db/" + encodeURIComponent(slug) + "/" + col;
      return {
        async list() { const d = await call("GET", root); return Array.isArray(d.items) ? d.items : []; },
        async insert(doc) { return this.add(doc); },
        async add(doc) { const d = await call("POST", root, doc || {}); return d.item; },
        async update(id, patch) { const d = await call("PATCH", root + "/" + encodeURIComponent(id), patch || {}); return d.item; },
        async remove(id) { return call("DELETE", root + "/" + encodeURIComponent(id)); },
      };
    },
    kv: {
      async get(key, fallback = null) {
        const d = await call("GET", "/app-db/" + encodeURIComponent(slug) + "/_kv/" + encodeURIComponent(key));
        return d.value === undefined || d.value === null ? fallback : d.value;
      },
      async set(key, value) {
        const d = await call("PUT", "/app-db/" + encodeURIComponent(slug) + "/_kv/" + encodeURIComponent(key), { value });
        return d.value;
      },
    },
    subscribe() { return () => {}; },
  };
})();
`;
}

function patchPublishedHtml(html, slug, origin) {
  let out = String(html || "")
    .replace(/src="\/recode-app-sdk\.js"/g, 'src="./recode-app-sdk.js"')
    .replace(/src='\/recode-app-sdk\.js'/g, "src='./recode-app-sdk.js'");
  const bootTag = `<script>globalThis.__RECODE_APP_SLUG__=${JSON.stringify(slug)};globalThis.__RECODE_CLOUD_DB__={kind:"recode_rest",url:${JSON.stringify(origin)}};</script>`;
  const sdkTag = out.includes("recode-app-sdk.js") ? "" : `<script src="./recode-app-sdk.js"></script>`;
  const inject = bootTag + sdkTag;
  if (out.includes("<head>")) {
    out = out.replace("<head>", `<head>${inject}`);
  } else {
    out = inject + out;
  }
  return out;
}

function injectFreeViralBadge(html, env) {
  const raw = String(html || "");
  if (raw.includes('id="recode-viral-pill"')) return raw;
  const href = String(
    (env && env.LANDING_URL) || "https://new1direction.github.io/Recodeing/?ref=built_with_recodeing",
  ).replace(/"/g, "&quot;");
  const snippet =
    `<style>@media print{#recode-viral-pill{display:none!important}}` +
    `#recode-viral-pill{position:fixed;right:14px;bottom:14px;z-index:2147483000;` +
    `display:inline-flex;align-items:center;gap:6px;padding:6px 11px;border-radius:999px;` +
    `background:rgba(13,17,24,.92);border:1px solid rgba(255,255,255,.16);color:#eceef2;` +
    `font:600 11.5px/1.2 -apple-system,BlinkMacSystemFont,system-ui,sans-serif;` +
    `text-decoration:none;box-shadow:0 8px 24px rgba(0,0,0,.35)}` +
    `#recode-viral-pill em{font-style:normal;color:#4ade80}</style>` +
    `<a id="recode-viral-pill" href="${href}" target="_blank" rel="noopener">` +
    `<span>Built with Recodeing</span><em>Make yours free →</em></a>`;
  return raw.includes("</body>") ? raw.replace("</body>", `${snippet}</body>`) : `${raw}${snippet}`;
}

export async function handlePublishSite(req, env, kv, authInfo, jsonResp) {
  const raw = await req.text();
  if (raw.length > MAX_BUNDLE_BYTES) {
    return jsonResp(env, req, 413, { error: "Bundle exceeds 1.5 MB cloud site limit." });
  }
  let body = null;
  try {
    body = JSON.parse(raw);
  } catch {
    return jsonResp(env, req, 400, { error: "Expected JSON publish payload." });
  }

  const slug = cleanSiteSlug(body?.slug);
  if (!slug) {
    return jsonResp(env, req, 400, { error: "Provide a valid 2..40 character site slug (letters, numbers, dashes)." });
  }
  const filesIn = body?.files;
  if (!filesIn || typeof filesIn !== "object") {
    return jsonResp(env, req, 400, { error: "Missing `files` map in publish payload." });
  }

  const existingRaw = await kv.get(`site_meta:${slug}`);
  const existingMeta = existingRaw ? JSON.parse(existingRaw) : null;
  if (existingMeta && existingMeta.owner !== authInfo.ownerKey) {
    return jsonResp(env, req, 403, {
      error: "That site slug is already claimed — choose a unique business name.",
      code: "slug_taken",
    });
  }

  const ownerKey = `owner_sites:${authInfo.ownerKey}`;
  const ownedSlugs = JSON.parse((await kv.get(ownerKey)) || "[]");
  const maxSites = authInfo.isPaid ? 25 : 1;
  if (!ownedSlugs.includes(slug) && ownedSlugs.length >= maxSites) {
    return jsonResp(env, req, 402, {
      error: authInfo.isPaid
        ? "Plan site limit (25 live sites) reached."
        : "Free tier includes 1 live published site. Upgrade to Pro ($20/mo) for unlimited live business apps.",
      code: "free_site_limit",
    });
  }

  const url = new URL(req.url);
  const origin = `${url.protocol}//${url.host}`;
  const cleanFiles = {};
  const entries = Object.entries(filesIn);
  if (entries.length === 0 || entries.length > MAX_FILES_PER_SITE) {
    return jsonResp(env, req, 400, { error: `Expected 1..${MAX_FILES_PER_SITE} files.` });
  }
  for (const [k, v] of entries) {
    const rel = normalizeRelPath(k);
    if (!rel || typeof v !== "string") continue;
    cleanFiles[rel] = rel.endsWith(".html") || rel.endsWith(".htm") ? patchPublishedHtml(v, slug, origin) : v;
  }
  if (!cleanFiles["index.html"]) {
    return jsonResp(env, req, 400, { error: "Bundle must contain `index.html`." });
  }
  if (!cleanFiles["recode-app-sdk.js"]) {
    cleanFiles["recode-app-sdk.js"] = buildFallbackCloudSdkJs(slug, origin);
  }

  const trackedCols = new Set(Array.isArray(existingMeta?.collections) ? existingMeta.collections : []);
  const seedCols = body?.seed?.collections;
  if (seedCols && typeof seedCols === "object") {
    for (const [rawCol, rows] of Object.entries(seedCols)) {
      const col = cleanCollectionName(rawCol);
      if (!col || !Array.isArray(rows)) continue;
      trackedCols.add(col);
      const colKey = `col:${slug}:${col}`;
      const existingRows = await kv.get(colKey);
      if (!existingRows) {
        await kv.put(colKey, JSON.stringify(rows.slice(0, MAX_ITEMS_PER_COLLECTION)));
      }
    }
  }

  const title = String(body?.title || existingMeta?.title || slug).slice(0, 80);
  const meta = {
    slug,
    title,
    owner: authInfo.ownerKey,
    tier: authInfo.tier,
    collections: Array.from(trackedCols),
    updated_unix: Math.floor(Date.now() / 1000),
  };
  await kv.put(`site_meta:${slug}`, JSON.stringify(meta));
  await kv.put(`site_files:${slug}`, JSON.stringify(cleanFiles));
  if (!ownedSlugs.includes(slug)) {
    ownedSlugs.push(slug);
    await kv.put(ownerKey, JSON.stringify(ownedSlugs));
  }

  return jsonResp(env, req, 200, {
    ok: true,
    slug,
    title,
    tier: authInfo.tier,
    files_published: Object.keys(cleanFiles).length,
    url: `${origin}/s/${slug}/`,
    db_url: `${origin}/app-db/${slug}`,
  });
}

export async function handleServePublishedSite(req, env, kv, rawSlug, rawAssetPath) {
  const slug = cleanSiteSlug(rawSlug);
  if (!slug) return new Response("Not found", { status: 404 });
  const [metaRaw, filesRaw] = await Promise.all([
    kv.get(`site_meta:${slug}`),
    kv.get(`site_files:${slug}`),
  ]);
  if (!filesRaw) return new Response("Published site not found", { status: 404 });
  const meta = metaRaw ? JSON.parse(metaRaw) : null;
  const files = JSON.parse(filesRaw);
  const rel = normalizeRelPath(rawAssetPath) || "index.html";
  let content = files[rel];
  if (typeof content !== "string") {
    return new Response("Asset not found", { status: 404 });
  }
  const ctype = contentTypeFor(rel);
  if (ctype.startsWith("text/html") && (!meta || meta.tier === "free")) {
    content = injectFreeViralBadge(content, env);
  }
  return new Response(content, {
    status: 200,
    headers: {
      "Content-Type": ctype,
      "X-Content-Type-Options": "nosniff",
      "Cache-Control": "no-cache",
    },
  });
}

export async function handleSiteAppDb(req, env, kv, rawSlug, rawCol, rawId, jsonResp) {
  const slug = cleanSiteSlug(rawSlug);
  const col = cleanCollectionName(rawCol);
  if (!slug || !col) return jsonResp(env, req, 400, { error: "Invalid slug or collection." });
  const metaRaw = await kv.get(`site_meta:${slug}`);
  if (!metaRaw) return jsonResp(env, req, 404, { error: "Published site not found." });

  if (col === "_kv") {
    const key = cleanCollectionName(rawId);
    if (!key) return jsonResp(env, req, 400, { error: "Missing KV key." });
    const kvKey = `kv:${slug}:${key}`;
    if (req.method === "GET") {
      const saved = await kv.get(kvKey);
      return jsonResp(env, req, 200, { ok: true, key, value: saved ? JSON.parse(saved) : null });
    }
    if (req.method === "PUT") {
      const raw = await req.text();
      if (raw.length > MAX_ITEM_BYTES) return jsonResp(env, req, 413, { error: "KV value too large." });
      const parsed = JSON.parse(raw || "{}");
      const val = parsed && "value" in parsed ? parsed.value : parsed;
      await kv.put(kvKey, JSON.stringify(val));
      return jsonResp(env, req, 200, { ok: true, key, value: val });
    }
    return jsonResp(env, req, 405, { error: "Method not allowed." });
  }

  const colKey = `col:${slug}:${col}`;
  const rows = JSON.parse((await kv.get(colKey)) || "[]");
  if (req.method === "GET") {
    return jsonResp(env, req, 200, { ok: true, items: rows });
  }
  if (req.method === "POST") {
    const raw = await req.text();
    if (raw.length > MAX_ITEM_BYTES) return jsonResp(env, req, 413, { error: "Document too large." });
    const doc = JSON.parse(raw || "{}");
    const now = Math.floor(Date.now() / 1000);
    const id = doc && doc.id ? String(doc.id).slice(0, 64) : `doc_${crypto.randomUUID().slice(0, 8)}`;
    const item = { ...(doc || {}), id, created_at: now, updated_at: now };
    rows.push(item);
    await kv.put(colKey, JSON.stringify(rows.slice(-MAX_ITEMS_PER_COLLECTION)));

    const meta = JSON.parse(metaRaw);
    const cols = Array.isArray(meta.collections) ? meta.collections : [];
    if (!cols.includes(col) && cols.length < 32) {
      cols.push(col);
      meta.collections = cols;
      await kv.put(`site_meta:${slug}`, JSON.stringify(meta));
    }
    return jsonResp(env, req, 200, { ok: true, item });
  }
  if ((req.method === "PATCH" || req.method === "PUT") && rawId) {
    const raw = await req.text();
    if (raw.length > MAX_ITEM_BYTES) return jsonResp(env, req, 413, { error: "Patch too large." });
    const patch = JSON.parse(raw || "{}");
    const hit = rows.find((r) => r && r.id === rawId);
    if (!hit) return jsonResp(env, req, 404, { error: "Item not found." });
    for (const [k, v] of Object.entries(patch || {})) {
      if (k !== "id" && k !== "created_at") hit[k] = v;
    }
    hit.updated_at = Math.floor(Date.now() / 1000);
    await kv.put(colKey, JSON.stringify(rows));
    return jsonResp(env, req, 200, { ok: true, item: hit });
  }
  if (req.method === "DELETE" && rawId) {
    const filtered = rows.filter((r) => !r || r.id !== rawId);
    await kv.put(colKey, JSON.stringify(filtered));
    return jsonResp(env, req, 200, { ok: true, deleted: true });
  }
  return jsonResp(env, req, 405, { error: "Method not allowed." });
}

export async function handleExportSiteData(req, env, kv, rawSlug, authInfo, jsonResp) {
  const slug = cleanSiteSlug(rawSlug);
  if (!slug) return jsonResp(env, req, 400, { error: "Invalid slug." });
  const metaRaw = await kv.get(`site_meta:${slug}`);
  if (!metaRaw) return jsonResp(env, req, 404, { error: "Published site not found." });
  const meta = JSON.parse(metaRaw);
  if (meta.owner !== authInfo.ownerKey) {
    return jsonResp(env, req, 403, { error: "Only the site owner can export customer submissions." });
  }
  const collections = {};
  for (const col of Array.isArray(meta.collections) ? meta.collections : []) {
    collections[col] = JSON.parse((await kv.get(`col:${slug}:${col}`)) || "[]");
  }
  return jsonResp(env, req, 200, {
    ok: true,
    slug,
    title: meta.title || slug,
    updated_unix: meta.updated_unix || 0,
    collections,
  });
}
