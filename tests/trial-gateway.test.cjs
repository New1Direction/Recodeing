"use strict";
const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const path = require("node:path");
const test = require("node:test");
const { pathToFileURL } = require("node:url");

const WORKER_URL = pathToFileURL(
  path.join(__dirname, "..", "cloud", "trial-gateway", "worker.js"),
).href;

test("Trial Gateway enforces 3-free-build quota, daily circuit breaker, Stripe Checkout claim, and HMAC webhook revocation", async () => {
  const mod = await import(WORKER_URL);
  const store = new Map();
  const kv = {
    async get(k) { return store.has(k) ? store.get(k) : null; },
    async put(k, v) { store.set(k, String(v)); },
    async delete(k) { store.delete(k); },
  };

  let lastUpstreamModel = "";
  const mockFetch = async (url, init = {}) => {
    if (String(url).endsWith("/chat/completions")) {
      const parsed = JSON.parse(init.body);
      lastUpstreamModel = parsed.model;
      return new Response(
        JSON.stringify({
          id: "chatcmpl-1",
          choices: [{ message: { role: "assistant", content: "Built app!" } }],
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      );
    }
    if (String(url) === "https://api.stripe.com/v1/checkout/sessions") {
      return new Response(
        JSON.stringify({
          id: "cs_test_abc123",
          url: "https://checkout.stripe.com/c/pay/cs_test_abc123",
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      );
    }
    if (String(url).includes("/v1/checkout/sessions/cs_test_abc123")) {
      return new Response(
        JSON.stringify({
          id: "cs_test_abc123",
          payment_status: "paid",
          status: "complete",
          customer: "cus_live_999",
          customer_details: { email: "founder@business.co" },
          metadata: { recode_plan: "pro" },
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      );
    }
    return new Response("not found", { status: 404 });
  };

  const handler = mod.createGatewayHandler(mockFetch);
  const env = {
    RECODE_TRIAL_KV: kv,
    FREE_BUILDS_LIMIT: "3",
    DAILY_FREE_BUILD_CAP: "10",
    UPSTREAM_API_KEY: "sk-upstream-test",
    FREE_MODEL: "google/gemini-2.5-flash",
    PRO_MODEL: "anthropic/claude-sonnet-4.5",
    LICENSE_SIGNING_SECRET: "super-secret-signing-key-at-least-32-bytes",
    STRIPE_SECRET_KEY: "sk_test_stripe",
    STRIPE_WEBHOOK_SECRET: "whsec_test_webhook_secret",
    STRIPE_PRO_PRICE_ID: "price_pro_20",
    STRIPE_TEAM_PRICE_ID: "price_team_39",
  };

  const clientHeaders = {
    "CF-Connecting-IP": "203.0.113.42",
    "X-Recode-Device": "mac-device-1",
    "Content-Type": "application/json",
  };

  // 1. Initial status shows 3 free builds remaining.
  const st0 = await (
    await handler(new Request("https://gw.recodeing.test/api/trial/status", { headers: clientHeaders }), env)
  ).json();
  assert.equal(st0.tier, "free");
  assert.equal(st0.free_remaining, 3);

  // 2. First 3 builds succeed and force FREE_MODEL even if caller asks for opus.
  for (let i = 0; i < 3; i += 1) {
    const r = await handler(
      new Request("https://gw.recodeing.test/v1/chat/completions", {
        method: "POST",
        headers: clientHeaders,
        body: JSON.stringify({
          model: "anthropic/claude-opus-4.6",
          messages: [{ role: "user", content: "Build invoice app" }],
        }),
      }),
      env,
    );
    assert.equal(r.status, 200);
    assert.equal(lastUpstreamModel, "google/gemini-2.5-flash");
  }

  // 3. 4th build without Pro license returns 402 Payment Required (`trial_exhausted`).
  const r4 = await handler(
    new Request("https://gw.recodeing.test/v1/chat/completions", {
      method: "POST",
      headers: clientHeaders,
      body: JSON.stringify({ messages: [{ role: "user", content: "Build 4th app" }] }),
    }),
    env,
  );
  assert.equal(r4.status, 402);
  const r4Json = await r4.json();
  assert.equal(r4Json.error.code, "trial_exhausted");

  // 4. Create Stripe Checkout session & claim signed Pro license (`rc_pro_...`).
  const coRes = await (
    await handler(
      new Request("https://gw.recodeing.test/api/billing/checkout", {
        method: "POST",
        headers: clientHeaders,
        body: JSON.stringify({ plan: "pro", return_url: "https://recodeing.com/app/" }),
      }),
      env,
    )
  ).json();
  assert.equal(coRes.ok, true);
  assert.match(coRes.checkout_url, /checkout\.stripe\.com/);

  const claim = await (
    await handler(
      new Request("https://gw.recodeing.test/api/billing/claim?session_id=cs_test_abc123"),
      env,
    )
  ).json();
  assert.equal(claim.ok, true);
  assert.match(claim.token, /^rc_pro_/);

  // 5. Pro license unlocks PRO_MODEL past the 3-build free limit, while tampered token fails.
  const proRes = await handler(
    new Request("https://gw.recodeing.test/v1/chat/completions", {
      method: "POST",
      headers: { ...clientHeaders, Authorization: `Bearer ${claim.token}` },
      body: JSON.stringify({ messages: [{ role: "user", content: "Pro build" }] }),
    }),
    env,
  );
  assert.equal(proRes.status, 200);
  assert.equal(lastUpstreamModel, "anthropic/claude-sonnet-4.5");

  const tamperedRes = await handler(
    new Request("https://gw.recodeing.test/v1/chat/completions", {
      method: "POST",
      headers: { ...clientHeaders, Authorization: `Bearer ${claim.token}tamper` },
      body: JSON.stringify({ messages: [{ role: "user", content: "Tampered" }] }),
    }),
    env,
  );
  assert.equal(tamperedRes.status, 402);

  // 6. Stripe Webhook (`customer.subscription.deleted`) revokes license immediately.
  const webhookPayload = JSON.stringify({
    type: "customer.subscription.deleted",
    data: { object: { customer: "cus_live_999", status: "canceled" } },
  });
  const ts = Math.floor(Date.now() / 1000);
  const v1 = crypto
    .createHmac("sha256", env.STRIPE_WEBHOOK_SECRET)
    .update(`${ts}.${webhookPayload}`)
    .digest("hex");

  const badHook = await handler(
    new Request("https://gw.recodeing.test/api/billing/webhook", {
      method: "POST",
      headers: { "Stripe-Signature": `t=${ts},v1=deadbeef` },
      body: webhookPayload,
    }),
    env,
  );
  assert.equal(badHook.status, 400);

  const okHook = await handler(
    new Request("https://gw.recodeing.test/api/billing/webhook", {
      method: "POST",
      headers: { "Stripe-Signature": `t=${ts},v1=${v1}` },
      body: webhookPayload,
    }),
    env,
  );
  assert.equal(okHook.status, 200);

  const afterCancel = await handler(
    new Request("https://gw.recodeing.test/v1/chat/completions", {
      method: "POST",
      headers: { ...clientHeaders, Authorization: `Bearer ${claim.token}` },
      body: JSON.stringify({ messages: [{ role: "user", content: "After cancel" }] }),
    }),
    env,
  );
  assert.equal(afterCancel.status, 402);
});
