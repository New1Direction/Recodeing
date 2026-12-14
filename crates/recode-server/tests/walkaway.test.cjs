"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const fs = require("node:fs");
const vm = require("node:vm");

const drawer = require("../ui/walkaway-drawer.js");

test("Walk Away UI scripts parse cleanly with valid JS syntax", () => {
  const uiDir = path.join(__dirname, "..", "ui");
  for (const [name, maxBytes] of [
    ["walkaway.js", 10000],
    ["walkaway-drawer.js", 20000],
    ["walkaway-proof.js", 20000],
    ["walkaway-app.js", 32000],
  ]) {
    const src = fs.readFileSync(path.join(uiDir, name), "utf8");
    assert.ok(src.length > 0 && src.length <= maxBytes, `${name} should stay under ${maxBytes} B (got ${src.length})`);
    assert.ok(!src.includes('style="'), `${name} must not emit inline style="..." attributes (blocked by strict style-src 'self' CSP)`);
    // Compiling with vm.Script verifies exact syntax cleanly.
    new vm.Script(src, { filename: name });
  }
});

test("Spend Fuse and Egress Pill formatters match exact HUD chrome contract", () => {
  assert.equal(drawer.formatMicroUsd(1840000), "$1.84");
  assert.equal(drawer.formatMicroUsd(100000), "$0.10");
  assert.equal(drawer.formatMicroUsd(null), "unknown");

  assert.equal(
    drawer.formatFuseHeader({ spent_micro_usd: 1840000, cap_micro_usd: 5000000 }),
    "$1.84 / $5.00 HARD CAP"
  );
  assert.equal(
    drawer.formatEgressPill({ egress_allowed: 1, egress_blocked: 1, gate_blocked: 0 }),
    "orbd: 1 allowed · 1 blocked"
  );
  assert.equal(
    drawer.formatEgressPill({ egress_allowed: 3, egress_blocked: 2, gate_blocked: 1 }),
    "orbd: 3 allowed · 2 blocked · 1 gated"
  );
});

test("Audit Drawer filtering isolates ALLOWED, BLOCKED, GATED and host queries", () => {
  const entries = [
    { source: "orbd", target: "docs.rs", method: "GET", verdict: "ALLOWED", reason: "profile" },
    { source: "orbd", target: "evil.example", method: "CONNECT", verdict: "BLOCKED", reason: "denied" },
    { source: "recode-gate", target: "execute_command", method: "rm -rf /tmp/x", verdict: "GATED", reason: "rule" },
  ];
  assert.equal(drawer.filterAuditEntries(entries, "ALL", "").length, 3);
  assert.equal(drawer.filterAuditEntries(entries, "BLOCKED", "").length, 1);
  assert.equal(drawer.filterAuditEntries(entries, "BLOCKED", "")[0].target, "evil.example");
  assert.equal(drawer.filterAuditEntries(entries, "GATED", "").length, 1);
  assert.equal(drawer.filterAuditEntries(entries, "ALL", "evil").length, 1);
});

test("P4 virtualization window bounds DOM rows for 2000+ streaming lines", () => {
  const win = drawer.computeVirtualWindow(5000, 1000, 400, 20, 10);
  assert.equal(win.totalHeight, 100000);
  assert.equal(win.start, 40);
  assert.equal(win.end, 80);
  assert.equal(win.end - win.start, 40);
});

test("P4 event coalescer merges rapid spend ticks without dropping critical state events across 10 streams", () => {
  const burst = [];
  for (let r = 0; r < 10; r++) {
    const runId = `wa-stream-${r}`;
    for (let i = 0; i < 30; i++) {
      burst.push({ type: "spend_tick", run_id: runId, fuse: { spent_micro_usd: i * 1000 } });
      burst.push({ type: "output_chunk", run_id: runId, text: `line ${i}` });
    }
    burst.push({ type: "state_changed", run_id: runId, to: "COMPLETED" });
  }
  const coalesced = drawer.coalesceEventBatch(burst);
  assert.equal(coalesced.spendTicks.length, 10, "each run keeps only its latest spend tick per frame");
  assert.equal(coalesced.critical.length, 10, "zero critical state transitions dropped");
  assert.equal(coalesced.outputByRun.size, 10);
  assert.equal(coalesced.spendTicks[0].fuse.spent_micro_usd, 29000);

  const svg = drawer.renderSparklineSvg([0, 30000, 60000, 90000], 100000, true);
  assert.ok(svg.includes("<polyline") && svg.includes("#f59e0b"));
});
