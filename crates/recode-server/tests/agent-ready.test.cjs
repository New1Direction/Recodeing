"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");
const { dashboardScript } = require("./page_script.cjs");

const UI_DIR = path.join(__dirname, "..", "ui");

function makeStorage() {
  const m = new Map();
  return {
    getItem: (k) => (m.has(k) ? m.get(k) : null),
    setItem: (k, v) => m.set(k, String(v)),
  };
}

function loadAgentReady() {
  const src = fs.readFileSync(path.join(UI_DIR, "agent-ready.js"), "utf8");
  const registered = [];
  const docEl = { dataset: {} };
  const sandbox = {
    location: { protocol: "https:", origin: "https://box.tail.ts.net" },
    localStorage: makeStorage(),
    sessionStorage: makeStorage(),
    navigator: { modelContext: { registerTool: (tool) => registered.push(tool) } },
    CSS: { escape: (s) => s },
    document: {
      readyState: "complete",
      documentElement: docEl,
      body: null,
      getElementById: () => null,
      querySelector: () => null,
      querySelectorAll: () => [],
      addEventListener: () => {},
      createElement: (tag) => ({
        tagName: tag.toUpperCase(),
        className: "",
        attrs: {},
        setAttribute(k, v) { this.attrs[k] = v; },
        getAttribute(k) { return this.attrs[k] ?? null; },
        append() {},
        addEventListener() {},
        classList: { toggle() {}, add() {}, remove() {}, contains: () => false },
        querySelector: () => null,
      }),
    },
    window: {},
    setTimeout: () => 1,
    clearTimeout: () => {},
  };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(src, sandbox, { filename: "agent-ready.js" });
  return { sandbox, registered, docEl };
}

test("agent-ready.js parses cleanly, uses zero innerHTML, and never mentions Puck", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "agent-ready.js"), "utf8");
  new vm.Script(src, { filename: "agent-ready.js" });
  assert.equal(src.includes("innerHTML"), false);
  assert.equal(src.includes("outerHTML"), false);
  assert.equal(/\bPuck\b/.test(src), false);
});

test("raw errors in the chat are matched to a friendly card", () => {
  const { sandbox } = loadAgentReady();
  const classify = sandbox.RecodeAgentReady.classifyRawError;
  assert.equal(
    classify("The agent stopped: set ANTHROPIC_API_KEY or ANTHROPIC_AUTH_TOKEN, or use --mock").title,
    "Connect an AI model to start",
  );
  assert.equal(
    classify("permission mode is ask, the default, and this run cannot ask").title,
    "Permission needed to make changes",
  );
  assert.equal(classify("Hello world, tests passed!"), null);
});

test("filterCmdk matches plain-English multi-word queries and ranks flagship actions first", () => {
  const { sandbox } = loadAgentReady();
  const { extraCmdkItems, filterCmdk } = sandbox.RecodeAgentReady;
  const items = extraCmdkItems();
  assert.ok(items.length >= 10);

  const portalHits = filterCmdk(items, "create portal preview");
  assert.match(portalHits[0].title, /preview link/i);

  const boxHits = filterCmdk(items, "new box");
  assert.match(boxHits[0].title, /always-on app/i);

  const labelsHits = filterCmdk(items, "clear labels");
  assert.match(labelsHits[0].title, /Clear Labels Mode/i);

  const rebotHits = filterCmdk(items, "what needs me");
  assert.match(rebotHits[0].title, /^What needs me\?$/);
});

test("Clear Labels mode persists state and WebMCP registers Rebot & Walk Away tools", async () => {
  const { sandbox, registered, docEl } = loadAgentReady();
  assert.equal(sandbox.RecodeAgentReady.isClearLabelsOn(), false);
  sandbox.RecodeAgentReady.setClearLabels(true, true);
  assert.equal(docEl.dataset.clearLabels, "on");
  assert.equal(sandbox.localStorage.getItem("recode.ux.clear_labels"), "1");

  const names = registered.map((t) => t.name);
  assert.ok(names.includes("recode.open_rebot_home"));
  assert.ok(names.includes("recode.rebot_ask"));
  assert.ok(names.includes("recode.open_walkaway"));
  assert.ok(names.includes("recode.set_clear_labels"));
  assert.ok(names.includes("recode.get_ui_state"));

  const state = await sandbox.RecodeAgentTools.invoke("recode.get_ui_state");
  assert.equal(state.clear_labels, true);
});

