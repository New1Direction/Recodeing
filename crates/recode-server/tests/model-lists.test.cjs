"use strict";
// The page's lists of models: they follow what the accounts offer now, in place, and are searched when they are long.

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const { dashboard, openPage } = require("./whole_page.cjs");

const PANEL = { before: ["dropdown.js", "models-panel.js"] };
const LEAD = { orchestrator_provider: "claude-agent", orchestrator_model: "claude-fable-5-2" };
const NOW = Date.now() / 1000;
const caughtUp = dashboard("caught_up", { working: false });

/** What the dashboard answers for a Claude plan whose models are `labels`: `{ opus: "Opus 5.6" }`. */
function plan(labels, list = {}, more = {}) {
  const models = Object.entries(labels).map(([model, label]) => ({ provider: "claude-agent", model, label, connected: true, custom: false }));
  return {
    ...LEAD,
    providers: [
      { id: "claude-agent", name: "Claude plan", method: "claude_cli", connected: true, list: { asking: false, asked_at: NOW, answered_at: NOW, problem: null, ...list } },
      { id: "openrouter", name: "OpenRouter", method: "api_key", connected: false, list: { asking: false, asked_at: null, answered_at: null, problem: null } },
    ],
    models,
    available_models: models.map(({ provider, model, label }) => ({ provider, model, label })),
    custom_models: [],
    ...more,
  };
}

const DECEMBER = { "claude-fable-5-2": "Fable 5.2", opus: "Opus 5.5", sonnet: "Sonnet 5.5" };
const TODAY = { "claude-fable-5-2": "Fable 5.2", opus: "Opus 5.6", sonnet: "Sonnet 5.6" };

/** An open page whose dashboard gives `answers`, one after the other. The last one stays. */
async function openWith(answers, more = {}) {
  const left = [...answers];
  const page = openPage({ ...PANEL, answers: { "GET /api/providers": () => (left.length > 1 ? left.shift() : left[0]), ...more } });
  await page.settle();
  page.line().open({ provider: "claude-agent", model: "claude-fable-5-2", available_models: answers[0].available_models }, caughtUp);
  await page.settle();
  return page;
}

const names = (select) => select.options.map((option) => option.textContent);
/** Compares two elements. `assert.equal` would write out the whole page when they differ, and run out of memory. */
const isNode = (found, wanted, what) => assert.ok(found === wanted, what);
const asks = (page) => page.asked.filter(({ what }) => what === "GET /api/providers").length;

test("a list that was asked for in the background takes the place of the old one, and the chat keeps its model", async () => {
  const page = await openWith([plan(DECEMBER, { asking: true }), plan(DECEMBER, { asking: true }), plan(TODAY)]);
  const select = page.$("model-select");
  assert.ok(names(select).includes("Opus 5.5 · Recommended"), names(select).join());
  await page.pass(1000);
  await page.pass(1000);
  assert.deepEqual(names(select).slice(0, 3), ["Fable 5.2", "Opus 5.6 · Recommended", "Sonnet 5.6"]);
  assert.equal(select.value, "0", "the chat still has Fable");
  assert.equal(page.asked.filter(({ what }) => what === "POST /api/model").length, 0);
  const before = asks(page);
  await page.pass(60_000);
  assert.equal(asks(page), before, "nobody is asked any more, so the page stops reading");
});

test("an answer that comes while the person chooses another model is not shown over that choice", async () => {
  let answerLate;
  const late = new Promise((resolve) => { answerLate = resolve; });
  let count = 0;
  const page = openPage({ ...PANEL, answers: { "GET /api/providers": () => (++count === 1 ? plan(DECEMBER, { asking: true }) : count === 2 ? late : plan(TODAY, {}, { orchestrator_model: "opus" })) } });
  await page.settle();
  page.line().open({ provider: "claude-agent", model: "claude-fable-5-2", available_models: plan(DECEMBER).available_models }, caughtUp);
  await page.pass(1000);
  assert.equal(count, 2);
  page.of('pendingAction = Promise.resolve(); syncModelSwitcher("claude-agent", "opus", availableModels)');
  answerLate(plan(TODAY));
  await page.settle();
  assert.equal(page.$("model-select").value, "1", "the choice stays");
  page.of("pendingAction = null");
  await page.pass(1000);
  assert.deepEqual(names(page.$("model-select")).slice(1, 2), ["Opus 5.6 · Recommended"]);
  assert.equal(page.$("model-select").value, "1");
});

