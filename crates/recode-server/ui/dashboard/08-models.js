
const MODELS_FEEDBACK_OK_MS = 3500;
let modelsFeedbackTimer = null;

function setModelsFeedback(msg, tone = "") {
  const box = ui["models-feedback"];
  if (!box) return;
  if (modelsFeedbackTimer) clearTimeout(modelsFeedbackTimer);
  modelsFeedbackTimer = null;
  if (!msg) {
    box.hidden = true;
    box.textContent = "";
    box.className = "models-banner";
    return;
  }
  box.hidden = false;
  box.textContent = safe(msg);
  box.className = tone ? `models-banner ${tone}` : "models-banner";
  // Good news does not need to stay; errors stay until the next action.
  if (tone === "ok") {
    modelsFeedbackTimer = setTimeout(() => setModelsFeedback(""), MODELS_FEEDBACK_OK_MS);
  }
}

function closeModelsModal() {
  globalThis.RecodeDropdown?.closeAll();
  if (ui["models-modal"]) ui["models-modal"].hidden = true;
  if (ui["models-trigger"]) {
    ui["models-trigger"].setAttribute("aria-expanded", "false");
  }
}

const partFiles = new Map();

/** Loads a script or a style, once. One that did not come can be asked for again. */
function loadFile(where) {
  if (!partFiles.has(where)) {
    partFiles.set(where, new Promise((resolve, reject) => {
      const file = where.endsWith(".css")
        ? Object.assign(document.createElement("link"), { rel: "stylesheet", href: where })
        : Object.assign(document.createElement("script"), { src: where });
      file.onload = () => resolve();
      file.onerror = () => {
        partFiles.delete(where);
        file.remove();
        reject(new Error(`${where.slice(2)} did not load`));
      };
      document.head.append(file);
    }));
  }
  return partFiles.get(where);
}

/** Loads a part of the page that has files of its own (ui/<name>.js, and ui/<name>.css), the first time it is needed. */
function loadPart(name, { hasStyle = false } = {}) {
  return Promise.all([loadFile(`./${name}.js`), ...(hasStyle ? [loadFile(`./${name}.css`)] : [])]);
}

/** Opens a sheet of cloud-sheets.js: `previewLink`, `alwaysOnApp`, `changeApp` or `buildMac`. */
async function openCloudSheet(name, options) {
  try {
    await loadPart("cloud-sheets");
    await globalThis.RecodeCloudSheets[name](options);
  } catch (error) {
    openSheet("This could not be opened", textIn("p", error.message));
  }
}

/** Opens the debugger above the chat, or closes it. With `of`, the id of a message or a call, it opens at that. */
async function toggleDebugger(of) {
  try {
    await loadPart("debugger", { hasStyle: true });
    await globalThis.RecodeDebugger.toggle(of);
  } catch (error) {
    openSheet("The debugger could not be opened", textIn("p", error.message));
  }
}

let swarmsReady = null;

/** Loads Swarms the first time it opens or runs. */
function ensureSwarmsLoaded() {
  swarmsReady ??= loadPart("swarms", { hasStyle: true })
    .then(() => {
      globalThis.RecodeSwarms.init({
        apiHeaders,
        nav: ui["nav-swarms"],
        badge: ui["rail-swarms-badge"],
        panel: ui["swarms-view"],
        openSplit: () => {
          if (currentView === "session") setSplitView("swarms");
          else switchView("swarms");
        },
        showChat: () => switchView("session"),
        postChatStatus: (title, meta, detail) => entry("status", title, meta, detail),
        onSwarmUpdate: (swarm, metrics, createIfMissing) =>
          upsertSwarmChatCard(swarm, metrics, createIfMissing),
      });
      return globalThis.RecodeSwarms;
    })
    .catch((error) => {
      swarmsReady = null;
      throw error;
    });
  return swarmsReady;
}

function openSwarms() {
  void ensureSwarmsLoaded()
    .then((api) => api?.open())
    .catch((error) => showMagicToast("Swarms did not open", error.message, "error"));
}

/** Frames the Pressings gallery. Its "Ask an agent" fills the message box; it never sends. */
function openPressings() {
  loadPart("pressings-view")
    .then(() =>
      globalThis.RecodePressings?.open(ui["pressings-view"], {
        apiHeaders,
        showChat: () => switchView("session"),
        composer: ui.prompt,
      }),
    )
    .catch((error) => showMagicToast("Pressings did not open", error.message, "error"));
}

/** Loads History the first time it is needed, and does `work` with it. */
async function withHistory(work) {
  try {
    await loadPart("history", { hasStyle: true });
    return await work(globalThis.RecodeHistory);
  } catch (error) {
    showMagicToast("That did not work", error.message, "error");
  }
}

