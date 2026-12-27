//! Portable & Multi-User Cloud `RecodeDB` JavaScript SDK (`/recode-app-sdk.js`).
//!
//! Supports three seamless persistence tiers with zero changes to app code:
//! 1. `local`: same-origin `/app-db/{slug}/...` + `EventSource` SSE inside Recodeing Studio.
//! 2. `cloud`: shared multi-user HTTPS persistence via `globalThis.__RECODE_CLOUD_DB__`
//!    (`kind: "recode_rest"` Cloudflare Worker KV / `recode cloud`, or `kind: "supabase"` PostgREST).
//! 3. `portable`: automatic zero-server `localStorage` + `BroadcastChannel` fallback on static hosts.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct CloudDbConfig {
    /// Adapter kind: `"recode_rest"` (Cloudflare Worker KV / Recode REST) or `"supabase"`.
    #[serde(default = "default_cloud_kind")]
    pub kind: String,
    /// Public HTTPS base URL of the Worker, Recode Cloud endpoint, or Supabase project.
    pub url: String,
    /// Optional key or bearer token. Everyone who opens the published app can read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

fn default_cloud_kind() -> String {
    "recode_rest".into()
}

impl CloudDbConfig {
    pub(crate) fn validate(&self) -> Result<Self, &'static str> {
        let kind = self.kind.trim().to_ascii_lowercase();
        if !matches!(kind.as_str(), "recode_rest" | "supabase") {
            return Err("cloud_db.kind must be 'recode_rest' or 'supabase'");
        }
        let url = self.url.trim().trim_end_matches('/').to_owned();
        let valid_scheme = url.starts_with("https://")
            || url.starts_with("http://127.0.0.1")
            || url.starts_with("http://localhost");
        if !valid_scheme || url.len() > 512 || url.chars().any(char::is_control) {
            return Err(
                "cloud_db.url must be an https:// (or localhost) URL without control characters",
            );
        }
        let token = self
            .token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(t) = &token
            && (t.len() > 2048 || t.chars().any(char::is_control))
        {
            return Err("cloud_db.token is invalid or too long");
        }
        if token.as_deref().is_some_and(is_secret_key) {
            return Err(
                "cloud_db.token is a secret key of the database, and everyone who opens the app could read it. Use the `anon` key or a publishable key (`sb_publishable_...`) instead",
            );
        }
        Ok(Self { kind, url, token })
    }
}

/// Whether `key` says itself that everyone may have it: a publishable key of Supabase, or a token (JWT)
/// whose role is `anon`.
pub(crate) fn is_public_key(key: &str) -> bool {
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
    key.bytes().all(is_plain)
        && (key.starts_with("sb_publishable_") || role(key).as_deref() == Some("anon"))
}

/// Whether `key` says itself that it opens the whole database.
fn is_secret_key(key: &str) -> bool {
    let role = role(key);
    key.starts_with("sb_secret_")
        || matches!(role.as_deref(), Some("service_role" | "supabase_admin"))
}

/// The role in a token of the form `HEADER.CLAIMS.SIGNATURE`. The signature is not checked.
fn role(token: &str) -> Option<String> {
    let mut parts = token.split('.');
    let (_, claims, _) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let claims = URL_SAFE_NO_PAD.decode(claims).ok()?;
    let claims: Value = serde_json::from_slice(&claims).ok()?;
    Some(claims.get("role")?.as_str()?.to_owned())
}

