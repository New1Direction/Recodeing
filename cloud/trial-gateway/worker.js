// Recodeing Hosted "First 3 Builds Free" + Stripe $20/mo Pro & $39/seat Business Gateway
// Zero npm dependencies — runs on Cloudflare Workers (or any WinterCG runtime / Node 20+ tests)
// using standard Fetch + WebCrypto (`crypto.subtle`) HMAC-SHA256.

import {
  handleExportSiteData,
  handlePublishSite,
  handleServePublishedSite,
  handleSiteAppDb,
} from "./sites.js";

const enc = new TextEncoder();
const memKv = new Map();

function kvAdapter(env) {
  if (env && env.RECODE_TRIAL_KV) return env.RECODE_TRIAL_KV;
  return {
    async get(k) { return memKv.has(k) ? memKv.get(k) : null; },
    async put(k, v) { memKv.set(k, String(v)); },
    async delete(k) { memKv.delete(k); },
  };
}

function corsHeaders(env, req) {
  const allowed = (env && env.ALLOWED_ORIGIN) || "*";
  const origin = req.headers.get("Origin") || "*";
  const allowOrigin = allowed === "*" ? "*" : origin === allowed ? origin : allowed;
  return {
    "Access-Control-Allow-Origin": allowOrigin,
    "Access-Control-Allow-Methods": "GET, POST, PUT, PATCH, DELETE, OPTIONS",
    "Access-Control-Allow-Headers": "Authorization, Content-Type, X-Recode-Device",
    "Access-Control-Max-Age": "86400",
  };
}

function jsonResp(env, req, status, payload) {
  return new Response(JSON.stringify(payload), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      "Cache-Control": "no-store",
      ...corsHeaders(env, req),
    },
  });
}

