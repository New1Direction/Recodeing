"use strict";

// What the page loads again after a switch to another project folder. What the server answers then is
// tested in crates/recode/tests/switch_dashboard.rs.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { dashboardScript } = require("./page_script.cjs");

const source = dashboardScript();

/** The part of dashboard.js from `start` to the first line that is only `end`. */
function part(start, end) {
  const at = source.indexOf(start);
  assert.ok(at > -1, `dashboard.js has ${start}`);
  return source.slice(at, source.indexOf(`\n${end}\n`, at) + end.length + 2);
}

/** The switch, run against fake page parts. `answer` is what the server says to it. */
function switchPage(answer) {
  const seen = { loads: [], menu: null, cleared: 0 };
  const known = [{ provider: "anthropic", model: "the-first-projects" }];
  const own = [{ provider: "anthropic", model: "the-second-projects" }];
  const loads = ["loadChanges", "loadSavedTakes", "loadLearnSuggestions", "loadSandboxStatus", "loadThemes", "loadOrchestratorConfig", "loadFilesList"];
  const page = new Function(
    "seen", "fetch", "availableModels",
    `const globalThis = {}, ui = {}, safe = String, apiHeaders = () => ({});
     let pendingAction = null;
     const openChats = [], showMagicToast = () => {};
     const setBanner = () => {}, renderWorkspacesUi = () => {}, postMacShellMessage = () => {};
     const sandboxRunning = true, appendSandboxOutput = (text) => { seen.output = text; };
     const setSandboxBanner = (text) => { seen.banner = text; };
     const clearTimelineEntries = () => { seen.cleared += 1; };
     const leaveFolder = () => { seen.left = seen.loads.length; };
     const renderProvidersModal = () => {};
     const syncModelSwitcher = (provider, model, options) => { seen.menu = options; };
     ${loads.map((name) => `const ${name} = async (...given) => { seen.loads.push(["${name}", given]); };`).join("\n")}
     ${part("function modelsAfter(", "}")}
     ${part("function showProviders(", "}")}
     ${part("async function loadProviders(", "}")}
     ${part("async function switchWorkspacePath(", "}")}
     ${part("globalThis.recodeProjectSwitched = ", "};")}
     return { switchWorkspacePath, loadProviders };`,
  )(
    seen,
    async (url) =>
      url === "/api/providers"
        ? { ok: true, json: async () => ({ available_models: own }) }
        : { ok: answer.ok, status: answer.ok ? 200 : 400, json: async () => ({ current_name: "other" }) },
    known,
  );
  return { ...page, seen, known, own, loads };
}

test("a switch loads every page of the new project, and its models in place of the other's", async () => {
  const { switchWorkspacePath, seen, own, loads } = switchPage({ ok: true });
  await switchWorkspacePath("/other");
  await new Promise((done) => setTimeout(done, 5));
  assert.deepEqual(seen.loads, loads.map((name) => [name, []]));
  assert.deepEqual(seen.menu, own);
  assert.equal(seen.banner, "", "what was said about the other project's sandbox is gone");
  assert.match(seen.output, /stays with the other project/);
  assert.equal(seen.cleared, 1);
  assert.equal(seen.left, 0, "the files of the other project are gone before the new ones are asked for");
});

test("a switch that was refused leaves the page alone", async () => {
  const { switchWorkspacePath, seen } = switchPage({ ok: false });
  await switchWorkspacePath("/gone");
  await new Promise((done) => setTimeout(done, 5));
  assert.deepEqual([seen.loads, seen.menu, seen.cleared], [[], null, 0]);
});

// The dashboard's list is complete. A model that it no longer has, or calls by another name now, stayed in the menu.
test("also without a switch, the menu has what the dashboard lists now and nothing it had before", async () => {
  const { loadProviders, seen, own } = switchPage({ ok: true });
  assert.equal(await loadProviders(true), true);
  assert.deepEqual(seen.menu, own);
});

test("an answer without a list of models leaves the menu as it is", async () => {
  const { loadProviders, seen, own } = switchPage({ ok: true });
  own.length = 0;
  await loadProviders(true);
  assert.deepEqual(seen.menu, [{ provider: "anthropic", model: "the-first-projects" }]);
});

test("a switch to a cloud project loads the pages too", () => {
  const cloud = fs.readFileSync(path.join(__dirname, "../ui/cloud-onboard.js"), "utf8");
  const activate = cloud.slice(cloud.indexOf("/activate`"));
  assert.match(activate.slice(0, 400), /globalThis\.recodeProjectSwitched\?\.\(\);/);
});