/** `/librarian words`, asked in the chat that `here` belongs to. */
async function askLibrarian(words, here) {
  try {
    await loadPart("librarian");
    await here(() => globalThis.RecodeLibrarian.ask(words));
  } catch (error) {
    here(() => entry("warning", "Librarian", "", error.message));
  }
}

function openPlugins() {
  loadPart("plugins", { hasStyle: true })
    .then(() => globalThis.RecodePlugins?.open())
    .catch((error) => showMagicToast("Plugins did not open", error.message, "error"));
}

function openClimb() {
  closeTransientPopovers("climb");
  loadPart("climb", { hasStyle: true })
    .then(() => globalThis.RecodeClimb?.open())
    .catch((error) => showMagicToast("Climb did not open", error.message, "error"));
}

function closeEditorMoreMenu() {
  if (ui["editor-more-menu"]) ui["editor-more-menu"].hidden = true;
  ui["editor-more-btn"]?.setAttribute("aria-expanded", "false");
}

function closeTransientPopovers(except = "") {
  globalThis.RecodeDropdown?.closeAll?.();
  if (except !== "climb") globalThis.RecodeClimb?.close?.();
  if (except !== "studio-hub") globalThis.RecodeStudioHub?.closePopover?.();
  if (except !== "run-choices" && typeof closeRunChoiceMenus === "function") closeRunChoiceMenus();
  if (except !== "orchestrator-menu") closeOrchestratorMenu();
  if (except !== "split-menu") closeSplitMenu();
  if (except !== "editor-more-menu") closeEditorMoreMenu();
  if (except !== "theme-popover") closeThemePopover();
  if (except !== "models-modal") closeModelsModal();
  if (except !== "workspace-popover") closeWorkspacePopover();
  if (except !== "changes-modal") closeChangesModal();
  if (except !== "perm-popover") closePermPopover();
  if (except !== "handoff-modal") closeHandoffModal();
  if (except !== "cmdk-modal") closeCmdk();
}
globalThis.RecodeClosePopovers = closeTransientPopovers;

function openModelsModal() {
  closeTransientPopovers("models-modal");
  if (!ui["models-modal"]) return;
  ui["models-modal"].hidden = false;
  if (ui["models-trigger"]) {
    ui["models-trigger"].setAttribute("aria-expanded", "true");
  }
  // Accounts need the Recodeing program; the browser-only key is for the web version without it.
  for (const part of ui["models-modal"].querySelectorAll("[data-mode]")) {
    part.hidden = (part.dataset.mode === "server") === standaloneBrowserOs;
  }
  setModelsFeedback("");
  void loadProviders(false);
  void loadOrchestratorConfig();
  void loadWorkspaces();
  void refreshWebGpuAndWasmUi();
  globalThis.RecodeModelsPanel?.opened();
}

function formatModelMixSummary(data) {
  const leadModel =
    data?.orchestrator_model ||
    (ui["model"]?.textContent && ui["model"].textContent !== "—" ? ui["model"].textContent : "") ||
    "Default";
  const subModel = data?.subagent_model ? data.subagent_model : "the same";
  if (ui["insp-orch-models"]) {
    ui["insp-orch-models"].textContent = safe(`Lead: ${leadModel}, helpers: ${subModel}`);
  }
}

/** `allowSame` offers a first choice without a model of its own; as text it is the name of that choice. */
function populateRoutingSelect(selectEl, models, selectedProvider, selectedModel, allowSame) {
  if (!selectEl) return;
  selectEl.replaceChildren();
  if (allowSame) {
    const sameOpt = document.createElement("option");
    sameOpt.value = "";
    sameOpt.textContent = allowSame === true ? "Same as lead" : allowSame;
    selectEl.append(sameOpt);
  }

  const providerNames = new Map(
    (Array.isArray(providersState?.providers) ? providersState.providers : []).map((p) => [
      p.id,
      p.name,
    ]),
  );
  const groups = new Map();
  const seen = new Set();
  const addChoice = (provider, model, label) => {
    if (!provider || !model) return;
    const key = `${provider}::${model}`;
    if (seen.has(key)) return;
    seen.add(key);
    const opt = document.createElement("option");
    opt.value = key;
    const groupName = providerNames.get(provider) || provider;
    const hasOwnLabel = label && label !== model && label !== `${provider} / ${model}`;
    // The group heading already names the account.
    const shortLabel = hasOwnLabel ? label.replace(` (${groupName})`, "") : model;
    opt.textContent = safe(shortLabel);
    if (hasOwnLabel) opt.dataset.note = safe(model);
    if (!groups.has(provider)) {
      const group = document.createElement("optgroup");
      group.label = safe(providerNames.get(provider) || provider);
      groups.set(provider, group);
      selectEl.append(group);
    }
    groups.get(provider).append(opt);
  };

  const usable = (Array.isArray(models) ? models : []).filter(
    (item) =>
      item.connected ||
      item.custom ||
      (item.provider === selectedProvider && item.model === selectedModel),
  );
  for (const item of usable) addChoice(item.provider, item.model, item.label);
  if (selectedProvider && selectedModel) {
    addChoice(selectedProvider, selectedModel, selectedModel);
    selectEl.value = `${selectedProvider}::${selectedModel}`;
  } else if (allowSame) {
    selectEl.value = "";
  }
}