test("a chat whose model is not in the list shows that model and not the first of the list", async () => {
  const page = await openWith([plan(TODAY)]);
  page.of('syncModelSwitcher("claude-agent", "claude-opus-4-8", [{ provider: "claude-agent", model: "opus", label: "Opus 5.6" }])');
  const select = page.$("model-select");
  assert.equal(names(select)[Number(select.value)], "Claude Opus 4.8");
  assert.equal(names(select).length, 2);
});

test("a page that was left open reads the lists again when the person comes back", async () => {
  const page = await openWith([plan(DECEMBER), plan(TODAY)]);
  const before = asks(page);
  page.window("focus");
  await page.settle();
  assert.equal(asks(page), before, "it is a moment since the last time");
  page.of("modelListsReadAt = Date.now() - 11 * 60 * 1000");
  page.window("focus");
  await page.settle();
  assert.equal(asks(page), before + 1);
  assert.ok(names(page.$("model-select")).includes("Opus 5.6 · Recommended"));
});

// ---- the pair -----------------------------------------------------------------------------------------------------

test("the pair is the newest Opus and the newest Gemini Neon, whatever they are called", async () => {
  const page = await openWith([plan(TODAY)]);
  const pairOf = (...models) => {
    page.page.rows = models.map(([provider, model, label]) => ({ provider, model, label }));
    const { opus, neon } = page.of("frontierPairOf(rows)");
    return [opus, neon].map((one) => one && `${one.name} = ${one.provider}/${one.model}`);
  };
  const neon = ["gemini", "gemini-4-neon", "Gemini 4 Neon"];
  assert.deepEqual(pairOf(["claude-agent", "claude-opus-5-5", "Opus 5.5"], ["claude-agent", "opus", "Opus 5.6"], neon), [
    "Opus 5.6 = claude-agent/opus", "Gemini 4 Neon = gemini/gemini-4-neon",
  ]);
  // A key is asked first when both have the same one. The account that has a newer one comes before that.
  assert.equal(pairOf(["claude-agent", "opus", "Opus 5.6"], ["anthropic", "claude-opus-5-6", "Claude Opus 5.6"])[0], "Opus 5.6 = anthropic/claude-opus-5-6");
  assert.equal(pairOf(["anthropic", "claude-opus-5-5", ""], ["claude-agent", "opus", "Opus 5.6"])[0], "Opus 5.6 = claude-agent/opus");
  // A day is no version, a gateway's names count, and a line of the same name for something else does not.
  assert.equal(pairOf(["anthropic", "claude-opus-4-5-20251101", ""], ["anthropic", "claude-opus-5-20260101", ""])[0], "Opus 5 = anthropic/claude-opus-5-20260101");
  assert.deepEqual(pairOf(["openrouter", "anthropic/claude-opus-5.6", ""], ["openrouter", "google/gemini-4.5-neon", ""], neon), [
    "Opus 5.6 = openrouter/anthropic/claude-opus-5.6", "Gemini 4.5 Neon = openrouter/google/gemini-4.5-neon",
  ]);
  assert.deepEqual(pairOf(["openrouter", "x/claude-opus-5.6-fast", ""], ["gemini", "gemini-3.8-flash", ""]), [null, null]);
  assert.equal(pairOf(["claude-agent", "opus", "Claude Opus (plan)"])[0], "Opus = claude-agent/opus");
});

