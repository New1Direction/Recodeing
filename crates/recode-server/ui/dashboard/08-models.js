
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

// Climb loads its script and stylesheet the first time it opens, so the page does not carry them.
let climbLoading = null;

function loadClimb() {
  climbLoading ||= new Promise((resolve, reject) => {
    const style = document.createElement("link");
    style.rel = "stylesheet";
    style.href = "./climb.css";
    document.head.append(style);
    const script = document.createElement("script");
    script.src = "./climb.js";
    script.onload = () => resolve();
    script.onerror = () => {
      climbLoading = null;
      script.remove();
      reject(new Error("climb.js did not load"));
    };
    document.head.append(script);
  });
  return climbLoading;
}

let pressingsLoading = null;

/** Loads ui/pressings-view.js the first time Pressings opens. */
function loadPressings() {
  pressingsLoading ||= new Promise((resolve, reject) => {
    const script = document.createElement("script");
    script.src = "./pressings-view.js";
    script.onload = () => resolve();
    script.onerror = () => {
      pressingsLoading = null;
      script.remove();
      reject(new Error("pressings-view.js did not load"));
    };
    document.head.append(script);
  });
  return pressingsLoading;
}

let swarmsLoading = null;
let swarmsInitialized = false;

/** Loads ui/swarms.css and ui/swarms.js the first time Swarms opens or runs. */
function ensureSwarmsLoaded() {
  if (globalThis.RecodeSwarms) {
    if (!swarmsInitialized) {
      swarmsInitialized = true;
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
    }
    return Promise.resolve(globalThis.RecodeSwarms);
  }
  swarmsLoading ||= new Promise((resolve, reject) => {
    const style = document.createElement("link");
    style.rel = "stylesheet";
    style.href = "./swarms.css";
    document.head.append(style);
    const script = document.createElement("script");
    script.src = "./swarms.js";
    script.onload = () => {
      void ensureSwarmsLoaded().then(resolve, reject);
    };
    script.onerror = () => {
      swarmsLoading = null;
      style.remove();
      script.remove();
      reject(new Error("swarms.js did not load"));
    };
    document.head.append(script);
  });
  return swarmsLoading;
}

function openSwarms() {
  void ensureSwarmsLoaded()
    .then((api) => api?.open())
    .catch((error) => showMagicToast("Swarms did not open", error.message, "error"));
}

/** Frames the Pressings gallery. Its "Ask an agent" fills the message box; it never sends. */
function openPressings() {
  loadPressings()
    .then(() =>
      globalThis.RecodePressings?.open(ui["pressings-view"], {
        apiHeaders,
        showChat: () => switchView("session"),
        composer: ui.prompt,
      }),
    )
    .catch((error) => showMagicToast("Pressings did not open", error.message, "error"));
}

function openClimb() {
  closeTransientPopovers("climb");
  loadClimb()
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
  if (except !== "vault-popover") closeVaultPopover();
  if (except !== "memory-popover") closeMemoryPopover();
  if (except !== "handoff-modal") closeHandoffModal();
  if (except !== "shortcuts-modal") closeShortcutsModal();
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
  const subModel = data?.subagent_model ? data.subagent_model : "Same as Lead";
  if (ui["insp-orch-models"]) {
    ui["insp-orch-models"].textContent = safe(`Lead: ${leadModel} · Helpers: ${subModel}`);
  }
}