/** Says which models work in the chat on the screen. The lists of accounts and models are the same in all chats. */
function drawModelMix() {
  if (isAway() || !providersState || !modelInUse) return;
  providersState = {
    ...providersState,
    orchestrator_provider: modelInUse.provider, orchestrator_model: modelInUse.model,
    subagent_provider: helperInUse?.provider, subagent_model: helperInUse?.model,
  };
  formatModelMixSummary(providersState);
  drawPair();
}

function drawPair() {
  const opusNeonActive = activeFrontierPair === "opus-neon";
  const neonOpusActive = activeFrontierPair === "neon-opus";
  ui["pair-opus-neon"]?.classList.toggle("is-active", opusNeonActive);
  ui["pair-neon-opus"]?.classList.toggle("is-active", neonOpusActive);
  ui["orch-pair-opus-neon"]?.classList.toggle("active", opusNeonActive);
  ui["orch-pair-opus-neon"]?.setAttribute("aria-checked", opusNeonActive ? "true" : "false");
  ui["orch-pair-neon-opus"]?.classList.toggle("active", neonOpusActive);
  ui["orch-pair-neon-opus"]?.setAttribute("aria-checked", neonOpusActive ? "true" : "false");
}

/** `data` is what the dashboard answered about the chat at hand. */
function renderProvidersModal(data) {
  if (!data) return;
  followModelLists(data);
  activeFrontierPair = activePairIn(data);
  helperInUse = { provider: data.subagent_provider, model: data.subagent_model };
  if (isAway()) return;
  providersState = data;
  renderOnboarding(workspacesState);
  formatModelMixSummary(data);

  populateRoutingSelect(
    ui["orch-lead-select"],
    data.models,
    data.orchestrator_provider,
    data.orchestrator_model,
    false,
  );
  populateRoutingSelect(
    ui["orch-sub-select"],
    data.models,
    data.subagent_provider,
    data.subagent_model,
    true,
  );
  syncEscalationSelect(data.models, orchConfigState?.verification);
  syncArenaMixSelects(data.models);
  drawPairNames(data);
  drawPair();

  globalThis.RecodeModelsPanel?.render(data.providers, {
    chatgptModelsError: data.chatgpt_models_error,
  });

  const customCount = Array.isArray(data.custom_models) ? data.custom_models.length : 0;
  if (ui["custom-models-count"]) {
    ui["custom-models-count"].hidden = customCount === 0;
    ui["custom-models-count"].textContent = String(customCount);
  }

  const chipsEl = ui["custom-models-chips"];
  if (chipsEl) {
    chipsEl.replaceChildren();
    for (const cm of Array.isArray(data.custom_models) ? data.custom_models : []) {
      const chip = document.createElement("span");
      chip.className = "custom-model-chip";
      const textSpan = document.createElement("span");
      textSpan.textContent = safe(`${cm.provider} / ${cm.model}`);
      const rm = document.createElement("button");
      rm.type = "button";
      rm.setAttribute("aria-label", `Remove ${cm.model}`);
      rm.textContent = "×";
      rm.addEventListener("click", () => {
        pendingAction = manageCustomModel("remove", cm.provider, cm.model);
      });
      chip.append(textSpan, rm);
      chipsEl.append(chip);
    }
  }
}

/** Reads the accounts and their models. `isLate` says whether the answer came too late to be shown. `true` when it was shown. */
async function loadProviders(syncToolbar = false, isLate = () => false) {
  const here = globalThis.stayHere?.() ?? ((run) => run());
  // The answer says which model the chat has. One that is only just being opened has no name to ask with yet.
  await globalThis.whenConnected?.();
  try {
    const res = await fetch("/api/providers", {
      credentials: "same-origin",
      headers: here(() => apiHeaders(false)),
    });
    if (!res.ok) return false;
    const data = await res.json();
    if (isLate()) return false;
    here(() => {
      if (syncToolbar && Array.isArray(data.available_models)) showProviders(data);
      else renderProvidersModal(data);
    });
    return true;
  } catch {
    // Non-fatal UI refresh failure.
    return false;
  }
}