test("Hands-on-keyboard approval shortcuts (⌘Enter, y/n, 1-5, Esc) and native workspace picker work cleanly", async () => {
  const clicked = [];
  const mkBtn = (label) => ({
    tagName: "BUTTON",
    textContent: label,
    disabled: false,
    dataset: {},
    style: {},
    children: [],
    append(child) { this.children.push(child); },
    click() { clicked.push(label); },
  });

  const allowBtn = mkBtn("Allow once");
  const denyBtn = mkBtn("Deny");
  const dismissBtn = mkBtn("Dismiss");
  const optsEl = {
    querySelectorAll: (sel) => (sel === "button" ? [allowBtn, denyBtn, dismissBtn] : []),
  };
  const qCard = { hidden: false };
  const promptEl = { tagName: "TEXTAREA", value: "" };
  let switchedTo = null;

  const { sandbox } = loadAgentReady();
  sandbox.recodeSwitchWorkspace = (p) => { switchedTo = p; };
  sandbox.fetch = async () => ({
    ok: true,
    json: async () => ({ cancelled: false, path: "/tmp/my-repo" }),
  });
  sandbox.document.activeElement = promptEl;
  sandbox.document.getElementById = (id) => {
    if (id === "question") return qCard;
    if (id === "question-options") return optsEl;
    if (id === "prompt") return promptEl;
    return null;
  };

  sandbox.RecodeAgentReady.decorateQuestionButtons(optsEl);
  assert.equal(allowBtn.dataset.rcOptionLabel, "Allow once");
  assert.equal(allowBtn.children[0].textContent, "⌘↵");
  assert.equal(denyBtn.children[0].textContent, "N");
  assert.equal(dismissBtn.children[0].textContent, "Esc");

  // ⌘Enter approves even when empty #prompt is focused, but NOT when #prompt has draft text
  let prevented = false;
  assert.equal(
    sandbox.RecodeAgentReady.handleQuestionShortcut({
      metaKey: true, ctrlKey: false, shiftKey: false, altKey: false, key: "Enter",
      preventDefault() { prevented = true; },
    }),
    true,
  );
  assert.equal(prevented, true);
  assert.deepEqual(clicked, ["Allow once"]);

  promptEl.value = "still typing my prompt";
  assert.equal(
    sandbox.RecodeAgentReady.handleQuestionShortcut({
      metaKey: true, ctrlKey: false, shiftKey: false, altKey: false, key: "Enter",
      preventDefault() {},
    }),
    false,
  );

  // When no editable input is focused, 'n' denies and 'Escape' dismisses
  sandbox.document.activeElement = { tagName: "BODY" };
  assert.equal(
    sandbox.RecodeAgentReady.handleQuestionShortcut({
      metaKey: false, ctrlKey: false, shiftKey: false, altKey: false, key: "n",
      preventDefault() {},
    }),
    true,
  );
  assert.equal(
    sandbox.RecodeAgentReady.handleQuestionShortcut({
      metaKey: false, ctrlKey: false, shiftKey: false, altKey: false, key: "Escape",
      preventDefault() {},
    }),
    true,
  );
  assert.deepEqual(clicked, ["Allow once", "Deny", "Dismiss"]);

  // Native workspace picker switches to chosen folder
  await sandbox.RecodeAgentReady.pickNativeWorkspace();
  assert.equal(switchedTo, "/tmp/my-repo");
});

// ---- First run: a person with no model connected -------------------------------------------
// The server keeps two records of the model in use (the live session's, and the one the Models
// panel reports), and the composer's model menu only moves the first. So these rules do not ask
// "is the lead model's account connected". They ask the one thing that is always known:
// which accounts are connected.

test("connectedAccounts lists the accounts that are connected, and nothing else", () => {
  const { sandbox } = loadAgentReady();
  const list = sandbox.RecodeAgentReady.connectedAccounts;
  const providers = [
    { id: "anthropic", connected: false },
    { id: "chatgpt", connected: true },
    { id: "local", connected: false },
  ];
  assert.deepEqual(Array.from(list({ providers })), ["chatgpt"]);
  assert.deepEqual(Array.from(list({ providers: providers.map((p) => ({ ...p, connected: false })) })), []);
  assert.deepEqual(Array.from(list(null)), []);
});

