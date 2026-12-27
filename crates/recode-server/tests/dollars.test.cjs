"use strict";

// How the page writes an amount of dollars (ui/dollars.js). The cases are the ones that Rust's copy
// of the rule is checked against too (crates/recode-core/src/dollars.rs).
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { PARTS, dashboardScript } = require("./page_script.cjs");

const UI = path.join(__dirname, "..", "ui");
const ui = (name) => fs.readFileSync(path.join(UI, name), "utf8");
const { changes, cases } = require("../../recode-tape/tests/recode-dollars-v1.json");
const dollars = require("../ui/dollars.js");

test("amounts are written as the shared cases say", () => {
  assert.ok(cases.length >= 24);
  for (const { micro_usd: amount, ...ways } of cases) {
    assert.equal(Object.keys(ways).length, 4);
    for (const [digits, text] of Object.entries(ways)) assert.equal(dollars.text(amount, digits), text, `${amount} as ${digits}`);
    assert.equal(dollars.text(amount), ways.cents, "cents is what a place gets that asks for nothing");
  }
  for (const { micro_usd: change, cents } of changes) assert.equal(dollars.change(change), cents);
});

test("what is no amount is unknown, and never zero", () => {
  for (const none of [null, undefined, "5", NaN, Infinity, -1, 0.5, 2 ** 53]) {
    assert.equal(dollars.text(none), "unknown", String(none));
    assert.equal(dollars.text(none, "four", "—"), "—");
  }
  assert.equal(dollars.change(null), "unknown");
  assert.throws(() => dollars.text(1, "tenths"), /tenths/);
});

test("dollars become the nearest micro-dollars", () => {
  assert.equal(dollars.micro(2.01), 2_010_000);
  assert.equal(dollars.micro(0), 0);
  assert.equal(dollars.micro(2e-7), 1, "something is not nothing");
  for (const none of [-0.01, NaN, Infinity, "5", null, undefined]) assert.equal(dollars.micro(none), null, String(none));
});

test("the page loads the rule before every script that writes an amount, and keeps it offline", () => {
  const scripts = [...ui("index.html").matchAll(/<script src="\/([^"]+)"/g)].map((match) => match[1]);
  const at = scripts.indexOf("dollars.js");
  assert.ok(at >= 0, "index.html does not load it");
  for (const name of scripts) {
    if (/RecodeDollars/.test(name === "dashboard.js" ? dashboardScript() : ui(name)) && name !== "dollars.js") assert.ok(scripts.indexOf(name) > at, `${name} comes first`);
  }
  assert.ok(ui("sw.js").includes('"./dollars.js"'));
});

/** Scripts that write amounts which are not Recodeing's: prices in a person's own app, and the
    made-up run of the browser preview, which is built from ui/src. */
const NOT_COSTS = ["business-starters.js", "browser_os.js"];

test("no page script writes an amount of its own", () => {
  const found = [];
  for (const name of [...PARTS, ...fs.readdirSync(UI)].filter((file) => file.endsWith(".js") && !NOT_COSTS.includes(file))) {
    ui(name).split("\n").forEach((line, index) => {
      if (/\$\$\{[^}]*\.toFixed\(|["'`]\$["'`]\s*\+/.test(line)) found.push(`${name}:${index + 1}`);
    });
  }
  assert.deepEqual(found, []);
});

test("a small cost is not shown as nothing on the home page, in Walk Away and on the bots' page", () => {
  const drawer = require("../ui/walkaway-drawer.js");
  assert.equal(drawer.formatFuseHeader({ spent_micro_usd: 9000, cap_micro_usd: 2_005_000 }), "$0.0090 / $2.005 HARD CAP");
  const document = { readyState: "loading", addEventListener() {}, getElementById: () => null };
  const page = vm.createContext({ document, location: { hostname: "127.0.0.1", protocol: "http:" } });
  for (const name of ["dollars.js", "rebot-home.js"]) vm.runInContext(ui(name), page, { filename: name });
  const run = page.RecodeHomeRuns.describe({ state: "RUNNING", fuse: { spent_micro_usd: 20, cap_micro_usd: 2_005_000 } });
  assert.equal(run.spend, "<$0.0001 / $2.005");
});