function providerDisplayName(id) {
  const found = (Array.isArray(providersState?.providers) ? providersState.providers : []).find(
    (p) => p.id === id,
  );
  return found?.name || id;
}

/** Saves or removes an account. `true` when it was saved. */
async function connectProvider(payload) {
  const here = stayHere();
  try {
    setModelsFeedback("Saving…");
    const res = await fetch("/api/providers/connect", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(payload),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setModelsFeedback(data.message || `Could not save provider (${res.status}).`, "error");
      return false;
    }
    here(() => showProviders(data));
    // The first account becomes the model in use: the default model's own account is not connected.
    if (!payload.clear) await activateConnectedProviderIfInterrupted(payload.provider);
    setModelsFeedback(
      payload.clear
        ? payload.provider === "chatgpt"
          ? "Signed out of ChatGPT."
          : payload.provider === "claude-agent"
            ? "Disconnected Claude plan."
            : payload.provider === "gemini-agent"
              ? "Disconnected Gemini plan."
              : `Removed ${providerDisplayName(payload.provider)}.`
        : `${providerDisplayName(payload.provider)} is connected. Its models are in the lists above.`,
      "ok",
    );
    // Signing out removes the local sign-in either way; this says when OpenAI did not confirm.
    if (typeof data.chatgpt_notice === "string" && data.chatgpt_notice) {
      setModelsFeedback(data.chatgpt_notice, "error");
    }
    return true;
  } catch {
    setModelsFeedback("Network error while saving provider credentials.", "error");
    return false;
  } finally {
    here(() => { pendingAction = null; });
  }
}

async function manageCustomModel(action, provider, model) {
  const here = stayHere();
  try {
    const res = await fetch("/api/models/custom", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ action, provider, model }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setModelsFeedback(data.message || `Could not update custom model (${res.status}).`, "error");
      return;
    }
    if (action === "add" && ui["custom-model-id"]) {
      ui["custom-model-id"].value = "";
    }
    here(() => showProviders(data));
    setModelsFeedback(
      action === "add"
        ? `Added custom model ${provider} / ${model}.`
        : `Removed custom model ${model}.`,
      "ok",
    );
  } catch {
    setModelsFeedback("Network error while updating custom models.", "error");
  } finally {
    here(() => { pendingAction = null; });
  }
}

/** What is used now, what became of the effort, and why the next start will not know it, if so. */
function sayModelsApplied(now, { not_saved: why, effort_changed: effort }) {
  setModelsFeedback([now, effort, why].filter(Boolean).join(" "), why ? "error" : "ok");
}

async function applyOrchestratorModels() {
  const here = globalThis.stayHere?.() ?? ((run) => run());
  const leadRaw = ui["orch-lead-select"]?.value || "";
  const subRaw = ui["orch-sub-select"]?.value || "";
  const [provider, model] = leadRaw.includes("::") ? leadRaw.split("::") : ["", ""];
  const [subagent_provider, subagent_model] = subRaw.includes("::") ? subRaw.split("::") : ["", ""];
  const validProviders = new Set(["anthropic", "claude-agent", "chatgpt", "openai", "deepseek", "openrouter", "gemini", "gemini-agent", "local"]);
  const body = {};
  if (validProviders.has(provider) && model) {
    body.provider = provider;
    body.model = model;
  }
  if (subagent_provider && subagent_model) {
    body.subagent_provider = subagent_provider;
    body.subagent_model = subagent_model;
  }
  try {
    setModelsFeedback("Switching models…");
    const res = await fetch("/api/orchestrator/models", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(body),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setModelsFeedback(data.message || `Could not apply model mix (${res.status}).`, "error");
      return;
    }
    const nextProvider = data.orchestrator_provider || provider;
    const nextModel = data.orchestrator_model || model;
    here(() => {
      showProviders({ ...data, orchestrator_provider: nextProvider, orchestrator_model: nextModel });
      if (nextProvider && nextModel && ui.model) {
        ui.model.textContent = safe(`${nextProvider} / ${nextModel}`);
      }
      if (body.provider && body.model && sessionMode === "live") {
        // The agent starts again with it and goes on with the conversation. What it says shows the rest.
        ended = finishing = false;
        setStatus(active ? "Working" : "Ready", `Using ${nextModel || body.model}`);
        controls();
      }
      void loadRunChoices();
    });
    sayModelsApplied(
      subagent_model
        ? `Now using ${nextModel} to lead and ${subagent_model} for helpers.`
        : `Now using ${nextModel || "the selected model"}.`,
      data,
    );
  } catch {
    setModelsFeedback("Network error while saving model routing.", "error");
  } finally {
    here(() => { pendingAction = null; });
  }
}

