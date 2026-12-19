//! Portable `RecodeDB` JavaScript SDK (`/recode-app-sdk.js`) with automatic static-host
//! `localStorage` + `BroadcastChannel` fallback so exported bundles and 1-Click Public Deploys
//! (GitHub Pages, Cloudflare Pages, Vercel, Netlify) work identically with zero backend server.

use serde_json::Value;

pub(crate) const SDK_JS: &str = r#""use strict";
(() => {
  function detectSlug() {
    const m = /^\/published\/([a-z0-9_-]+)/i.exec(location.pathname || "");
    return m ? m[1] : (globalThis.__RECODE_APP_SLUG__ || "workspace");
  }
  const slug = detectSlug();
  const qKey = new URLSearchParams(location.search || "").get("key") || "";
  const withKey = (p) => (qKey ? `${p}${p.includes("?") ? "&" : "?"}key=${encodeURIComponent(qKey)}` : p);
  const STORAGE_KEY = `recode_portable_db_${slug}`;
  const channel = typeof BroadcastChannel !== "undefined" ? new BroadcastChannel(STORAGE_KEY) : null;
  const localListeners = new Set();
  let forceLocal = Boolean(globalThis.__RECODE_STATIC_HOST__) || location.protocol === "file:";

  function loadLocal() {
    try {
      const raw = localStorage.getItem(STORAGE_KEY);
      if (raw) {
        const parsed = JSON.parse(raw);
        if (parsed && typeof parsed === "object") return parsed;
      }
    } catch {}
    const seed = globalThis.__RECODE_DB_SEED__;
    if (seed && typeof seed === "object") {
      return {
        kv: { ...(seed.kv || {}) },
        collections: JSON.parse(JSON.stringify(seed.collections || {})),
      };
    }
    return { kv: {}, collections: {} };
  }

  function saveLocal(db, kind, target) {
    try { localStorage.setItem(STORAGE_KEY, JSON.stringify(db)); } catch {}
    const evt = { slug, kind, target, mode: "portable", ts: Math.floor(Date.now() / 1000) };
    localListeners.forEach((fn) => { try { fn(evt); } catch {} });
    try { channel?.postMessage(evt); } catch {}
  }

  if (channel) {
    channel.onmessage = (ev) => {
      localListeners.forEach((fn) => { try { fn(ev.data); } catch {} });
    };
  }

  async function req(method, path, body) {
    if (forceLocal) throw Object.assign(new Error("portable_static_mode"), { fallbackLocal: true });
    const headers = {};
    if (body !== undefined) headers["Content-Type"] = "application/json";
    let res;
    try {
      res = await fetch(withKey(path), {
        method,
        credentials: "same-origin",
        headers,
        body: body !== undefined ? JSON.stringify(body) : undefined,
      });
    } catch (netErr) {
      forceLocal = true;
      throw Object.assign(netErr, { fallbackLocal: true });
    }
    const ctype = (res.headers.get("content-type") || "").toLowerCase();
    if (res.status === 404 || res.status === 405 || !ctype.includes("application/json")) {
      forceLocal = true;
      throw Object.assign(new Error(`HTTP ${res.status}`), { fallbackLocal: true });
    }
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  globalThis.RecodeDB = {
    slug,
    isPortableFallback: () => forceLocal,
    collection(name) {
      const colKey = String(name || "items");
      const col = encodeURIComponent(colKey);
      const base = `/app-db/${encodeURIComponent(slug)}/${col}`;
      return {
        async list() {
          try {
            const d = await req("GET", base);
            return Array.isArray(d.items) ? d.items : [];
          } catch (e) {
            if (!e.fallbackLocal) throw e;
            const db = loadLocal();
            return Array.isArray(db.collections[colKey]) ? [...db.collections[colKey]] : [];
          }
        },
        async insert(doc) {
          return this.add(doc);
        },
        async add(doc) {
          try {
            const d = await req("POST", base, doc || {});
            return d.item;
          } catch (e) {
            if (!e.fallbackLocal) throw e;
            const db = loadLocal();
            const rows = Array.isArray(db.collections[colKey]) ? db.collections[colKey] : (db.collections[colKey] = []);
            const now = Math.floor(Date.now() / 1000);
            const item = {
              ...(doc || {}),
              id: (doc && doc.id) ? String(doc.id) : `doc_${Math.random().toString(36).slice(2, 10)}`,
              created_at: now,
              updated_at: now,
            };
            rows.push(item);
            saveLocal(db, "insert", colKey);
            return item;
          }
        },
        async update(id, patch) {
          try {
            const d = await req("PATCH", `${base}/${encodeURIComponent(id)}`, patch || {});
            return d.item;
          } catch (e) {
            if (!e.fallbackLocal) throw e;
            const db = loadLocal();
            const rows = Array.isArray(db.collections[colKey]) ? db.collections[colKey] : [];
            const hit = rows.find((r) => r && r.id === id);
            if (!hit) return null;
            for (const [k, v] of Object.entries(patch || {})) {
              if (k !== "id" && k !== "created_at") hit[k] = v;
            }
            hit.updated_at = Math.floor(Date.now() / 1000);
            saveLocal(db, "update", colKey);
            return { ...hit };
          }
        },
        async remove(id) {
          try {
            return await req("DELETE", `${base}/${encodeURIComponent(id)}`);
          } catch (e) {
            if (!e.fallbackLocal) throw e;
            const db = loadLocal();
            const rows = Array.isArray(db.collections[colKey]) ? db.collections[colKey] : [];
            db.collections[colKey] = rows.filter((r) => !r || r.id !== id);
            saveLocal(db, "delete", colKey);
            return { deleted: true };
          }
        },
      };
    },
    kv: {
      async get(key, fallback = null) {
        try {
          const d = await req("GET", `/app-db/${encodeURIComponent(slug)}/_kv/${encodeURIComponent(key)}`);
          return d.value === undefined || d.value === null ? fallback : d.value;
        } catch (e) {
          if (!e.fallbackLocal) throw e;
          const db = loadLocal();
          const v = db.kv[String(key)];
          return v === undefined || v === null ? fallback : v;
        }
      },
      async set(key, value) {
        try {
          const d = await req("PUT", `/app-db/${encodeURIComponent(slug)}/_kv/${encodeURIComponent(key)}`, { value });
          return d.value;
        } catch (e) {
          if (!e.fallbackLocal) throw e;
          const db = loadLocal();
          db.kv[String(key)] = value;
          saveLocal(db, "kv", String(key));
          return value;
        }
      },
    },
    subscribe(onEvent) {
      localListeners.add(onEvent);
      let es = null;
      if (!forceLocal && typeof EventSource !== "undefined") {
        try {
          es = new EventSource(withKey(`/app-db/${encodeURIComponent(slug)}/_events`));
          es.onmessage = (ev) => {
            try { onEvent(JSON.parse(ev.data)); } catch {}
          };
          es.onerror = () => { try { es.close(); } catch {} es = null; };
        } catch {}
      }
      return () => {
        localListeners.delete(onEvent);
        try { es?.close(); } catch {}
      };
    },
  };
})();
"#;

pub(crate) fn build_portable_sdk_bundle(
    slug: &str,
    seed: Option<Value>,
    static_only: bool,
) -> String {
    let seed_json = seed
        .and_then(|v| serde_json::to_string(&v).ok())
        .unwrap_or_else(|| "null".into());
    format!(
        "globalThis.__RECODE_STATIC_HOST__ = {};\nglobalThis.__RECODE_APP_SLUG__ = {};\nglobalThis.__RECODE_DB_SEED__ = {};\n{}",
        if static_only { "true" } else { "false" },
        serde_json::to_string(slug).unwrap_or_else(|_| "\"app\"".into()),
        seed_json,
        SDK_JS
    )
}
