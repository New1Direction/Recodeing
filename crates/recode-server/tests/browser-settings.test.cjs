"use strict";

// The settings for a model that runs in the browser itself, and for a key that only the browser keeps.
const test = require("node:test");
const assert = require("node:assert/strict");
const { openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();

async function withKey(kept) {
  const saved = [];
  const page = openPage();
  await page.settle();
  page.page.RecodeWebGPU = {
    getByokConfig: () => kept,
    setByokConfig: (next) => { saved.push({ ...next }); return Object.assign(kept, next); },
    clearByokConfig: () => Object.assign(kept, { enabled: false, apiKey: "" }),
    firstByokModel: (company) => `${company}-first`,
  };
  page.page.refreshByokUi();
  const choose = (company) => {
    page.$("byok-provider").value = company;
    page.$("byok-provider").dispatchEvent(new Event("change", { bubbles: true }));
  };
  return { ...page, saved, choose };
}

test("the key of one company does not stay in the field for another one", async () => {
  const { $, saved, choose } = await withKey({ enabled: true, provider: "openrouter", model: "m", apiKey: "key-of-openrouter" });
  assert.equal($("byok-key").value, "key-of-openrouter");
  choose("anthropic");
  assert.equal($("byok-key").value, "");
  assert.equal($("byok-model").value, "anthropic-first");
  $("byok-save-btn").click();
  assert.deepEqual(saved, [], "nothing is sent to a company that has no key here");
  assert.equal(words($("webgpu-feedback")), "Write the key for Anthropic first.");
  choose("openrouter");
  assert.deepEqual([$("byok-key").value, $("byok-model").value], ["key-of-openrouter", "m"], "the one that is saved is there again");
});

test("saving and forgetting a key are said plainly", async () => {
  const { $, saved, choose } = await withKey({ enabled: false, provider: "openrouter", model: "", apiKey: "" });
  assert.equal(words($("byok-status-badge")), "Off");
  choose("openai");
  $("byok-key").value = " key-of-openai ";
  $("byok-save-btn").click();
  assert.deepEqual([saved[0].provider, saved[0].apiKey], ["openai", "key-of-openai"]);
  assert.equal(words($("webgpu-feedback")), "openai-first from OpenAI answers from now on. The key is forgotten when you close the browser.");
  assert.equal(words($("byok-status-badge")), "OpenAI");
  $("byok-clear-btn").click();
  assert.equal(words($("webgpu-feedback")), "The key is forgotten.");
  assert.equal(words($("byok-status-badge")), "Off");
});

test("whether the browser can run a model is said in one plain sentence", async () => {
  const { page, $ } = await withKey({ enabled: false, provider: "openrouter", model: "", apiKey: "" });
  let card = { supported: true, deviceName: "Apple M4", vendor: "apple", architecture: "metal-3", hasF16: true, maxStorageMb: 4096, reason: "The graphics card can be used" };
  Object.assign(page.RecodeWebGPU, { models: [{ id: "small", label: "Qwen 1.5B" }], probeWebGpu: async () => card });
  await page.refreshWebGpuAndWasmUi();
  assert.equal(words($("webgpu-status-badge")), "Possible here");
  assert.equal(words($("webgpu-adapter-info")), "It runs on the graphics card of this computer, Apple M4. No provider is asked.");
  card = { supported: false, reason: "The browser found no graphics card that a page may use", deviceName: "" };
  await page.refreshWebGpuAndWasmUi();
  assert.equal(words($("webgpu-status-badge")), "Not possible here");
  assert.equal(words($("webgpu-adapter-info")), "The browser found no graphics card that a page may use.");
  assert.deepEqual([...oddWords($("webgpu-card")), ...oddWords($("byok-section"))], []);
});