async function applyFrontierPairing(direction, opts = {}) {
  const here = globalThis.stayHere?.() ?? ((run) => run());
  if (!providersState) {
    await loadProviders(false);
  }
  const { opus, neon } = frontierPairOf(usableModels(providersState));
  if (!opus || !neon) {
    if (opts.openModelsOnMissing) {
      openModelsModal();
    }
    const missing = [];
    if (!opus) missing.push("Claude (or Claude plan)");
    if (!neon) missing.push("Gemini (or Gemini plan)");
    setModelsFeedback(
      `Connect ${missing.join(" and ")} below to use both together.`,
      "error",
    );
    here(() => { pendingAction = null; });
    return;
  }

  const lead = direction === "neon-opus" ? neon : opus;
  const partner = direction === "neon-opus" ? opus : neon;
  const pairTitle = `${lead.name} + ${partner.name}`;

  try {
    setModelsFeedback(`Switching to ${pairTitle}…`);
    const modelsRes = await fetch("/api/orchestrator/models", {
      method: "POST",
      credentials: "same-origin",
      headers: here(() => apiHeaders(true)),
      body: JSON.stringify({
        provider: lead.provider,
        model: lead.model,
        subagent_provider: partner.provider,
        subagent_model: partner.model,
      }),
    });
    const modelsData = await modelsRes.json().catch(() => ({}));
    if (!modelsRes.ok) {
      setModelsFeedback(
        modelsData.message || `Could not apply pairing (${modelsRes.status}).`,
        "error",
      );
      return;
    }

    const v = orchConfigState?.verification || {};
    const d = orchConfigState?.decider || {};
    const cfgRes = await fetch("/api/orchestrator/config", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({
        decider_url: d.url ?? (ui["decider-url-input"]?.value?.trim() || null),
        decider_threshold: Number(d.threshold ?? ui["decider-threshold-input"]?.value ?? 0.75),
        verify_command: v.command ?? (ui["verify-cmd-input"]?.value?.trim() || null),
        verify_max_retries: Number(v.max_retries ?? ui["verify-retries-select"]?.value ?? 2),
        verify_in_sandbox: Boolean(v.use_sandbox ?? ui["verify-sandbox-toggle"]?.checked),
        escalation_provider: partner.provider,
        escalation_model: partner.model,
        external_cli_worker:
          orchConfigState?.external_cli_worker ?? (ui["cli-worker-select"]?.value || null),
      }),
    });
    if (cfgRes.ok) {
      const cfgData = await cfgRes.json().catch(() => null);
      if (cfgData) renderOrchestratorConfig(cfgData);
    }

    here(() => {
      showProviders({ ...modelsData, orchestrator_provider: lead.provider, orchestrator_model: lead.model });
      if (ui.model) {
        ui.model.textContent = safe(pairTitle);
      }
      if (sessionMode === "live") {
        ended = finishing = false;
        setStatus(active ? "Working" : "Ready", `Using ${pairTitle}`);
        controls();
      }
      void loadRunChoices();
    });
    sayModelsApplied(
      `${lead.name} leads now. ${partner.name} helps and steps in when it is stuck.`,
      modelsData,
    );
  } catch {
    setModelsFeedback("Network error while switching to both models.", "error");
  } finally {
    here(() => { pendingAction = null; });
  }
}

async function activateConnectedProviderIfInterrupted(providerId) {
  const here = globalThis.stayHere?.() ?? ((run) => run());
  const inUse = availableModels[Number(ui["model-select"]?.value)]?.provider;
  const first = inUse !== providerId && window.RecodeAgentReady?.connectedAccounts?.(providersState).join() === providerId;
  if (!providerId || sessionMode !== "live" || (!finishing && !ended && !first)) return;
  const models = Array.isArray(providersState?.models) ? providersState.models : [];
  const candidates = models.filter((m) => m.provider === providerId && m.connected);
  if (candidates.length === 0) {
    return;
  }
  const preferredOrder = providersState?.pick_first?.[providerId] || [];
  let chosen = null;
  for (const id of preferredOrder) {
    chosen = candidates.find((m) => m.model === id) || null;
    if (chosen) break;
  }
  if (!chosen) chosen = candidates[0];
  await switchModel(providerId, chosen.model);
  const now = modelsAfter(providersState);
  if (now.length > 0) here(() => syncModelSwitcher(providerId, chosen.model, now));
}