pub(crate) const CLOUDFLARE_WORKER_KV_JS: &str = r#"export default {
  async fetch(request, env) {
    const cors = {
      "access-control-allow-origin": "*",
      "access-control-allow-methods": "GET,POST,PUT,PATCH,DELETE,OPTIONS",
      "access-control-allow-headers": "content-type,authorization",
    };
    if (request.method === "OPTIONS") return new Response(null, { status: 204, headers: cors });
    const json = (data, status = 200) =>
      new Response(JSON.stringify(data), { status, headers: { ...cors, "content-type": "application/json" } });
    const url = new URL(request.url);
    const parts = url.pathname.split("/").filter(Boolean);
    if (parts[0] !== "app-db" || parts.length < 3) return json({ ok: true, adapter: "recode-worker-kv" });
    const [, slug, col, id] = parts;
    if (col === "_kv" && id) {
      const kvKey = `kv:${slug}:${id}`;
      if (request.method === "GET") {
        const raw = await env.RECODE_KV.get(kvKey);
        return json({ ok: true, key: id, value: raw ? JSON.parse(raw) : null });
      }
      if (request.method === "PUT") {
        const body = await request.json().catch(() => ({}));
        const val = body && "value" in body ? body.value : body;
        await env.RECODE_KV.put(kvKey, JSON.stringify(val));
        return json({ ok: true, key: id, value: val });
      }
    }
    const colKey = `col:${slug}:${col}`;
    const rows = JSON.parse((await env.RECODE_KV.get(colKey)) || "[]");
    if (request.method === "GET") return json({ ok: true, items: rows });
    if (request.method === "POST") {
      const doc = await request.json().catch(() => ({}));
      const now = Math.floor(Date.now() / 1000);
      const item = { ...doc, id: doc.id ? String(doc.id) : `doc_${crypto.randomUUID().slice(0, 8)}`, created_at: now, updated_at: now };
      rows.push(item);
      await env.RECODE_KV.put(colKey, JSON.stringify(rows.slice(-500)));
      return json({ ok: true, item });
    }
    if (request.method === "PATCH" && id) {
      const patch = await request.json().catch(() => ({}));
      const hit = rows.find((r) => r && r.id === id);
      if (!hit) return json({ error: "not_found" }, 404);
      for (const [k, v] of Object.entries(patch)) if (k !== "id" && k !== "created_at") hit[k] = v;
      hit.updated_at = Math.floor(Date.now() / 1000);
      await env.RECODE_KV.put(colKey, JSON.stringify(rows));
      return json({ ok: true, item: hit });
    }
    if (request.method === "DELETE" && id) {
      await env.RECODE_KV.put(colKey, JSON.stringify(rows.filter((r) => !r || r.id !== id)));
      return json({ ok: true, deleted: true });
    }
    return json({ error: "method_not_allowed" }, 405);
  }
};
"#;

pub(crate) const SUPABASE_SCHEMA_SQL: &str = "\
create table if not exists public.recode_app_db (
  slug text not null,
  collection text not null,
  item_id text not null,
  payload jsonb not null,
  updated_at bigint not null default (extract(epoch from now())::bigint),
  primary key (slug, collection, item_id)
);
alter table public.recode_app_db enable row level security;
";