test("the page asks for an account before it starts a turn that can only fail", () => {
  const dash = dashboardScript();
  const start = dash.indexOf("async function submitPromptText(");
  const body = dash.slice(start, dash.indexOf("\nui.composer.addEventListener(", start));
  const gate = body.indexOf("RecodeAgentReady?.connectedAccounts?.(providersState).length === 0");
  assert.ok(gate > 0, "submitPromptText checks that an account is connected");
  // Until the accounts are loaded the page cannot tell, so it sends as before.
  assert.match(body.slice(gate - 80, gate), /sessionMode === "live" && providersState && /);
  // A `!` shell line needs no model, so the check comes after it and before anything is sent.
  assert.ok(gate > body.indexOf("runInlineBangShell("), "the check comes after the ! shell line");
  assert.ok(gate < body.indexOf("send({"), "the check comes before the message is sent");
  const held = body.slice(gate, body.indexOf("return false;", gate));
  assert.match(held, /openModelsModal\(\);/);
  assert.match(held, /setModelsFeedback\("Connect a model to send your message\. It is kept/);
  // The held message is not cleared from the box.
  assert.doesNotMatch(held, /ui\.prompt\.value = ""/);
});

test("the first account connected becomes the model in use", () => {
  const dash = dashboardScript();
  const start = dash.indexOf("async function activateConnectedProviderIfInterrupted(");
  const body = dash.slice(start, dash.indexOf("\nfunction ", start + 1));
  // Before, this ran only after a failed send, so connecting first and then sending still failed.
  const only = body.indexOf("RecodeAgentReady?.connectedAccounts?.(providersState).join() === providerId");
  assert.ok(only > 0, "it also acts when the new account is the only one connected");
  // An account whose model is already in use is left alone: nothing to switch.
  assert.match(body, /inUse !== providerId/);
  assert.ok(only < body.indexOf("await switchModel("), "the check decides whether to switch");
});

test("a plan that was just connected starts with the model the server prefers, else with its first", async () => {
  const dash = dashboardScript();
  const start = dash.indexOf("async function activateConnectedProviderIfInterrupted(");
  const body = dash.slice(start, dash.indexOf("\nfunction ", start + 1));
  const switched = async (provider, models, pick_first) => {
    const calls = [];
    const page = vm.createContext({
      calls,
      sessionMode: "live",
      finishing: true,
      ended: false,
      availableModels: [],
      ui: {},
      window: {},
      providersState: { models: models.map((model) => ({ provider, model, connected: true })), pick_first },
      switchModel: async (...args) => calls.push(args.join("/")),
      mergeAvailableModels: () => [],
    });
    await vm.runInContext(`${body}; activateConnectedProviderIfInterrupted(${JSON.stringify(provider)})`, page);
    return calls;
  };
  const picks = { chatgpt: ["gpt-6.1-sol"], "claude-agent": ["opus", "sonnet", "haiku"] };
  assert.deepEqual(await switched("chatgpt", ["gpt-6.2-sol", "gpt-6.1-sol"], picks), ["chatgpt/gpt-6.1-sol"]);
  assert.deepEqual(await switched("claude-agent", ["haiku", "sonnet"], picks), ["claude-agent/sonnet"]);
  // A key has no preference, and an answer without the list decides nothing.
  assert.deepEqual(await switched("openai", ["gpt-5", "gpt-6-sol"], picks), ["openai/gpt-5"]);
  assert.deepEqual(await switched("chatgpt", ["gpt-6.2-sol", "gpt-6.1-sol"], undefined), ["chatgpt/gpt-6.2-sol"]);
});

test("the comparison lists only models the server named, and runs nothing without one", async () => {
  const dash = dashboardScript();
  const start = dash.indexOf("function syncArenaMixSelects(");
  const body = dash.slice(start, dash.indexOf("const container = ui[\"arena-results\"];", start));
  assert.doesNotMatch(body, /model: "/, "no model is named in the page");
  assert.match(body, /if \(!providersState\) await loadProviders\(false\);/);
  assert.ok(body.indexOf("if (!mA || !mB) {") < body.indexOf('fetch("/api/arena/run"'));
});

test("the first screen's connect card names plan sign-in, in plain words", () => {
  const html = fs.readFileSync(path.join(UI_DIR, "index.html"), "utf8");
  const card = html.slice(html.indexOf('id="onboarding-card"'), html.indexOf('id="onboarding-actions"'));
  assert.match(card, /Sign in with your Claude, ChatGPT or Gemini plan, or add an API key\./);
  assert.doesNotMatch(card, /WebGPU/);
  assert.match(html, /id="onboarding-connect"[^>]*>\s*Connect a model\s*</);
  const dash = dashboardScript();
  assert.doesNotMatch(dash, /Connect Claude \/ OpenAI \/ OpenRouter/);
  assert.match(dash, /getElementById\("onboarding-connect"\)\?\.addEventListener\("click", openModelsModal\);/);
});

test("an API key or local server connected first is treated the same as a plan sign-in", () => {
  const dash = dashboardScript();
  const start = dash.indexOf("async function connectProvider(");
  const body = dash.slice(start, dash.indexOf("\nasync function ", start + 1));
  const call = body.indexOf("if (!payload.clear) await activateConnectedProviderIfInterrupted(payload.provider);");
  assert.ok(call > 0, "a saved key goes through the same step as a plan sign-in");
  // It runs on the fresh account list, after the save succeeded.
  assert.ok(call > body.indexOf("renderProvidersModal(data);"), "the account list is fresh by then");
});
