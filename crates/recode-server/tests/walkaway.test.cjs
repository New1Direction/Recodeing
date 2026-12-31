"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const fs = require("node:fs");
const vm = require("node:vm");

const drawer = require("../ui/walkaway-drawer.js");

test("the scripts of Background runs parse and stay small", () => {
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

test("a run says what it spent and what it was kept from in plain words", () => {
  assert.equal(drawer.formatMicroUsd(1840000), "$1.84");
  assert.equal(drawer.formatMicroUsd(100000), "$0.10");
  assert.equal(drawer.formatMicroUsd(null), "unknown");

  assert.equal(
    drawer.formatFuseHeader({ spent_micro_usd: 1840000, cap_micro_usd: 5000000 }),
    "$1.84 of $5.00"
  );
  assert.equal(
    drawer.formatEgressPill({ egress_allowed: 1, egress_blocked: 1, gate_blocked: 0 }),
    "1 request allowed, 1 blocked"
  );
  assert.equal(
    drawer.formatEgressPill({ egress_allowed: 3, egress_blocked: 2, gate_blocked: 1 }),
    "3 requests allowed, 2 blocked, 1 command refused"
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
  assert.ok(svg.includes("<polyline") && svg.includes("var(--amber)"));
});

test("the race panel says what the tests said, and crowns nobody before there is a winner", () => {
  global.window = { RecodeWalkAwayDrawer: drawer };
  const proof = require("../ui/walkaway-proof.js");
  const panel = (arms) => {
    const part = { addEventListener() {}, setAttribute() {}, getAttribute: () => "" };
    const container = { innerHTML: "", querySelector: () => part, querySelectorAll: () => [] };
    const arm = { provider: "claude", model: "m", tests_passed: 0, tests_failed: 0, duration_ms: 1, diff_added: 1, diff_removed: 0 };
    const race = { race_id: "r", arms: arms.map((own, at) => ({ ...arm, run_id: `wa-${at}`, ...own })) };
    const card = { tests_status: "not tested", tests_passed: 0, tests_failed: 0, race };
    proof.renderProofCardPanel(container, { id: "wa-0", proof_card: card }, {}, {});
    return container.innerHTML;
  };

  const decided = panel([{ check: "passed", winner: true }, { check: "failed", winner: false }]);
  assert.match(decided, />Winner</);
  assert.match(decided, />tests passed</);
  assert.match(decided, />tests failed</);
  assert.match(decided, /Take this one instead/);
  assert.doesNotMatch(decided, /0 pass/, "a count nobody made is not shown as zero");

  const untested = panel([{ check: "unknown", check_note: "<b>why", winner: true }]);
  assert.match(untested, />Winner, untested</);
  assert.match(untested, />not tested: &lt;b&gt;why</);

  const running = panel([{ check: "passed", winner: false }, { winner: false }]);
  assert.doesNotMatch(running, /Winner/);
  assert.doesNotMatch(running, /instead/i);
});

test("a cost that is not known is not added up as zero", () => {
  const run = (spent) => ({ state: "FAILED", fuse: { spent_micro_usd: spent, cap_micro_usd: 5000000 } });
  assert.match(drawer.renderFleetStatsHtml([run(1000000), run(250000)]), /<strong>\$1\.25<\/strong><\/span>/);
  assert.match(drawer.renderFleetStatsHtml([run(1000000), run(null)]), /<strong>\$1\.00<\/strong> \+ 1 unknown</);
  assert.match(drawer.renderFleetStatsHtml([run(null), run(null)]), /<strong>unknown<\/strong></);
  assert.match(drawer.renderFleetStatsHtml([]), /<strong>\$0\.00<\/strong></);
});

test("a run that ended with an unknown cost did not blow its fuse, and says why it ended", () => {
  global.window = { RecodeWalkAwayDrawer: drawer };
  const proof = require("../ui/walkaway-proof.js");
  const fuse = { spent_micro_usd: null, cap_micro_usd: 5000000, tripped: true, trip_reason: "spend_unknown" };
  const run = { id: "wa-0", title: "t", provider: "claude", model: "m", branch: "b", fuse };
  const page = (own) => proof.renderInspectorHtml({ ...run, ...own }, "proof", 0);

  const failed = page({ state: "FAILED", error_message: "interrupted: <b>" });
  assert.doesNotMatch(failed, /stopped at its spending limit|data-bump-usd/, "it cannot be resumed");
  assert.match(failed, /interrupted: &lt;b&gt;/);
  assert.match(failed, /unknown of \$5\.00/);
  assert.doesNotMatch(page({ state: "COMPLETED" }), /stopped at its spending limit|role="alert"/);
  assert.match(page({ state: "FUSE_BLOWN" }), /It stopped at its spending limit/);
});

test("a run that stopped at its cap can go on only when its cost is known", () => {
  global.window = { RecodeWalkAwayDrawer: drawer };
  const proof = require("../ui/walkaway-proof.js");
  const run = (spent) => ({ id: "wa-0", state: "FUSE_BLOWN", title: "t", provider: "claude", model: "m", branch: "b",
    fuse: { spent_micro_usd: spent, cap_micro_usd: 1000000 } });
  assert.match(proof.renderInspectorHtml(run(1200000), "proof", 0), /data-bump-usd/);
  assert.match(drawer.renderFleetCardHtml(run(1200000)), /data-quick-bump/);
  const unknown = proof.renderInspectorHtml(run(null), "proof", 0);
  assert.doesNotMatch(unknown, /data-bump-usd|wa-custom-bump/, "the server refuses it");
  assert.match(unknown, /cannot go on/);
  assert.doesNotMatch(drawer.renderFleetCardHtml(run(null)), /data-quick-bump/);
});

test("a run that another dashboard is at work on cannot be discarded here", () => {
  global.window = { RecodeWalkAwayDrawer: drawer };
  const proof = require("../ui/walkaway-proof.js");
  const run = { id: "wa-0", state: "RUNNING", title: "t", provider: "claude", model: "m", branch: "b", fuse: {} };
  assert.doesNotMatch(proof.renderInspectorHtml(run, "proof", 0), /id="wa-archive-run" disabled|another dashboard/i);
  const theirs = proof.renderInspectorHtml({ ...run, is_of_another: true }, "proof", 0);
  assert.match(theirs, /id="wa-archive-run" disabled/);
  assert.match(theirs, /another dashboard/i);
});

test("a run whose agent has not said a cost yet shows none, and no line at zero", () => {
  global.window = { RecodeWalkAwayDrawer: drawer };
  const proof = require("../ui/walkaway-proof.js");
  const fuse = { spent_micro_usd: null, cap_micro_usd: 5000000, spend_ticks_micro_usd: [], tripped: false };
  const run = { id: "wa-0", state: "RUNNING", title: "t", provider: "codex", model: "m", branch: "b", fuse };
  for (const page of [drawer.renderFleetCardHtml(run), proof.renderInspectorHtml(run, "proof", 0)]) {
    assert.match(page, /unknown/);
    assert.doesNotMatch(page, /\$0\.00|<polyline/);
  }
  assert.equal(drawer.formatFuseHeader(null), "unknown of unknown");
  const said = { ...run, fuse: { ...fuse, spent_micro_usd: 100000, spend_ticks_micro_usd: [100000] } };
  assert.match(drawer.renderFleetCardHtml(said), /\$0\.10.*<polyline/s);
});

test("a page that is open when a run ends says why", () => {
  const { afterState } = require("../ui/walkaway-proof.js");
  for (const to of ["FAILED", "COMPLETED"]) {
    const shown = { state: "RUNNING", ...afterState({ to, reason: "1 action needed approval" }) };
    assert.deepEqual(shown, { state: to, error_message: "1 action needed approval" });
  }
  assert.deepEqual(afterState({ to: "COMPLETED", reason: null }), { state: "COMPLETED" });
  assert.deepEqual(afterState({ to: "FUSE_BLOWN", reason: "spend_limit" }), { state: "FUSE_BLOWN" });
});

test("an unknown cost is not replaced by an earlier number", () => {
  const { laterFuse } = require("../ui/walkaway-proof.js");
  const fuse = (spent, ticks) => ({ spent_micro_usd: spent, spend_ticks_micro_usd: ticks });
  assert.equal(laterFuse(fuse(900000, [1, 2]), fuse(null, [1])).spent_micro_usd, null);
  assert.equal(laterFuse(fuse(null, []), fuse(900000, [])).spent_micro_usd, 900000);
  // Events can come in the wrong order, and a cost only grows.
  const later = laterFuse(fuse(900000, [1, 2]), fuse(600000, [1]));
  assert.deepEqual([later.spent_micro_usd, later.spend_ticks_micro_usd], [900000, [1, 2]]);
  assert.equal(laterFuse(null, fuse(5, [])).spent_micro_usd, 5);
});

test("a run in a folder without a repository offers no push, but to bring its changes into the folder", () => {
  global.window = { RecodeWalkAwayDrawer: drawer };
  const proof = require("../ui/walkaway-proof.js");
  const finish = (run) => {
    const part = { addEventListener() {}, setAttribute() {}, getAttribute: () => "" };
    const container = { innerHTML: "", querySelector: () => part, querySelectorAll: () => [] };
    const card = { tests_status: "not tested", tests_passed: 0, tests_failed: 0, branch: "recode/x" };
    proof.renderProofCardPanel(container, { id: "wa-0", proof_card: card, ...run }, {}, {});
    return container.innerHTML.slice(container.innerHTML.indexOf("wa-finish-bar"));
  };
  const inFolder = finish({ in_folder: true });
  assert.match(inFolder, />Bring the changes into the folder</);
  assert.doesNotMatch(inFolder, /push|pull request|commit|branch/i);
  assert.match(finish({}), />Commit, push and open a pull request</);
});