pub(crate) const SDK_JS: &str = r#""use strict";
(() => {
  function detectSlug() {
    const m = /^\/(?:published|s)\/([a-z0-9_-]+)/i.exec(location.pathname || "");
    return m ? m[1] : (globalThis.__RECODE_APP_SLUG__ || "workspace");
  }
  const slug = detectSlug();
  const cloudCfg = globalThis.__RECODE_CLOUD_DB__ && typeof globalThis.__RECODE_CLOUD_DB__.url === "string"
    ? globalThis.__RECODE_CLOUD_DB__
    : null;
  const cloudUrl = cloudCfg ? String(cloudCfg.url).replace(/\/+$/, "") : "";
  const cloudKind = cloudCfg ? String(cloudCfg.kind || "recode_rest") : "";
  const cloudToken = cloudCfg && cloudCfg.token ? String(cloudCfg.token) : "";
  const qKey = new URLSearchParams(location.search || "").get("key") || "";
  const withKey = (p) => (qKey && !cloudUrl ? `${p}${p.includes("?") ? "&" : "?"}key=${encodeURIComponent(qKey)}` : p);
  const STORAGE_KEY = `recode_portable_db_${slug}`;
  const channel = typeof BroadcastChannel !== "undefined" ? new BroadcastChannel(STORAGE_KEY) : null;
  const localListeners = new Set();
  let forceLocal = !cloudUrl && (Boolean(globalThis.__RECODE_STATIC_HOST__) || location.protocol === "file:");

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

  function emitLocal(kind, target, mode) {
    const evt = { slug, kind, target, mode, ts: Math.floor(Date.now() / 1000) };
    localListeners.forEach((fn) => { try { fn(evt); } catch {} });
    try { channel?.postMessage(evt); } catch {}
  }

  function saveLocal(db, kind, target) {
    try { localStorage.setItem(STORAGE_KEY, JSON.stringify(db)); } catch {}
    emitLocal(kind, target, "portable");
  }

  if (channel) {
    channel.onmessage = (ev) => {
      localListeners.forEach((fn) => { try { fn(ev.data); } catch {} });
    };
  }

  async function supaReq(method, query, body, prefer) {
    const headers = { "Content-Type": "application/json" };
    if (cloudToken) {
      headers.apikey = cloudToken;
      headers.Authorization = `Bearer ${cloudToken}`;
    }
    if (prefer) headers.Prefer = prefer;
    const res = await fetch(`${cloudUrl}/rest/v1/recode_app_db${query}`, {
      method,
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    if (!res.ok) throw new Error(`Supabase HTTP ${res.status}`);
    return method === "DELETE" ? {} : await res.json().catch(() => ([]));
  }

  async function req(method, path, body) {
    if (forceLocal) throw Object.assign(new Error("portable_static_mode"), { fallbackLocal: true });
    const headers = {};
    if (body !== undefined) headers["Content-Type"] = "application/json";
    if (cloudUrl && cloudToken) headers.Authorization = `Bearer ${cloudToken}`;
    const targetUrl = cloudUrl ? `${cloudUrl}${path}` : withKey(path);
    let res;
    try {
      res = await fetch(targetUrl, {
        method,
        credentials: cloudUrl ? "omit" : "same-origin",
        headers,
        body: body !== undefined ? JSON.stringify(body) : undefined,
      });
    } catch (netErr) {
      if (!cloudUrl) forceLocal = true;
      throw Object.assign(netErr, { fallbackLocal: true });
    }
    const ctype = (res.headers.get("content-type") || "").toLowerCase();
    if (res.status === 404 || res.status === 405 || !ctype.includes("application/json")) {
      if (!cloudUrl) forceLocal = true;
      throw Object.assign(new Error(`HTTP ${res.status}`), { fallbackLocal: true });
    }
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  globalThis.RecodeDB = {
    slug,
    mode: () => (cloudUrl ? "cloud" : forceLocal ? "portable" : "local"),
    isPortableFallback: () => forceLocal,
    collection(name) {
      const colKey = String(name || "items");
      const col = encodeURIComponent(colKey);
      const base = `/app-db/${encodeURIComponent(slug)}/${col}`;
      return {
        async list() {
          if (cloudUrl && cloudKind === "supabase") {
            const rows = await supaReq("GET", `?slug=eq.${encodeURIComponent(slug)}&collection=eq.${col}&order=updated_at.asc`);
            return Array.isArray(rows) ? rows.map((r) => r.payload) : [];
          }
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
          const now = Math.floor(Date.now() / 1000);
          if (cloudUrl && cloudKind === "supabase") {
            const item = { ...(doc || {}), id: (doc && doc.id) ? String(doc.id) : `doc_${Math.random().toString(36).slice(2, 10)}`, created_at: now, updated_at: now };
            await supaReq("POST", "", { slug, collection: colKey, item_id: item.id, payload: item, updated_at: now }, "return=representation,resolution=merge-duplicates");
            emitLocal("insert", colKey, "cloud");
            return item;
          }
          try {
            const d = await req("POST", base, doc || {});
            if (cloudUrl) emitLocal("insert", colKey, "cloud");
            return d.item;
          } catch (e) {
            if (!e.fallbackLocal) throw e;
            const db = loadLocal();
            const rows = Array.isArray(db.collections[colKey]) ? db.collections[colKey] : (db.collections[colKey] = []);
            const item = { ...(doc || {}), id: (doc && doc.id) ? String(doc.id) : `doc_${Math.random().toString(36).slice(2, 10)}`, created_at: now, updated_at: now };
            rows.push(item);
            saveLocal(db, "insert", colKey);
            return item;
          }
        },
        async update(id, patch) {
          if (cloudUrl && cloudKind === "supabase") {
            const existing = await supaReq("GET", `?slug=eq.${encodeURIComponent(slug)}&collection=eq.${col}&item_id=eq.${encodeURIComponent(id)}`);
            const baseObj = Array.isArray(existing) && existing[0]?.payload ? existing[0].payload : { id };
            const now = Math.floor(Date.now() / 1000);
            const merged = { ...baseObj, ...(patch || {}), id, updated_at: now };
            await supaReq("POST", "", { slug, collection: colKey, item_id: id, payload: merged, updated_at: now }, "return=representation,resolution=merge-duplicates");
            emitLocal("update", colKey, "cloud");
            return merged;
          }
          try {
            const d = await req("PATCH", `${base}/${encodeURIComponent(id)}`, patch || {});
            if (cloudUrl) emitLocal("update", colKey, "cloud");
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
          if (cloudUrl && cloudKind === "supabase") {
            await supaReq("DELETE", `?slug=eq.${encodeURIComponent(slug)}&collection=eq.${col}&item_id=eq.${encodeURIComponent(id)}`);
            emitLocal("delete", colKey, "cloud");
            return { deleted: true };
          }
          try {
            const res = await req("DELETE", `${base}/${encodeURIComponent(id)}`);
            if (cloudUrl) emitLocal("delete", colKey, "cloud");
            return res;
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
        if (cloudUrl && cloudKind === "supabase") {
          const rows = await supaReq("GET", `?slug=eq.${encodeURIComponent(slug)}&collection=eq._kv&item_id=eq.${encodeURIComponent(key)}`);
          const v = Array.isArray(rows) && rows[0]?.payload ? rows[0].payload.value : undefined;
          return v === undefined || v === null ? fallback : v;
        }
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
        if (cloudUrl && cloudKind === "supabase") {
          const now = Math.floor(Date.now() / 1000);
          await supaReq("POST", "", { slug, collection: "_kv", item_id: String(key), payload: { value }, updated_at: now }, "return=representation,resolution=merge-duplicates");
          emitLocal("kv", String(key), "cloud");
          return value;
        }
        try {
          const d = await req("PUT", `/app-db/${encodeURIComponent(slug)}/_kv/${encodeURIComponent(key)}`, { value });
          if (cloudUrl) emitLocal("kv", String(key), "cloud");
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
      let pollTimer = null;
      if (cloudUrl) {
        pollTimer = setInterval(() => {
          if (typeof document === "undefined" || document.visibilityState === "visible") {
            try { onEvent({ slug, kind: "sync_tick", mode: "cloud", ts: Math.floor(Date.now() / 1000) }); } catch {}
          }
        }, 5000);
      } else if (!forceLocal && typeof EventSource !== "undefined") {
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
        if (pollTimer) clearInterval(pollTimer);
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
    cloud_db: Option<&CloudDbConfig>,
) -> String {
    let seed_json = seed
        .and_then(|v| serde_json::to_string(&v).ok())
        .unwrap_or_else(|| "null".into());
    let cloud_expr = match cloud_db.and_then(|c| serde_json::to_string(c).ok()) {
        Some(explicit) => explicit,
        None => "globalThis.__RECODE_CLOUD_DB__ || null".into(),
    };
    let static_expr = if static_only {
        "!globalThis.__RECODE_CLOUD_DB__"
    } else {
        "false"
    };
    format!(
        "globalThis.__RECODE_APP_SLUG__ = globalThis.__RECODE_APP_SLUG__ || {};\nglobalThis.__RECODE_CLOUD_DB__ = {};\nglobalThis.__RECODE_STATIC_HOST__ = {};\nglobalThis.__RECODE_DB_SEED__ = {};\n{}",
        serde_json::to_string(slug).unwrap_or_else(|_| "\"app\"".into()),
        cloud_expr,
        static_expr,
        seed_json,
        SDK_JS
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(claims: &str) -> String {
        let parts = ["{\"alg\":\"HS256\"}", claims, "signature"];
        parts.map(|part| URL_SAFE_NO_PAD.encode(part)).join(".")
    }

    fn checked(token: &str) -> Result<CloudDbConfig, &'static str> {
        let config = CloudDbConfig {
            kind: "supabase".into(),
            url: "https://db.example.invalid".into(),
            token: Some(token.into()),
        };
        config.validate()
    }

    #[test]
    fn a_key_is_public_or_secret_only_by_what_it_says_itself() {
        let anon = token(r#"{"iss":"supabase","role":"anon"}"#);
        let publishable = ["sb", "publishable", "0123456789abcdef"].join("_");
        for key in [&anon, &publishable] {
            assert!(is_public_key(key), "{key}");
            assert!(checked(key).is_ok(), "{key}");
        }

        let service = token(r#"{"iss":"supabase","role":"service_role"}"#);
        let secret = ["sb", "secret", "0123456789abcdef"].join("_");
        for key in [&service, &secret] {
            assert!(!is_public_key(key), "{key}");
            let error = checked(key).unwrap_err();
            assert!(error.contains("`anon` key"), "{error}");
            assert!(error.contains("sb_publishable_"), "{error}");
        }

        // Nothing says what these open. They can still be used, but not where only a public one may be.
        let user = token(r#"{"role":"authenticated"}"#);
        let bare = token(r#"{"sub":"anon"}"#);
        let beside = format!("{anon} {secret}");
        let longer = format!("{anon}.more");
        for key in [
            "a-token-of-a-worker",
            "anon",
            &user,
            &bare,
            &beside,
            &longer,
        ] {
            assert!(!is_public_key(key), "{key}");
            assert!(checked(key).is_ok(), "{key}");
        }
    }
}
