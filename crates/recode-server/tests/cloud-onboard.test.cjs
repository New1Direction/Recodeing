"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const UI_DIR = path.join(__dirname, "..", "ui");

test("cloud-onboard.js parses cleanly, uses zero raw HTML, and stays Rebot-branded", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "cloud-onboard.js"), "utf8");
  assert.ok(!src.includes("inner" + "HTML"), "must not use raw HTML injection");
  assert.ok(!/\bpuck\b/i.test(src), "must not contain legacy assistant naming");
  new vm.Script(src, { filename: "cloud-onboard.js" });
});

test("RecodeCloudOnboard generates private ntfy topics and formats ship modes", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "cloud-onboard.js"), "utf8");
  const sandbox = {
    sessionStorage: { getItem: () => "" },
    crypto: require("node:crypto").webcrypto,
    location: { protocol: "https:", origin: "https://box.tail.ts.net" },
    globalThis: null,
  };
  sandbox.globalThis = sandbox;
  const page = vm.createContext(sandbox);
  vm.runInContext(fs.readFileSync(path.join(UI_DIR, "dollars.js"), "utf8"), page, { filename: "dollars.js" });
  vm.runInContext(src, page, { filename: "cloud-onboard.js" });

  const api = sandbox.RecodeCloudOnboard;
  assert.ok(api, "RecodeCloudOnboard must register on globalThis");
  const u1 = api.generatePrivateNtfyUrl();
  const u2 = api.generatePrivateNtfyUrl();
  assert.match(u1, /^https:\/\/ntfy\.sh\/recode-[0-9a-f]{16}$/);
  assert.notEqual(u1, u2, "generated ntfy topics must be unique");
  assert.equal(api.formatShipMode("pr_only"), "PR");
  assert.equal(api.formatShipMode("staged_promote"), "Staged → 1-Tap");
  assert.equal(api.formatShipMode("auto_deploy"), "Auto-Deploy");
  assert.equal(api.formatSpendCap(10), "$10 cap");
  assert.equal(api.formatSpendCap(0.5), "$0.50 cap");
  assert.equal(api.formatSpendCap(null), "No spend cap", "a cap nobody set must not be shown");
});

test("agent-ready ⌘K matches Add Project and Phone Push Alerts in plain English", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "agent-ready.js"), "utf8");
  const sandbox = {
    window: {},
    document: {
      readyState: "loading",
      addEventListener: () => {},
      getElementById: () => null,
      documentElement: { dataset: {} },
      body: { classList: { contains: () => false } },
    },
    localStorage: { getItem: () => null, setItem: () => {} },
    sessionStorage: { getItem: () => "" },
    location: { protocol: "https:", origin: "https://box.tail.ts.net" },
    globalThis: null,
  };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(src, sandbox, { filename: "agent-ready.js" });

  const ar = sandbox.RecodeAgentReady;
  const items = ar.extraCmdkItems();
  const addProj = ar.filterCmdk(items, "add project github");
  assert.ok(addProj.length > 0 && /Add Project/i.test(addProj[0].title));
  const alerts = ar.filterCmdk(items, "phone push alerts ntfy");
  assert.ok(alerts.length > 0 && /Phone Push Alerts/i.test(alerts[0].title));
});
