"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const UI_DIR = path.join(__dirname, "..", "ui");

test("bots-cloud.js and portal-overlay.js parse cleanly and never use innerHTML", () => {
  for (const name of ["bots-cloud.js", "portal-overlay.js"]) {
    const src = fs.readFileSync(path.join(UI_DIR, name), "utf8");
    new vm.Script(src, { filename: name });
    assert.equal(src.includes("innerHTML"), false, `${name} must never use innerHTML`);
    assert.equal(src.includes("outerHTML"), false, `${name} must never use outerHTML`);
  }
});

test("bots-cloud.js registers global cloud panel and composer voice enhancer", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "bots-cloud.js"), "utf8");
  const sandbox = {
    globalThis: {},
    window: {},
    document: { createElement: () => ({ addEventListener: () => {} }) },
    navigator: { language: "en-US" },
  };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(src, sandbox, { filename: "bots-cloud.js" });
  assert.equal(typeof sandbox.RecodeBotsPanels.cloud?.load, "function");
  assert.equal(typeof sandbox.RecodeBotsPanels.cloud?.render, "function");
  assert.equal(sandbox.RecodeBotsPanels.cloud?.global, true);
  assert.equal(typeof sandbox.RecodeBotsPanels.enhanceComposer, "function");
});