function populateRoutingSelect(selectEl, models, selectedProvider, selectedModel, allowSame) {
  if (!selectEl) return;
  selectEl.replaceChildren();
  if (allowSame) {
    const sameOpt = document.createElement("option");
    sameOpt.value = "";
    sameOpt.textContent = "Same as lead";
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
  const opusNeonActive =
    isPairOpus(data.orchestrator_provider, data.orchestrator_model) &&
    isPairNeon(data.subagent_model);
  const neonOpusActive =
    isPairNeon(data.orchestrator_model) && isPairOpus(data.subagent_provider, data.subagent_model);
  activeFrontierPair = opusNeonActive ? "opus-neon" : neonOpusActive ? "neon-opus" : null;
  helperInUse = { provider: data.subagent_provider, model: data.subagent_model };
  if (isAway()) return;
  providersState = data;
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

async function loadProviders(syncToolbar = false, known = availableModels) {
  const here = globalThis.stayHere?.() ?? ((run) => run());
  // The answer says which model the chat has. One that is only just being opened has no name to ask with yet.
  await globalThis.whenConnected?.();
  try {
    const res = await fetch("/api/providers", {
      credentials: "same-origin",
      headers: here(() => apiHeaders(false)),
    });
    if (!res.ok) return;
    const data = await res.json();
    here(() => {
      renderProvidersModal(data);
      if (syncToolbar && Array.isArray(data.available_models) && data.available_models.length > 0) {
        const merged = mergeAvailableModels(known, data.available_models);
        syncModelSwitcher(data.orchestrator_provider || merged[0]?.provider || "", data.orchestrator_model || merged[0]?.model || "", merged);
      }
    });
  } catch {
    // Non-fatal UI refresh failure.
  }
}

function providerDisplayName(id) {
  const found = (Array.isArray(providersState?.providers) ? providersState.providers : []).find(
    (p) => p.id === id,
  );
  return found?.name || id;
}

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
      return;
    }
    here(() => {
      renderProvidersModal(data);
      const merged = mergeAvailableModels(availableModels, data.available_models);
      if (merged.length > 0) {
        syncModelSwitcher(
          data.orchestrator_provider || merged[0].provider,
          data.orchestrator_model || merged[0].model,
          merged,
        );
      }
    });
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
  } catch {
    setModelsFeedback("Network error while saving provider credentials.", "error");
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
    here(() => {
      renderProvidersModal(data);
      const merged = mergeAvailableModels(availableModels, data.available_models);
      if (merged.length > 0) {
        syncModelSwitcher(
          data.orchestrator_provider || merged[0].provider,
          data.orchestrator_model || merged[0].model,
          merged,
        );
      }
    });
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

/** What is used now, and why the next start will not know it, if so. */
function sayModelsApplied(now, { not_saved: why }) {
  if (why) setModelsFeedback(`${now} ${why}`, "error");
  else setModelsFeedback(now, "ok");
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
      renderProvidersModal(data);
      const merged = mergeAvailableModels(availableModels, data.available_models);
      if (merged.length > 0) {
        syncModelSwitcher(
          nextProvider || merged[0].provider,
          nextModel || merged[0].model,
          merged,
        );
      }
      if (nextProvider && nextModel && ui.model) {
        ui.model.textContent = safe(`${nextProvider} / ${nextModel}`);
      }
      if (body.provider && body.model && sessionMode === "live") {
        // The agent starts again with it and goes on with the conversation. What it says shows the rest.
        ended = finishing = false;
        setStatus(active ? "Working" : "Ready", `Using ${nextModel || body.model}`);
        controls();
      }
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

function findFrontierPairingChoices(models) {
  const list = Array.isArray(models) ? models : [];
  const opus =
    list.find((m) => m.connected && m.provider === "anthropic" && m.model === "claude-opus-5-5") ||
    list.find(
      (m) =>
        m.connected && m.provider === "claude-agent" && isPairOpus(m.provider, m.model),
    ) ||
    list.find((m) => (m.connected || m.custom) && isPairOpus("", m.model)) ||
    null;
  const neon =
    list.find((m) => m.connected && m.provider === "gemini" && isPairNeon(m.model)) ||
    list.find((m) => m.connected && m.provider === "gemini-agent" && isPairNeon(m.model)) ||
    list.find((m) => (m.connected || m.custom) && isPairNeon(m.model)) ||
    null;
  return { opus, neon };
}

async function applyFrontierPairing(direction, opts = {}) {
  const here = globalThis.stayHere?.() ?? ((run) => run());
  if (!providersState) {
    await loadProviders(false);
  }
  const { opus, neon } = findFrontierPairingChoices(providersState?.models);
  if (!opus || !neon) {
    if (opts.openModelsOnMissing) {
      openModelsModal();
    }
    const missing = [];
    if (!opus) missing.push("Claude (or Claude plan)");
    if (!neon) missing.push("Gemini (or Gemini plan)");
    setModelsFeedback(
      `Connect ${missing.join(" and ")} below to activate Opus 5.5 + Gemini 4 Neon.`,
      "error",
    );
    here(() => { pendingAction = null; });
    return;
  }

  const lead = direction === "neon-opus" ? neon : opus;
  const partner = direction === "neon-opus" ? opus : neon;
  const pairTitle =
    direction === "neon-opus" ? "Gemini 4 Neon + Opus 5.5" : "Opus 5.5 + Gemini 4 Neon";

  try {
    setModelsFeedback(`Activating ${lead.model} + ${partner.model}…`);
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
      renderProvidersModal(modelsData);
      const merged = mergeAvailableModels(availableModels, modelsData.available_models);
      if (merged.length > 0) {
        syncModelSwitcher(lead.provider, lead.model, merged);
      }
      if (ui.model) {
        ui.model.textContent = safe(pairTitle);
      }
      if (sessionMode === "live") {
        ended = finishing = false;
        setStatus(active ? "Working" : "Ready", `Using ${pairTitle}`);
        controls();
      }
    });
    sayModelsApplied(
      `SOTA pairing active: ${lead.model} (lead) + ${partner.model} (helpers & escalation).`,
      modelsData,
    );
  } catch {
    setModelsFeedback("Network error while activating SOTA pairing.", "error");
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
  const merged = mergeAvailableModels(availableModels, providersState?.available_models);
  if (merged.length > 0) {
    here(() => syncModelSwitcher(providerId, chosen.model, merged));
  }
}