test("the pair's buttons and rows are named after the list, and use what they name", async () => {
  const neon = { provider: "gemini", model: "gemini-4-neon", label: "Gemini 4 Neon" };
  const both = plan({ opus: "Opus 5.6", "claude-opus-5-5": "Opus 5.5" });
  both.models.push({ ...neon, connected: true });
  both.available_models.push(neon);
  const page = await openWith([both], { "POST /api/orchestrator/models": ({ body }) => ({ ...both, orchestrator_provider: body.provider, orchestrator_model: body.model, subagent_provider: body.subagent_provider, subagent_model: body.subagent_model }) });
  assert.equal(page.$("pair-opus-neon").textContent, "Opus 5.6 + Gemini 4 Neon");
  assert.equal(page.$("pair-neon-opus").textContent, "Gemini 4 Neon + Opus 5.6");
  assert.match(page.$("orch-pair-opus-neon").textContent, /Opus 5\.6 \+ Gemini 4 Neon\s+Opus 5\.6 leads · Gemini 4 Neon helps/);
  assert.deepEqual(names(page.$("model-select")).slice(-2), ["Claude Opus 5.6 leads, Gemini 4 Neon helps", "Gemini 4 Neon leads, Claude Opus 5.6 helps"]);
  page.$("pair-opus-neon").click();
  await page.settle();
  const { body } = page.asked.find(({ what }) => what === "POST /api/orchestrator/models");
  assert.deepEqual(body, { provider: "claude-agent", model: "opus", subagent_provider: "gemini", subagent_model: "gemini-4-neon" });
  assert.equal(page.$("pair-opus-neon").classList.contains("is-active"), true);
  assert.equal(page.$("model-select").value, "pair::opus-neon");
});

test("without an account the pair is named after what a key would give", async () => {
  const offered = [["anthropic", "claude-opus-5-6"], ["gemini", "gemini-4-neon"]].map(([provider, model]) => ({ provider, model, label: model, connected: false, custom: false }));
  const page = await openWith([plan({ sonnet: "Sonnet 5.6" }, {}, { models: offered })]);
  assert.equal(page.$("pair-opus-neon").textContent, "Opus 5.6 + Gemini 4 Neon");
  page.$("pair-opus-neon").click();
  await page.settle();
  assert.match(page.$("models-feedback").textContent, /^Connect Claude \(or Claude plan\) and Gemini \(or Gemini plan\)/);
});

test("no file of the page names a version of a model that a list has", () => {
  const ui = path.join(__dirname, "../ui");
  const files = ["index.html", "swarms.js", "commands.js", "dropdown.js", "models-panel.js", ...fs.readdirSync(path.join(ui, "dashboard")).map((name) => `dashboard/${name}`)];
  for (const name of files) {
    // What a comment says as an example is not shown to anyone.
    const text = fs.readFileSync(path.join(ui, name), "utf8").replace(/^\s*(?:\/\/|\/?\*).*$/gm, "");
    assert.doesNotMatch(text, /SOTA|Opus \d|opus-\d-\d/, name);
  }
});

// ---- the panel ----------------------------------------------------------------------------------------------------

test("the panel says when the models were asked for, why that failed, and asks again on Refresh", async () => {
  const hours = plan(DECEMBER, { answered_at: NOW - 3 * 3600 - 60 });
  const problem = { code: "claude_agent_not_logged_in", message: "Claude Code is not logged in." };
  const failed = plan(DECEMBER, { answered_at: NOW - 2 * 86_400, problem });
  let answer = failed;
  const page = await openWith([hours], { "POST /api/models/refresh": () => answer });
  assert.equal(page.$("models-checked").hidden, false);
  assert.equal(page.$("models-checked-when").textContent, "Checked 3 h ago");
  assert.equal(page.$("models-checked-why").textContent, "");
  page.$("models-checked-refresh").click();
  assert.equal(page.$("models-checked-when").textContent, "Checking for new models…");
  assert.equal(page.$("models-checked-refresh").disabled, true);
  await page.settle();
  assert.equal(page.$("models-checked-when").textContent, "Checked 2 days ago");
  assert.equal(page.$("models-checked-why").textContent, "Could not check Claude plan: Claude Code is not logged in.");
  answer = plan(TODAY);
  page.$("models-checked-refresh").click();
  await page.settle();
  assert.equal(page.$("models-checked-when").textContent, "Checked just now");
  assert.equal(page.$("models-checked-why").textContent, "");
  assert.ok(names(page.$("model-select")).includes("Opus 5.6 · Recommended"));
  answer = { code: 500 };
  page.$("models-checked-refresh").click();
  await page.settle();
  assert.equal(page.$("models-feedback").textContent, "Could not refresh the models (500).");
  assert.equal(page.$("models-checked-refresh").disabled, false);
});

