"use strict";

// A choice of a model that could not be saved for the next start: the page says so, wherever it was made.
const test = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { dashboardScript } = require("./page_script.cjs");

const script = dashboardScript();
const WHY = "This choice is forgotten when Recodeing ends, because it could not be saved: settings.json is damaged";
const NAMES = ["showNotSaved", "showNewEffort", "sayModelsApplied", "switchModel", "applyOrchestratorModels", "applyFrontierPairing"];

function named(name) {
  const from = script.search(new RegExp(`^(?:async )?function ${name}\\(`, "m"));
  if (from === -1) return `function ${name}() {}\n`;
  return script.slice(from, script.indexOf("\n}\n", from) + 3);
}

/** The page's functions, with a server that answers every request with `answer`. */
function page(answer) {
  const said = [];
  const asked = [];
  const nothing = () => {};
  const chosen = { value: "anthropic::opus" };
  const context = {
    ui: { "start-model": {}, model: {}, "orch-lead-select": chosen, "orch-sub-select": chosen },
    sessionMode: "live", availableModels: [], providersState: { models: [] }, orchConfigState: {}, pendingAction: null,
    ended: false, finishing: false, active: false, firstSent: false,
    safe: String, apiHeaders: () => ({}), setStatus: nothing, controls: nothing, postMacShellMessage: nothing,
    renderProvidersModal: nothing, renderOrchestratorConfig: nothing, syncModelSwitcher: nothing, loadProviders: async () => {},
    showProviders: nothing, usableModels: () => [], loadRunChoices: () => { asked.push("its effort"); },
    frontierPairOf: () => ({ opus: { provider: "a", model: "o", name: "O" }, neon: { provider: "g", model: "n", name: "N" } }),
    entry: (kind, title, tag, text) => said.push([kind, text]),
    setModelsFeedback: (text, tone = "") => said.push([tone, text]),
    fetch: async () => ({ ok: true, status: 200, json: async () => answer }),
  };
  vm.runInNewContext(NAMES.map(named).join(""), context);
  return { context, said, asked };
}

const ANSWER = { provider: "anthropic", model: "opus", orchestrator_provider: "anthropic", orchestrator_model: "opus" };

test("a switch in the conversation that was not saved is a warning in it", async () => {
  const { context, said } = page({ ...ANSWER, not_saved: WHY });
  await context.switchModel("anthropic", "opus");
  assert.deepEqual(said, [["warning", WHY]]);
  assert.equal(context.ui.model.textContent, "anthropic / opus", "it holds for now");
});

test("the panel of models says it and does not take it away again", async () => {
  for (const apply of ["applyOrchestratorModels", "applyFrontierPairing"]) {
    const { context, said } = page({ ...ANSWER, not_saved: WHY });
    await context[apply]({});
    const [tone, text] = said.at(-1);
    assert.equal(tone, "error", apply);
    assert.ok(text.endsWith(WHY) && text.length > WHY.length, `${apply}: ${text}`);
  }
});

test("a choice that was saved is said as before", async () => {
  const { context, said } = page({ ...ANSWER, not_saved: null });
  await context.switchModel("anthropic", "opus");
  assert.deepEqual(said, []);
  await context.applyOrchestratorModels();
  assert.equal(said.at(-1)[0], "ok");
});

test("the panel of models says when the new one does not have the effort that was chosen", async () => {
  const words = "gpt-6-sol has no persistent mode here, so the effort is back on Auto.";
  for (const apply of ["applyOrchestratorModels", "applyFrontierPairing"]) {
    const { context, said, asked } = page({ ...ANSWER, effort_changed: words });
    await context[apply]({});
    const [tone, text] = said.at(-1);
    assert.equal(tone, "ok", apply);
    assert.ok(text.endsWith(words) && text.length > words.length, `${apply}: ${text}`);
    assert.deepEqual(asked, ["its effort"], "what the message box shows is asked for anew");
  }
});