function toBase64Url(bytes) {
  let bin = "";
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function fromBase64Url(str) {
  const pad = str.length % 4 === 0 ? "" : "=".repeat(4 - (str.length % 4));
  const b64 = str.replace(/-/g, "+").replace(/_/g, "/") + pad;
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
  return out;
}

function toHex(bytes) {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

function timingSafeEqualStr(a, b) {
  if (typeof a !== "string" || typeof b !== "string" || a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i += 1) {
    diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  }
  return diff === 0;
}

async function sha256Hex(input) {
  const digest = await crypto.subtle.digest("SHA-256", enc.encode(input));
  return toHex(new Uint8Array(digest));
}

async function hmacSha256Bytes(secret, message) {
  const key = await crypto.subtle.importKey(
    "raw",
    enc.encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const sig = await crypto.subtle.sign("HMAC", key, enc.encode(message));
  return new Uint8Array(sig);
}

export async function signLicenseToken(payload, secret) {
  if (!secret || secret.length < 16) throw new Error("LICENSE_SIGNING_SECRET too short");
  const bodyB64 = toBase64Url(enc.encode(JSON.stringify(payload)));
  const sigB64 = toBase64Url(await hmacSha256Bytes(secret, bodyB64));
  return `rc_pro_${bodyB64}.${sigB64}`;
}

export async function verifyLicenseToken(rawToken, secret, kv) {
  if (!rawToken || !secret || !rawToken.startsWith("rc_pro_")) return null;
  const rest = rawToken.slice("rc_pro_".length);
  const dot = rest.indexOf(".");
  if (dot <= 0) return null;
  const bodyB64 = rest.slice(0, dot);
  const sigB64 = rest.slice(dot + 1);
  const expectedSig = toBase64Url(await hmacSha256Bytes(secret, bodyB64));
  if (!timingSafeEqualStr(sigB64, expectedSig)) return null;

  let parsed = null;
  try {
    parsed = JSON.parse(new TextDecoder().decode(fromBase64Url(bodyB64)));
  } catch {
    return null;
  }
  const nowSec = Math.floor(Date.now() / 1000);
  if (!parsed || typeof parsed.exp !== "number" || parsed.exp < nowSec) return null;
  if (parsed.sub && kv) {
    const revoked = await kv.get(`revoked:${parsed.sub}`);
    if (revoked) return null;
  }
  return parsed;
}

export async function verifyStripeWebhookSignature(rawBody, sigHeader, webhookSecret, nowSec) {
  if (!sigHeader || !webhookSecret) return false;
  const parts = sigHeader.split(",").map((p) => p.trim());
  let timestamp = "";
  const v1Sigs = [];
  for (const part of parts) {
    const [k, v] = part.split("=");
    if (k === "t" && v) timestamp = v;
    if (k === "v1" && v) v1Sigs.push(v);
  }
  const tsNum = Number.parseInt(timestamp, 10);
  if (!Number.isFinite(tsNum) || v1Sigs.length === 0) return false;
  const current = nowSec ?? Math.floor(Date.now() / 1000);
  if (Math.abs(current - tsNum) > 300) return false;

  const expectedHex = toHex(await hmacSha256Bytes(webhookSecret, `${timestamp}.${rawBody}`));
  return v1Sigs.some((candidate) => timingSafeEqualStr(candidate, expectedHex));
}

async function clientQuotaKey(req) {
  const ip = req.headers.get("CF-Connecting-IP") || req.headers.get("X-Forwarded-For") || "local";
  const dev = (req.headers.get("X-Recode-Device") || "").slice(0, 64);
  const digest = await sha256Hex(`${ip}::${dev}`);
  return `trial:${digest.slice(0, 32)}`;
}

function bearerToken(req) {
  const h = req.headers.get("Authorization") || "";
  return h.startsWith("Bearer ") ? h.slice(7).trim() : "";
}

function freeLimit(env) {
  return Math.max(1, Number.parseInt(String(env?.FREE_BUILDS_LIMIT || "3"), 10) || 3);
}

function dailyGlobalCap(env) {
  return Math.max(1, Number.parseInt(String(env?.DAILY_FREE_BUILD_CAP || "400"), 10) || 400);
}

function resolveUpstream(env) {
  const key = String(env?.UPSTREAM_API_KEY || "").trim();
  if (key.startsWith("AIza")) {
    return {
      baseUrl: "https://generativelanguage.googleapis.com/v1beta/openai",
      freeModel: "gemini-2.5-flash",
      proModel: "gemini-2.5-pro",
    };
  }
  if (key.startsWith("sk-proj-")) {
    return {
      baseUrl: "https://api.openai.com/v1",
      freeModel: "gpt-4.1-mini",
      proModel: "gpt-4.1",
    };
  }
  return {
    baseUrl: String(env?.UPSTREAM_BASE_URL || "https://openrouter.ai/api/v1").replace(/\/+$/, ""),
    freeModel: env?.FREE_MODEL || "google/gemini-2.5-flash",
    proModel: env?.PRO_MODEL || "anthropic/claude-sonnet-4.5",
  };
}

async function handleStatus(req, env, kv) {
  const tok = bearerToken(req);
  const lic = await verifyLicenseToken(tok, env?.LICENSE_SIGNING_SECRET, kv);
  const limit = freeLimit(env);
  const upstream = resolveUpstream(env);
  const aiReady = Boolean(env?.UPSTREAM_API_KEY);
  if (lic) {
    return jsonResp(env, req, 200, {
      ok: true,
      tier: lic.plan || "pro",
      email: lic.email || null,
      exp: lic.exp,
      free_limit: limit,
      free_used: 0,
      free_remaining: limit,
      ai_ready: aiReady,
      free_model: upstream.freeModel,
      pro_model: upstream.proModel,
      upgrade_available: Boolean(env?.STRIPE_SECRET_KEY),
    });
  }
  const qKey = await clientQuotaKey(req);
  const used = Number.parseInt((await kv.get(qKey)) || "0", 10) || 0;
  return jsonResp(env, req, 200, {
    ok: true,
    tier: "free",
    free_limit: limit,
    free_used: used,
    free_remaining: Math.max(0, limit - used),
    ai_ready: aiReady,
    free_model: upstream.freeModel,
    pro_model: upstream.proModel,
    upgrade_available: Boolean(env?.STRIPE_SECRET_KEY),
  });
}

async function handleModels(req, env) {
  const { freeModel, proModel } = resolveUpstream(env);
  return jsonResp(env, req, 200, {
    object: "list",
    data: [
      { id: freeModel, object: "model", owned_by: "recodeing-trial" },
      { id: proModel, object: "model", owned_by: "recodeing-pro" },
    ],
  });
}

async function handleChatCompletions(req, env, kv, fetchImpl) {
  if (!env?.UPSTREAM_API_KEY) {
    return jsonResp(env, req, 503, {
      error: { code: "gateway_unconfigured", message: "UPSTREAM_API_KEY is not configured." },
    });
  }
  const rawText = await req.text();
  if (rawText.length > 192 * 1024) {
    return jsonResp(env, req, 413, {
      error: { code: "payload_too_large", message: "Request exceeds gateway size cap." },
    });
  }
  let body = null;
  try {
    body = JSON.parse(rawText);
  } catch {
    return jsonResp(env, req, 400, {
      error: { code: "invalid_json", message: "Expected JSON chat completions payload." },
    });
  }

  const tok = bearerToken(req);
  const lic = await verifyLicenseToken(tok, env?.LICENSE_SIGNING_SECRET, kv);
  const limit = freeLimit(env);
  const upstream = resolveUpstream(env);
  let targetModel = upstream.freeModel;
  let maxTokensCap = 4096;

  if (lic) {
    const requested = body.model && !upstream.baseUrl.includes("generativelanguage.googleapis.com") && !upstream.baseUrl.includes("api.openai.com")
      ? body.model
      : "";
    targetModel = requested || upstream.proModel;
    maxTokensCap = 16384;
  } else {
    if (rawText.length > 64 * 1024 || (Array.isArray(body.messages) && body.messages.length > 28)) {
      return jsonResp(env, req, 402, {
        error: {
          code: "trial_context_cap",
          message: "Long sessions require Pro ($20/mo) or connecting your own AI plan.",
        },
      });
    }
    const qKey = await clientQuotaKey(req);
    const used = Number.parseInt((await kv.get(qKey)) || "0", 10) || 0;
    if (used >= limit) {
      return jsonResp(env, req, 402, {
        error: {
          code: "trial_exhausted",
          message: `You have used all ${limit} free instant builds. Upgrade to Pro ($20/mo) or connect your own ChatGPT, Claude, Gemini, or Ollama plan free forever.`,
        },
      });
    }
    const day = new Date().toISOString().slice(0, 10);
    const dayKey = `daily:${day}`;
    const dayUsed = Number.parseInt((await kv.get(dayKey)) || "0", 10) || 0;
    if (dayUsed >= dailyGlobalCap(env)) {
      return jsonResp(env, req, 429, {
        error: {
          code: "daily_trial_cap",
          message: "Daily free trial capacity reached. Connect your own plan/key or upgrade to Pro.",
        },
      });
    }
    await kv.put(qKey, String(used + 1));
    await kv.put(dayKey, String(dayUsed + 1));
  }

  const upstreamBase = upstream.baseUrl;
  const upstreamPayload = {
    ...body,
    model: targetModel,
    max_tokens: Math.min(Number(body.max_tokens || maxTokensCap), maxTokensCap),
  };

  const upstreamRes = await fetchImpl(`${upstreamBase}/chat/completions`, {
    method: "POST",
    headers: {
      Authorization: `Bearer ${env.UPSTREAM_API_KEY}`,
      "Content-Type": "application/json",
      "HTTP-Referer": "https://github.com/New1Direction/Recodeing",
      "X-Title": "Recodeing Studio",
    },
    body: JSON.stringify(upstreamPayload),
  });

  return new Response(upstreamRes.body, {
    status: upstreamRes.status,
    headers: {
      "Content-Type": upstreamRes.headers.get("Content-Type") || "application/json",
      ...corsHeaders(env, req),
    },
  });
}

async function handleCreateCheckout(req, env, fetchImpl) {
  if (!env?.STRIPE_SECRET_KEY) {
    return jsonResp(env, req, 503, { error: "Stripe billing is not configured on this gateway." });
  }
  const body = await req.json().catch(() => ({}));
  const plan = body.plan === "team" ? "team" : "pro";
  const priceId = plan === "team" ? env.STRIPE_TEAM_PRICE_ID : env.STRIPE_PRO_PRICE_ID;
  if (!priceId) {
    return jsonResp(env, req, 400, { error: `Missing Stripe price ID for plan '${plan}'.` });
  }
  const returnBase = String(body.return_url || "https://new1direction.github.io/Recodeing/app/");
  const sep = returnBase.includes("?") ? "&" : "?";
  const successUrl = `${returnBase}${sep}rc_session_id={CHECKOUT_SESSION_ID}`;

  const form = new URLSearchParams();
  form.set("mode", "subscription");
  form.set("line_items[0][price]", priceId);
  form.set("line_items[0][quantity]", String(Math.max(1, Number(body.seats || 1))));
  form.set("success_url", successUrl);
  form.set("cancel_url", returnBase);
  form.set("metadata[recode_plan]", plan);

  const stripeRes = await fetchImpl("https://api.stripe.com/v1/checkout/sessions", {
    method: "POST",
    headers: {
      Authorization: `Bearer ${env.STRIPE_SECRET_KEY}`,
      "Content-Type": "application/x-www-form-urlencoded",
    },
    body: form.toString(),
  });
  const data = await stripeRes.json().catch(() => ({}));
  if (!stripeRes.ok || !data.url) {
    return jsonResp(env, req, 502, { error: data?.error?.message || "Stripe checkout creation failed." });
  }
  return jsonResp(env, req, 200, { ok: true, checkout_url: data.url, session_id: data.id });
}

async function handleClaimSession(req, env, kv, fetchImpl) {
  if (!env?.STRIPE_SECRET_KEY || !env?.LICENSE_SIGNING_SECRET) {
    return jsonResp(env, req, 503, { error: "Billing claim is not configured." });
  }
  const url = new URL(req.url);
  const sessionId = (url.searchParams.get("session_id") || "").trim();
  if (!/^cs_[A-Za-z0-9_]+$/.test(sessionId)) {
    return jsonResp(env, req, 400, { error: "Invalid Stripe session_id." });
  }
  const stripeRes = await fetchImpl(
    `https://api.stripe.com/v1/checkout/sessions/${encodeURIComponent(sessionId)}`,
    { headers: { Authorization: `Bearer ${env.STRIPE_SECRET_KEY}` } },
  );
  const session = await stripeRes.json().catch(() => ({}));
  if (!stripeRes.ok || (session.payment_status !== "paid" && session.status !== "complete")) {
    return jsonResp(env, req, 402, { error: "Checkout session is not paid yet." });
  }
  const plan = session?.metadata?.recode_plan === "team" ? "team" : "pro";
  const customerId = String(session.customer || sessionId);
  const email = session?.customer_details?.email || null;
  await kv.delete(`revoked:${customerId}`);
  const exp = Math.floor(Date.now() / 1000) + 35 * 86400;
  const license = await signLicenseToken({ sub: customerId, email, plan, exp }, env.LICENSE_SIGNING_SECRET);
  return jsonResp(env, req, 200, { ok: true, token: license, plan, email, exp });
}

async function resolveCallerIdentity(req, env, kv) {
  const tok = bearerToken(req);
  const lic = await verifyLicenseToken(tok, env?.LICENSE_SIGNING_SECRET, kv);
  if (lic && lic.sub) {
    return {
      isPaid: true,
      tier: lic.plan || "pro",
      customerId: String(lic.sub),
      ownerKey: `paid:${lic.sub}`,
    };
  }
  const qKey = await clientQuotaKey(req);
  return {
    isPaid: false,
    tier: "free",
    customerId: "",
    ownerKey: `free:${qKey}`,
  };
}

async function handleBillingPortal(req, env, kv, fetchImpl) {
  if (!env?.STRIPE_SECRET_KEY || !env?.LICENSE_SIGNING_SECRET) {
    return jsonResp(env, req, 503, { error: "Stripe billing portal is not configured." });
  }
  const auth = await resolveCallerIdentity(req, env, kv);
  if (!auth.isPaid || !auth.customerId.startsWith("cus_")) {
    return jsonResp(env, req, 401, {
      error: "Active paid Stripe subscription required to open the Customer Billing Portal.",
    });
  }
  const body = await req.json().catch(() => ({}));
  const returnUrl = String(body.return_url || "https://new1direction.github.io/Recodeing/app/");
  const form = new URLSearchParams();
  form.set("customer", auth.customerId);
  form.set("return_url", returnUrl);

  const stripeRes = await fetchImpl("https://api.stripe.com/v1/billing_portal/sessions", {
    method: "POST",
    headers: {
      Authorization: `Bearer ${env.STRIPE_SECRET_KEY}`,
      "Content-Type": "application/x-www-form-urlencoded",
    },
    body: form.toString(),
  });
  const data = await stripeRes.json().catch(() => ({}));
  if (!stripeRes.ok || !data.url) {
    return jsonResp(env, req, 502, {
      error: data?.error?.message || "Could not create Stripe billing portal session.",
    });
  }
  return jsonResp(env, req, 200, { ok: true, portal_url: data.url });
}

async function handleStripeWebhook(req, env, kv) {
  const raw = await req.text();
  const sig = req.headers.get("Stripe-Signature") || "";
  const valid = await verifyStripeWebhookSignature(raw, sig, env?.STRIPE_WEBHOOK_SECRET);
  if (!valid) {
    return jsonResp(env, req, 400, { error: "Invalid Stripe webhook signature." });
  }
  const event = JSON.parse(raw);
  const obj = event?.data?.object || {};
  const customer = obj.customer ? String(obj.customer) : "";
  if (customer) {
    if (
      event.type === "customer.subscription.deleted" ||
      (event.type === "customer.subscription.updated" &&
        !["active", "trialing"].includes(String(obj.status || "")))
    ) {
      await kv.put(`revoked:${customer}`, "1");
    } else if (event.type === "customer.subscription.created" || obj.status === "active") {
      await kv.delete(`revoked:${customer}`);
    }
  }
  return jsonResp(env, req, 200, { received: true });
}

// Site hosting (publish, export, /s/*, /app-db/*) is off unless the worker is
// deployed with SITES_ENABLED = "1". /app-db/* has no caller check of its own,
// so it must not be reachable by default.
const SITE_HOSTING_ROOTS = ["/api/sites", "/s", "/app-db"];
const SITES_ENABLED_VALUE = "1";
const SITES_DISABLED_STATUS = 410;
const SITES_DISABLED_BODY = Object.freeze({
  error: "Publishing live sites is switched off on this gateway.",
  code: "sites_disabled",
});

function isSiteHostingPath(pathname) {
  return SITE_HOSTING_ROOTS.some((root) => pathname === root || pathname.startsWith(`${root}/`));
}

function isSiteHostingEnabled(env) {
  return env.SITES_ENABLED === SITES_ENABLED_VALUE;
}

export function createGatewayHandler(fetchImpl = globalThis.fetch) {
  return async function fetch(req, env = {}) {
    if (req.method === "OPTIONS") {
      return new Response(null, { status: 204, headers: corsHeaders(env, req) });
    }
    const url = new URL(req.url);
    if (isSiteHostingPath(url.pathname) && !isSiteHostingEnabled(env)) {
      return jsonResp(env, req, SITES_DISABLED_STATUS, SITES_DISABLED_BODY);
    }
    const kv = kvAdapter(env);
    if (req.method === "GET" && url.pathname === "/api/trial/status") {
      return handleStatus(req, env, kv);
    }
    if (req.method === "GET" && url.pathname === "/v1/models") {
      return handleModels(req, env);
    }
    if (req.method === "POST" && url.pathname === "/v1/chat/completions") {
      return handleChatCompletions(req, env, kv, fetchImpl);
    }
    if (req.method === "POST" && url.pathname === "/api/billing/checkout") {
      return handleCreateCheckout(req, env, fetchImpl);
    }
    if (req.method === "GET" && url.pathname === "/api/billing/claim") {
      return handleClaimSession(req, env, kv, fetchImpl);
    }
    if (req.method === "POST" && url.pathname === "/api/billing/portal") {
      return handleBillingPortal(req, env, kv, fetchImpl);
    }
    if (req.method === "POST" && url.pathname === "/api/billing/webhook") {
      return handleStripeWebhook(req, env, kv);
    }
    if (req.method === "POST" && url.pathname === "/api/sites/publish") {
      const auth = await resolveCallerIdentity(req, env, kv);
      return handlePublishSite(req, env, kv, auth, jsonResp);
    }
    const exportMatch = /^\/api\/sites\/([A-Za-z0-9_-]+)\/export$/.exec(url.pathname);
    if (req.method === "GET" && exportMatch) {
      const auth = await resolveCallerIdentity(req, env, kv);
      return handleExportSiteData(req, env, kv, exportMatch[1], auth, jsonResp);
    }
    const siteMatch = /^\/s\/([A-Za-z0-9_-]+)(\/.*)?$/.exec(url.pathname);
    if (req.method === "GET" && siteMatch) {
      if (!siteMatch[2]) {
        return new Response(null, { status: 302, headers: { Location: `${url.pathname}/${url.search}` } });
      }
      return handleServePublishedSite(req, env, kv, siteMatch[1], siteMatch[2].slice(1));
    }
    const dbParts = url.pathname.split("/").filter(Boolean);
    if (dbParts[0] === "app-db" && dbParts.length >= 3) {
      return handleSiteAppDb(req, env, kv, dbParts[1], dbParts[2], dbParts[3] || "", jsonResp);
    }
    return jsonResp(env, req, 404, { error: "Not found" });
  };
}

export default {
  fetch: createGatewayHandler(),
};