test("without an account nothing was asked, and the panel does not say otherwise", async () => {
  const none = plan({}, {});
  none.providers[0].connected = false;
  const page = await openWith([none]);
  assert.equal(page.$("models-checked").hidden, true);
});

test("a key that is being typed stays while the lists change, and goes when it was saved", async () => {
  let saved = { code: 400, message: "That key was refused." };
  const page = await openWith([plan(DECEMBER, { asking: true }), plan(TODAY)], { "POST /api/providers/connect": () => saved });
  const box = () => page.$("providers-list").querySelector('[data-provider="openrouter"] input');
  const typed = box();
  typed.value = "sk-or-half-ty";
  await page.pass(1000);
  assert.ok(names(page.$("model-select")).includes("Opus 5.6 · Recommended"));
  isNode(box(), typed, "the same box");
  assert.equal(typed.value, "sk-or-half-ty");
  const save = async () => {
    typed.closest("form").requestSubmit();
    await page.settle();
  };
  await save();
  assert.equal(box().value, "sk-or-half-ty", "a key that was not saved can be corrected");
  saved = plan(TODAY);
  await save();
  assert.equal(box().value ?? "", "", "a saved key is not kept in the page");
});

test("a key that is typed in place of a saved one stays when that account's own list comes", async () => {
  const withKey = (list) => {
    const data = plan(TODAY);
    Object.assign(data.providers[1], { connected: true, masked: "sk-…abcd" });
    Object.assign(data.providers[1].list, list);
    return data;
  };
  const page = await openWith([withKey({ asking: true }), withKey({ asked_at: NOW, answered_at: NOW })]);
  const box = () => page.$("providers-list").querySelector('[data-provider="openrouter"] input');
  const typed = box();
  typed.value = "sk-or-the-new-one";
  assert.equal(page.$("models-checked-when").textContent, "Checking for new models…");
  await page.pass(1000);
  assert.equal(page.$("models-checked-when").textContent, "Checked just now");
  isNode(box(), typed, "the same box");
  assert.equal(typed.value, "sk-or-the-new-one");
});

// ---- a long list ----------------------------------------------------------------------------------------------------

/** A list of the page with `rows`, open, and what a person does with it. */
async function openList(rows) {
  const page = await openWith([plan(TODAY)]);
  const select = page.document.createElement("select");
  page.document.body.append(select);
  const set = (groups, value) => {
    select.replaceChildren(...Object.entries(groups).map(([label, models]) => {
      const group = page.document.createElement("optgroup");
      group.label = label;
      group.append(...models.map((model) => {
        const option = page.document.createElement("option");
        Object.assign(option, { value: `${label}::${model}`, textContent: model });
        return option;
      }));
      return group;
    }));
    select.value = value;
  };
  set(rows, `${Object.keys(rows)[0]}::${Object.values(rows)[0][0]}`);
  page.page.select = select;
  const list = page.of("RecodeDropdown.enhance(select)");
  list.open();
  const popup = () => page.document.body.querySelector(".dd-list");
  const search = () => popup()?.querySelector(".dd-search") ?? null;
  return {
    page, select, set, popup, search,
    shown: () => popup().querySelectorAll(".dd-opt-label").map((one) => one.textContent),
    groups: () => popup().querySelectorAll(".dd-group").map((one) => one.textContent),
    active: () => popup().querySelectorAll(".dd-opt").find((one) => one.dataset.active === "true")?.querySelector(".dd-opt-label").textContent,
    write(text) {
      search().value = text;
      search().dispatchEvent(new page.page.Event("input", { bubbles: true }));
    },
    press: (key) => (search() ?? list.button).dispatchEvent(new page.page.Event("keydown", { key, bubbles: true })),
    changed: () => page.changed(select),
  };
}

