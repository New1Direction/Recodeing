"use strict";

// Costs and token counts that are not known are shown as unknown. A Walk Away run on the home page is
// read by the names the server sends (crates/recode-server/src/walkaway_handle.rs).
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { dashboardScript } = require("./page_script.cjs");

const ui = (name) => fs.readFileSync(path.join(__dirname, "../ui", name), "utf8");

/** The home page's reading of a run, as plain data. */
function describe(run) {
  const document = { readyState: "loading", addEventListener() {}, getElementById: () => null };
  const page = vm.createContext({ document, location: { hostname: "127.0.0.1", protocol: "http:" } });
  for (const name of ["dollars.js", "rebot-home.js"]) vm.runInContext(ui(name), page, { filename: name });
  return { ...page.RecodeHomeRuns.describe(run) };
}

test("a run that hit its ceiling needs the person, and its spend is the server's", () => {
  const run = { state: "FUSE_BLOWN", fuse: { spent_micro_usd: 4_990_000, cap_micro_usd: 5_000_000 } };
  assert.deepEqual(describe(run), { state: "FUSE_BLOWN", tone: "wait", active: false, spend: "$4.99 / $5.00" });
});

test("a run with an unknown cost says so", () => {
  const run = { state: "RUNNING", fuse: { spent_micro_usd: null, cap_micro_usd: 5_000_000 } };
  assert.deepEqual(describe(run), { state: "RUNNING", tone: "run", active: true, spend: "unknown / $5.00" });
  assert.equal(describe({ state: "FAILED" }).spend, "unknown / unknown");
});

test("the home page asks for nothing the server does not send", () => {
  assert.deepEqual(describe({ status: "RUNNING" }),
    { state: "unknown", tone: "run", active: false, spend: "unknown / unknown" });
  assert.equal(describe({ state: "COMPLETED", status: "FUSE_BLOWN" }).state, "COMPLETED");
  assert.doesNotMatch(ui("rebot-home.js"), /spend_cents|cap_cents|\br\.status\b/);
});

/** What the page's own showMeter puts on the cost board after a reply. */
function boardAfter(event) {
  const source = dashboardScript();
  const from = source.indexOf("function numberOrUnknown");
  const end = source.indexOf("\n}\n", source.indexOf("function showMeter")) + 3;
  const elements = new Proxy({}, { get: (all, key) => (all[key] ||= { style: {} }) });
  const page = vm.createContext({ ui: elements, latestMeterSnapshot: null, window: {}, event });
  vm.runInContext(`${ui("dollars.js")}\n${source.slice(from, end)}\nshowMeter(event);`, page);
  return { ...page.latestMeterSnapshot };
}

test("the cost board says unknown for a cost or a token count the provider did not give", () => {
  const nothing = boardAfter({ total_usage: {}, total_cost_usd: null });
  assert.deepEqual(nothing, { pct: "--", tokens: "unknown", cost: "unknown" });
  const known = boardAfter({ total_usage: { input_tokens: 1200, output_tokens: 300 }, total_cost_usd: 0.25 });
  assert.deepEqual(known, { pct: "--", tokens: "1.5k", cost: "$0.25" });
  const free = boardAfter({ total_usage: { input_tokens: 0, output_tokens: 0 }, total_cost_usd: 0 });
  assert.deepEqual(free, { pct: "--", tokens: "0", cost: "$0.00" });
  const small = boardAfter({ total_usage: { input_tokens: 1, output_tokens: 1 }, total_cost_usd: 0.0049 });
  assert.equal(small.cost, "$0.0049", "a cost of half a cent is not nothing");
});
