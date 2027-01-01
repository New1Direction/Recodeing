"use strict";
// The card that someone sees who starts Recodeing for the first time, on a computer that has Claude Code or Codex.

const assert = require("node:assert/strict");
const test = require("node:test");
const { dashboard, openPage } = require("./whole_page.cjs");

const CONNECT = "POST /api/providers/claude-agent/connect";
const SIGNED_OUT = { code: 400, error: "not_logged_in", state: "logged_out", message: "Claude Code is not signed in." };

/** What the server says of the accounts, of which `connected` can be used. */
const accounts = (...connected) => ({
  orchestrator_provider: "anthropic", orchestrator_model: "claude-sonnet-5-6",
  providers: [["claude-agent", "Claude plan", "claude_cli"], ["chatgpt", "ChatGPT plan", "sign_in"]].map(([id, name, method]) => ({ id, name, method, connected: connected.includes(id) })),
  models: connected.map((provider) => ({ provider, model: "opus", label: "Opus 5.6", connected: true, custom: false })),
  available_models: connected.map((provider) => ({ provider, model: "opus", label: "Opus 5.6" })),
  pick_first: { "claude-agent": ["opus"] }, custom_models: [],
});

/** The first start of someone who has both programs. Pressing `Use Claude Code` is answered with `said`. */
async function firstStart(said) {
  const has = [];
  const page = openPage({
    before: ["agent-ready.js", "models-panel.js"],
    answers: {
      "GET /api/workspaces": () => ({ current: "/shop", current_name: "shop", recent: [], dogu: {}, onboarding: { has_provider_key: has.length > 0, installed_clis: ["claude", "codex"], needs_setup: false } }),
      "GET /api/providers": () => accounts(...has),
      [CONNECT]: () => {
        if (said.state === "connected") has.push("claude-agent");
        return said;
      },
      "POST /api/providers/chatgpt/start": () => ({ authorize_url: "https://auth.example.invalid/" }),
    },
  });
  await page.settle();
  page.line().open({ provider: "anthropic", model: "claude-sonnet-5-6", available_models: [] }, dashboard("caught_up", { working: false }));
  await page.settle();
  // A browser does this as soon as it has nothing else to do.
  await page.of("loadWorkspaces")();
  const button = (name) => page.$("onboarding-actions").children.find((one) => one.textContent === name);
  const sent = () => page.asked.filter(({ what }) => /^POST \/api\/(?:providers|orchestrator|router)/.test(what)).map(({ what }) => what);
  return { page, button, sent };
}

test("'Use Claude Code' connects the plan that someone has there, and then they can begin", async () => {
  const { page, button, sent } = await firstStart({ state: "connected", version: "2.1.358", models: [] });
  assert.equal(page.$("onboarding-card").hidden, false);
  button("Use Claude Code").click();
  await page.settle();
  assert.deepEqual(sent(), [CONNECT], "it is connected, and nothing else is saved");
  assert.equal(page.$("onboarding-card").hidden, true, "there is nothing left to connect");
  assert.equal(page.$("models-modal").hidden, true, "and no panel is in the way");
});

test("when the plan cannot be connected, the panel says why, and the card stays", async () => {
  const { page, button } = await firstStart(SIGNED_OUT);
  button("Use Claude Code").click();
  await page.settle();
  assert.equal(page.$("models-modal").hidden, false);
  assert.match(page.$("providers-list").textContent, /Claude Code is not signed in\./);
  assert.equal(page.$("onboarding-card").hidden, false);
});

test("'Use Codex' begins the sign-in to the ChatGPT plan, which is finished in the browser", async () => {
  const { page, button, sent } = await firstStart(SIGNED_OUT);
  button("Use Codex").click();
  await page.settle();
  assert.deepEqual(sent(), ["POST /api/providers/chatgpt/start"]);
  assert.equal(page.$("models-modal").hidden, false, "the panel says that it waits for that");
});