const makers = (count) => Array.from({ length: count }, (_, at) => `Maker: Model ${at}`);

test("a long list is searched by every word of the name and the account, with the keys", async () => {
  const long = await openList({ "Claude plan": ["Opus 5.6", "Sonnet 5.6"], OpenRouter: ["Z: GLM 5", ...makers(400)] });
  isNode(long.page.document.activeElement, long.search(), "typing goes to the search at once");
  assert.equal(long.search().placeholder, "Search 403");
  assert.equal(long.shown().length, 403);
  long.write("model 39");
  assert.equal(long.shown().length, 14, "39, 139, 239, 339 and the ten from 390");
  assert.deepEqual(long.groups(), ["OpenRouter"]);
  long.write("CLAUDE 5.6");
  assert.deepEqual(long.shown(), ["Opus 5.6", "Sonnet 5.6"]);
  long.press("ArrowDown");
  assert.equal(long.active(), "Sonnet 5.6");
  long.press("ArrowDown");
  assert.equal(long.active(), "Opus 5.6", "it goes round what is shown");
  long.write("no such model");
  assert.equal(long.popup().querySelector(".dd-empty").textContent, "Nothing matches");
  long.press("Enter");
  assert.ok(long.popup(), "there is nothing to choose");
  long.write("glm");
  let changes = 0;
  long.select.addEventListener("change", () => { changes += 1; });
  long.press("Enter");
  isNode(long.popup(), null, "the list is closed");
  assert.equal(long.select.value, "OpenRouter::Z: GLM 5");
  assert.equal(changes, 1);
});

test("Escape leaves a search without choosing, and a short list has none", async () => {
  const long = await openList({ OpenRouter: makers(30) });
  long.write("model 7");
  long.press("Escape");
  isNode(long.popup(), null, "the list is closed");
  assert.equal(long.select.value, "OpenRouter::Maker: Model 0");
  const short = await openList({ "Claude plan": ["Opus 5.6", "Sonnet 5.6"] });
  isNode(short.search(), null, "a short list has no search");
  short.press("ArrowDown");
  short.press("Enter");
  assert.equal(short.select.value, "Claude plan::Sonnet 5.6");
});

test("an open list follows a change in place, with the search, the marked row and the scrolled part as they were", async () => {
  const long = await openList({ "Claude plan": ["Opus 5.5", "Sonnet 5.5"], OpenRouter: makers(30) });
  long.write("maker 1");
  long.press("ArrowDown");
  assert.equal(long.active(), "Maker: Model 10");
  const popup = long.popup();
  popup.scrollTop = 40;
  long.set({ "Claude plan": ["Opus 5.6", "Fable 5.2", "Sonnet 5.6"], OpenRouter: [...makers(30), "Maker: New 1"] }, "Claude plan::Sonnet 5.6");
  long.changed();
  isNode(long.popup(), popup, "the same list, still open");
  assert.equal(long.search().value, "maker 1");
  assert.ok(long.shown().includes("Maker: New 1") && !long.shown().includes("Opus 5.6"));
  assert.equal(long.active(), "Maker: Model 10");
  assert.equal(popup.scrollTop, 40);
  long.write("");
  assert.deepEqual(long.shown().slice(0, 3), ["Opus 5.6", "Fable 5.2", "Sonnet 5.6"]);
  const chosen = long.popup().querySelectorAll(".dd-opt").find((one) => one.getAttribute("aria-selected") === "true");
  assert.equal(chosen.querySelector(".dd-opt-label").textContent, "Sonnet 5.6");
  // A list with nothing left to choose closes.
  long.set({}, "");
  long.changed();
  isNode(long.popup(), null, "the list is closed");
});
