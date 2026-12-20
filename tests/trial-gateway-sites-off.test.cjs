"use strict";
// Site hosting on the trial gateway (publish, /s/*, /app-db/*) is off unless
// the worker is deployed with SITES_ENABLED = "1". These tests pin the "off"
// side: nothing is served, nothing is stored, and the other routes still work.
const assert = require("node:assert/strict");
const path = require("node:path");
const test = require("node:test");
const { pathToFileURL } = require("node:url");

const WORKER_URL = pathToFileURL(
  path.join(__dirname, "..", "cloud", "trial-gateway", "worker.js"),
).href;
const ORIGIN = "https://gw.recodeing.test";
const SLUG = "apex-booking";
const GONE = 410;
const OWNER_HEADERS = {
  "Content-Type": "application/json",
  "X-Recode-Device": "device-owner-1",
  "CF-Connecting-IP": "198.51.100.50",
};

function recordingKv() {
  const store = new Map();
  const writes = [];
  return {
    store,
    writes,
    async get(key) { return store.has(key) ? store.get(key) : null; },
    async put(key, value) { writes.push(`put ${key}`); store.set(key, String(value)); },
    async delete(key) { writes.push(`delete ${key}`); store.delete(key); },
  };
}

function envWith(kv, extra = {}) {
  return {
    RECODE_TRIAL_KV: kv,
    LICENSE_SIGNING_SECRET: "super-secret-signing-key-32-bytes-minimum!!",
    ...extra,
  };
}

async function loadHandler() {
  const mod = await import(WORKER_URL);
  return mod.createGatewayHandler(async () => new Response("not found", { status: 404 }));
}

function request(method, route, body) {
  return new Request(`${ORIGIN}${route}`, {
    method,
    headers: OWNER_HEADERS,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
}

// Publishes one site with a seeded "bookings" table while hosting is on, the
// way a site published before the switch existed would sit in storage.
async function publishOneSite(handler, kv) {
  const res = await handler(
    request("POST", "/api/sites/publish", {
      slug: SLUG,
      title: "Apex HVAC Booking",
      files: { "index.html": "<!doctype html><html><head></head><body><h1>Apex</h1></body></html>" },
      seed: { collections: { bookings: [{ id: "b1", customer: "Maya", status: "Confirmed" }] } },
    }),
    envWith(kv, { SITES_ENABLED: "1" }),
  );
  assert.equal(res.status, 200, "publishing works while SITES_ENABLED is 1");
}

test("a site published earlier is not served once site hosting is off", async () => {
  const handler = await loadHandler();
  const kv = recordingKv();
  await publishOneSite(handler, kv);

  const page = await handler(request("GET", `/s/${SLUG}/`), envWith(kv));
  const bareSlug = await handler(request("GET", `/s/${SLUG}`), envWith(kv));

  assert.equal(page.status, GONE);
  assert.doesNotMatch(await page.text(), /Apex/);
  assert.equal(bareSlug.status, GONE);
});

test("a published site's database cannot be read once site hosting is off", async () => {
  const handler = await loadHandler();
  const kv = recordingKv();
  await publishOneSite(handler, kv);

  const rows = await handler(request("GET", `/app-db/${SLUG}/bookings`), envWith(kv));
  const exported = await handler(request("GET", `/api/sites/${SLUG}/export`), envWith(kv));

  assert.equal(rows.status, GONE);
  assert.doesNotMatch(await rows.text(), /Maya/);
  assert.equal(exported.status, GONE);
});

test("nothing is published or written while site hosting is off", async () => {
  const handler = await loadHandler();
  const kv = recordingKv();
  await publishOneSite(handler, kv);
  const storedBefore = JSON.stringify([...kv.store]);
  kv.writes.length = 0;

  const attempts = [
    request("POST", "/api/sites/publish", { slug: "second-site", files: { "index.html": "<html></html>" } }),
    request("POST", `/app-db/${SLUG}/bookings`, { customer: "Stranger" }),
    request("PATCH", `/app-db/${SLUG}/bookings/b1`, { status: "Cancelled" }),
    request("DELETE", `/app-db/${SLUG}/bookings/b1`),
    request("POST", `/app-db/${SLUG}/__kv/settings`, { open: false }),
  ];
  for (const attempt of attempts) {
    const res = await handler(attempt, envWith(kv));
    assert.equal(res.status, GONE, `${attempt.method} ${new URL(attempt.url).pathname}`);
  }

  assert.deepEqual(kv.writes, []);
  assert.equal(JSON.stringify([...kv.store]), storedBefore);
});

test("site hosting stays off for every SITES_ENABLED value except \"1\"", async () => {
  const handler = await loadHandler();
  const kv = recordingKv();
  await publishOneSite(handler, kv);

  for (const value of [undefined, "", "0", "false", "true", "yes"]) {
    const res = await handler(request("GET", `/s/${SLUG}/`), envWith(kv, { SITES_ENABLED: value }));
    assert.equal(res.status, GONE, `SITES_ENABLED=${JSON.stringify(value)}`);
  }
  const enabled = await handler(request("GET", `/s/${SLUG}/`), envWith(kv, { SITES_ENABLED: "1" }));
  assert.equal(enabled.status, 200);
});

test("the refusal tells the app, in words it can show, that publishing is switched off", async () => {
  const handler = await loadHandler();

  const res = await handler(
    request("POST", "/api/sites/publish", { slug: SLUG, files: {} }),
    envWith(recordingKv()),
  );
  const body = await res.json();

  assert.equal(res.status, GONE);
  assert.equal(body.code, "sites_disabled");
  assert.match(body.error, /switched off/);
});

test("the trial status and model routes still answer while site hosting is off", async () => {
  const handler = await loadHandler();
  const env = envWith(recordingKv());

  const status = await handler(request("GET", "/api/trial/status"), env);
  const models = await handler(request("GET", "/v1/models"), env);

  assert.equal(status.status, 200);
  assert.equal((await status.json()).ok, true);
  assert.equal(models.status, 200);
});
