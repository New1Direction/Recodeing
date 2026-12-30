"use strict";

// A race runs the same task with two agents. The second one's model was written into the page: a model of
// Codex that answers no more, which also stayed when the person chose another agent.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ui = (name) => fs.readFileSync(path.join(__dirname, "../ui", name), "utf8");

const DETECTED = {
  recommended_provider: "claude",
  recommended_model: "sonnet",
  providers: [
    { id: "claude", default_model: "sonnet" },
    { id: "codex", default_model: "gpt-6.2-sol" },
  ],
};

/** The page's own functions that fill the fields, on fields that hold only a value. */
function fields(report = DETECTED) {
  const all = {
    "#wa-provider-sel": { value: "claude" },
    "#wa-model-input": { value: "" },
    "#wa-race-provider-b": { value: "codex" },
    "#wa-race-model-b": { value: "" },
  };
  const source = ui("walkaway-app.js");
  const from = source.indexOf("  function renderProviderSelect()");
  const end = source.indexOf("  async function submitLaunch()");
  const state = { providers: report, provider: "claude", model: "sonnet" };
  const page = vm.createContext({ q: (id) => all[id], state, D: () => ({ esc: String }) });
  vm.runInContext(`${source.slice(from, end)}\nrenderProviderSelect();`, page);
  return { ...all, lookAgain: () => vm.runInContext("renderProviderSelect();", page) };
}

test("the second agent of a race starts with its own model, and changes it with the agent", () => {
  const all = fields();
  assert.equal(all["#wa-race-model-b"].value, "gpt-6.2-sol");
  all["#wa-race-provider-b"].value = "claude";
  all["#wa-race-provider-b"].onchange();
  assert.equal(all["#wa-race-model-b"].value, "sonnet");
});

test("without a report the second model stays empty, and the agent takes its own", () => {
  assert.equal(fields(null)["#wa-race-model-b"].value, "");
});

test("a model that a person typed is not replaced when the agents are looked for again", () => {
  const all = fields();
  all["#wa-race-model-b"].value = "my-model";
  all.lookAgain();
  assert.equal(all["#wa-race-model-b"].value, "my-model");
});

test("a launch says what is not in the copy", async () => {
  const source = ui("walkaway-app.js");
  const launch = source.slice(source.indexOf("  async function submitLaunch()"), source.indexOf("  async function launchDemoPreset("));
  const said = [];
  const nothing = () => {};
  const page = vm.createContext({
    q: () => ({ value: "Tidy the notes" }),
    state: { runs: new Map() },
    apiJson: async () => ({ runs: [{ id: "wa_1" }], note: "Not in the copy: 1 file over 8 MB." }),
    showToast: (text) => said.push(text),
    updateLaunchButtonLabel: nothing,
    updateGlobalBadges: nothing,
    renderCommandBarState: nothing,
    selectRun: nothing,
  });
  await vm.runInContext(`${launch}\nsubmitLaunch();`, page);
  assert.equal(said.length, 1);
  assert.match(said[0], /^Launched 1 .*Not in the copy: 1 file over 8 MB\.$/);
});
