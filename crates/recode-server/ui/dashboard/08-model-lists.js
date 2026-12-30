// The models that the accounts offer now: which two work as a pair, and reading the lists again until every
// account has answered.

const MODEL_LISTS_AGAIN_MS = 1000;
const MODEL_LISTS_OLD_MS = 10 * 60 * 1000;
let modelListsTimer = null;
let modelListsReadAt = 0;

// The two lines of models that work as a pair, by their ids: `claude-opus-5-6`, a plan's `opus`, a gateway's
// `google/gemini-4-neon`. The accounts that are asked for one first come first.
const PAIR_OPUS = {
  id: /^(?:.*\/)?(?:claude-)?opus(?:-([\d.-]+))?$/i,
  accounts: ["anthropic", "claude-agent"],
  named: (version) => (version ? `Opus ${version}` : "Opus"),
};
const PAIR_NEON = {
  id: /^(?:.*\/)?gemini-([\d.]+)-neon$/i,
  accounts: ["gemini", "gemini-agent"],
  named: (version) => (version ? `Gemini ${version} Neon` : "Gemini Neon"),
};

/** `[5, 6]` for `5-6`, `Opus 5.6` and `5-6-20260301`. Empty when the text has no version. */
function modelVersion(text) {
  const found = /(\d{1,2})(?:[.-](\d{1,2}))?(?!\d)/.exec(String(text || ""));
  return found ? [found[1], found[2]].filter(Boolean).map(Number) : [];
}

/** The models of one line, newest first, each with its version and the `name` people say. */
function modelsOfLine(models, line) {
  const found = [];
  for (const row of Array.isArray(models) ? models : []) {
    const id = line.id.exec(String(row?.model || ""));
    if (!id) continue;
    // A plan's `opus` has its version in the label.
    const version = id[1] ? modelVersion(id[1]) : modelVersion(row.label);
    const account = line.accounts.indexOf(row.provider);
    found.push({ row, version, account: account < 0 ? line.accounts.length : account });
  }
  const newer = (at) => (a, b) => (b.version[at] ?? -1) - (a.version[at] ?? -1);
  found.sort((a, b) => newer(0)(a, b) || newer(1)(a, b) || a.account - b.account);
  return found.map(({ row, version }) => ({
    provider: row.provider, model: row.model, version: version.join("."), name: line.named(version.join(".")),
  }));
}

/** The newest Opus and the newest Gemini Neon among `models`. `null` where there is none. */
function frontierPairOf(models) {
  return { opus: modelsOfLine(models, PAIR_OPUS)[0] || null, neon: modelsOfLine(models, PAIR_NEON)[0] || null };
}

/** Marks the newest Opus of each account: the model we would pick ourselves. */
function recommendedModels(models) {
  const all = modelsOfLine(models, PAIR_OPUS);
  const newest = all.filter(({ version }) => version === all[0].version);
  return new Set(newest.map(({ provider, model }) => `${provider}::${model}`));
}

/** The models that `data` says can be used now. */
function usableModels(data) {
  const models = Array.isArray(data?.models) ? data.models : [];
  const usable = models.filter((item) => item.connected || item.custom);
  return usable.length > 0 ? usable : data?.available_models;
}

/** Which way round the pair works in the chat that `data` is about. `null` when it does not. */
function activePairIn(data) {
  const { opus, neon } = frontierPairOf(usableModels(data));
  const leads = (one) => one?.provider === data.orchestrator_provider && one.model === data.orchestrator_model;
  const helps = (one) => one?.provider === data.subagent_provider && one.model === data.subagent_model;
  if (opus && neon && leads(opus) && helps(neon)) return "opus-neon";
  if (opus && neon && leads(neon) && helps(opus)) return "neon-opus";
  return null;
}

/** Names the pair's buttons after the models one would get: those of the accounts, else those a key would give. */
function drawPairNames(data) {
  const usable = frontierPairOf(usableModels(data));
  const offered = frontierPairOf(data?.models);
  const opus = (usable.opus || offered.opus)?.name || "Opus";
  const neon = (usable.neon || offered.neon)?.name || "Gemini Neon";
  for (const [pair, lead, helper] of [["opus-neon", opus, neon], ["neon-opus", neon, opus]]) {
    if (ui[`pair-${pair}`]) ui[`pair-${pair}`].textContent = `${lead} + ${helper}`;
    const [title, text] = ["strong", "p"].map((part) => ui[`orch-pair-${pair}`]?.querySelector(part));
    if (title) title.textContent = `${lead} + ${helper}`;
    if (text) text.textContent = `${lead} leads. ${helper} helps, steps in when it is stuck, and reviews the changes.`;
  }
}

/** The models to choose from after `data` came. The dashboard's list is complete; without one nothing changes. */
function modelsAfter(data) {
  const listed = data?.available_models;
  return Array.isArray(listed) && listed.length > 0 ? listed : availableModels;
}

/** The models for a chat that was just opened: what the page read a moment ago, else what the chat's first event has. */
function modelsForChat(event) {
  const isRecent = availableModels.length > 0 && Date.now() - modelListsReadAt < MODEL_LISTS_OLD_MS;
  return isRecent ? availableModels : modelsAfter(event);
}

/** Shows what the dashboard answered about accounts and models, also in the box that switches models. */
function showProviders(data) {
  renderProvidersModal(data);
  const models = modelsAfter(data);
  if (models.length === 0) return;
  const { orchestrator_provider: provider, orchestrator_model: model } = data;
  syncModelSwitcher(provider || models[0].provider, model || models[0].model, models);
}

/** Reads the lists again as long as an account is still being asked. */
function followModelLists(data) {
  clearTimeout(modelListsTimer);
  modelListsTimer = null;
  modelListsReadAt = Date.now();
  const providers = Array.isArray(data?.providers) ? data.providers : [];
  if (providers.some((provider) => provider.list?.asking)) {
    modelListsTimer = setTimeout(() => void readModelListsAgain(), MODEL_LISTS_AGAIN_MS);
  }
}

/** A choice that the person makes meanwhile comes first: its own answer has the lists too. */
async function readModelListsAgain() {
  const isChoosing = () => Boolean(pendingAction);
  if (!isChoosing() && (await loadProviders(true, isChoosing))) return;
  clearTimeout(modelListsTimer);
  modelListsTimer = isChoosing() ? setTimeout(() => void readModelListsAgain(), MODEL_LISTS_AGAIN_MS) : null;
}

/** What the Refresh button does: every account is asked now, and the answer has what they said. */
async function refreshModelLists() {
  const here = globalThis.stayHere?.() ?? ((run) => run());
  try {
    const res = await fetch("/api/models/refresh", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: "{}",
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok) here(() => showProviders(data));
    else setModelsFeedback(data.message || `Could not refresh the models (${res.status}).`, "error");
  } catch {
    setModelsFeedback("Network error while refreshing the models.", "error");
  }
}

/** A page that was left open reads the lists again when the person comes back to it. */
function modelListsOnReturn() {
  if (document.hidden || !providersState || Date.now() - modelListsReadAt < MODEL_LISTS_OLD_MS) return;
  void readModelListsAgain();
}
document.addEventListener("visibilitychange", modelListsOnReturn);
window.addEventListener("focus", modelListsOnReturn);
