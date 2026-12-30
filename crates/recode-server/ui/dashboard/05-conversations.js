
function mergeAvailableModels(existing, incoming) {
  const merged = [];
  const seen = new Set();
  for (const list of [existing, incoming]) {
    if (!Array.isArray(list)) continue;
    for (const item of list) {
      if (!item || !item.provider || !item.model) continue;
      const key = `${item.provider}::${item.model}`;
      if (seen.has(key)) continue;
      seen.add(key);
      merged.push(item);
    }
  }
  return merged;
}

// Group headings say who pays for a model: a plan, or an API key.
const PROVIDER_NAMES = {
  anthropic: "Claude API key",
  "claude-agent": "Claude plan",
  chatgpt: "ChatGPT plan",
  openai: "OpenAI API key",
  deepseek: "DeepSeek API key",
  openrouter: "OpenRouter",
  gemini: "Gemini API key",
  "gemini-agent": "Gemini plan",
  local: "Local server",
};

/** The model we would pick ourselves; marked in the picker. */
const RECOMMENDED_MODEL = /(^|\/)claude-opus-5-5$|^opus$/;

const WORD_SPELLINGS = { gpt: "GPT", glm: "GLM", deepseek: "DeepSeek", qwen: "Qwen" };

/** A model ID as people say it: `claude-opus-5-5` → `Claude Opus 5.5`. */
function friendlyModelName(id) {
  const raw = String(id || "");
  if (raw === "opus") return "Claude Opus";
  if (!/^[a-z0-9.\-]+$/i.test(raw)) return raw;
  const words = [];
  for (const part of raw.split("-")) {
    const previous = words[words.length - 1];
    if (/^\d+$/.test(part) && previous !== undefined && /^\d+(\.\d+)?$/.test(previous)) {
      words[words.length - 1] = `${previous}.${part}`;
    } else if (/^\d/.test(part) && previous === "GPT") {
      words[words.length - 1] = `GPT-${part}`;
    } else if (WORD_SPELLINGS[part.toLowerCase()]) {
      words.push(WORD_SPELLINGS[part.toLowerCase()]);
    } else {
      words.push(part.charAt(0).toUpperCase() + part.slice(1));
    }
  }
  return words.join(" ");
}

// The two models that work as a pair. The picker is filled from the session's first event, which lists
// models and not what they are to each other, so the page names them itself. `offered_models.rs` in
// recode-llm checks every model named in this file against the list that the server reads.
const isPairOpus = (provider, model) =>
  (provider === "claude-agent" && model === "opus") || String(model || "").includes("opus-5-5");
const isPairNeon = (model) => model === "gemini-4-neon";

function optionsSupportFrontierPair(options) {
  const list = Array.isArray(options) ? options : [];
  return list.some((m) => isPairOpus(m.provider, m.model)) && list.some((m) => isPairNeon(m.model));
}

function syncModelSwitcher(provider, model, options) {
  modelInUse = { provider, model };
  if (isAway() || !ui["model-switcher"] || !ui["model-select"]) return;
  if (sessionMode !== "live" || !Array.isArray(options) || options.length === 0) {
    ui["model-switcher"].hidden = true;
    return;
  }
  availableModels = options;
  ui["model-select"].replaceChildren();
  let matchedIndex = 0;
  const groups = new Map();
  options.forEach((opt, idx) => {
    const el = document.createElement("option");
    el.value = String(idx);
    const groupName = PROVIDER_NAMES[opt.provider] || opt.provider;
    const hasOwnLabel =
      opt.label && opt.label !== opt.model && opt.label !== `${opt.provider} / ${opt.model}`;
    const name = hasOwnLabel
      ? opt.label.replace(` (${groupName})`, "")
      : friendlyModelName(opt.model);
    el.textContent = safe(RECOMMENDED_MODEL.test(opt.model) ? `${name} · Recommended` : name);
    el.dataset.note = safe(opt.model);
    if (opt.provider === provider && opt.model === model) matchedIndex = idx;
    if (!groups.has(opt.provider)) {
      const group = document.createElement("optgroup");
      group.label = safe(groupName);
      groups.set(opt.provider, group);
      ui["model-select"].append(group);
    }
    groups.get(opt.provider).append(el);
  });
  // Two models working together come last: one model is the usual choice.
  if (optionsSupportFrontierPair(options)) {
    const pairGroup = document.createElement("optgroup");
    pairGroup.label = "Two models together";
    for (const [val, label] of [
      ["pair::opus-neon", "Claude Opus 5.5 leads, Gemini 4 Neon helps"],
      ["pair::neon-opus", "Gemini 4 Neon leads, Claude Opus 5.5 helps"],
    ]) {
      const opt = document.createElement("option");
      opt.value = val;
      opt.textContent = label;
      pairGroup.append(opt);
    }
    ui["model-select"].append(pairGroup);
  }
  // Grouping reorders the options, so select by value, not by position.
  if (activeFrontierPair && optionsSupportFrontierPair(options)) {
    ui["model-select"].value = `pair::${activeFrontierPair}`;
  } else {
    ui["model-select"].value = String(matchedIndex);
  }
  ui["model-switcher"].hidden = false;
}

async function loadSavedTakes() {
  if (sessionMode !== "live") {
    renderTakesInto(ui["saved-sessions-full-list"], [], false);
    renderRailConversations([]);
    return;
  }
  try {
    const res = await fetch("/api/takes", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    const data = await res.json();
    const takes = Array.isArray(data.takes) ? data.takes : [];
    renderTakesInto(ui["saved-sessions-full-list"], takes, false);
    renderRailConversations(takes);
    updateMainChatCard(takes);
  } catch {
    // Non-fatal UI refresh failure.
  }
}

function updateMainChatCard(takes) {
  const card = ui["main-chat-card"];
  const meta = ui["main-chat-meta"];
  const toggle = ui["main-chat-auto-toggle"];
  if (toggle) {
    try {
      toggle.checked = window.localStorage?.getItem("recode.autoMainChat") === "1";
    } catch {
      toggle.checked = false;
    }
  }
  const latest = Array.isArray(takes) && takes.length > 0 ? takes[0] : null;
  latestMainTakeId = latest?.id || null;
  if (!card) return;
  // Only as the page is opened. An empty chat later on is one that the person began.
  const isFirstLook = sessionMode === "live" && !autoMainChatCheckedOnce;
  if (isFirstLook) autoMainChatCheckedOnce = true;
  if (!latest || sessionMode !== "live" || firstSent || entries > 0) {
    card.hidden = true;
    return;
  }
  const label = safe(latest.title || latest.preview || "Previous workspace thread");
  const statusTag = latest.verified_pass
    ? " · ✓ Verified"
    : latest.rl_grade === "verified_fail"
      ? " · ✗ Check failed"
      : "";
  const msgCount = Number(latest.message_count || 0);
  if (meta) meta.textContent = `${label} · ${msgCount} ${msgCount === 1 ? "message" : "messages"}${statusTag}`;
  card.hidden = false;
  if (isFirstLook) {
    let shouldAuto = false;
    try {
      shouldAuto = window.localStorage?.getItem("recode.autoMainChat") === "1";
    } catch {
      shouldAuto = false;
    }
    if (shouldAuto && latest.id && !active) void resumeTake(latest.id);
  }
}

function renderTakesInto(listEl, takes, compact) {
  if (!listEl) return;
  listEl.replaceChildren();
  if (takes.length === 0) {
    const li = document.createElement("li");
    if (compact) {
      li.className = "saved-takes-empty";
      li.textContent = "No saved conversations yet.";
    } else {
      li.className = "saved-empty-card";
      const iconWrap = document.createElement("div");
      iconWrap.className = "saved-empty-icon";
      iconWrap.setAttribute("aria-hidden", "true");
      const svgNs = "http://www.w3.org/2000/svg";
      const svg = document.createElementNS(svgNs, "svg");
      svg.setAttribute("width", "18");
      svg.setAttribute("height", "18");
      svg.setAttribute("viewBox", "0 0 24 24");
      svg.setAttribute("fill", "none");
      svg.setAttribute("stroke", "currentColor");
      svg.setAttribute("stroke-width", "1.7");
      svg.setAttribute("stroke-linecap", "round");
      svg.setAttribute("stroke-linejoin", "round");
      const path = document.createElementNS(svgNs, "path");
      path.setAttribute("d", "M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z");
      svg.append(path);
      iconWrap.append(svg);

      const title = document.createElement("div");
      title.className = "saved-empty-title";
      title.textContent = "No saved sessions yet";
      const sub = document.createElement("div");
      sub.className = "saved-empty-sub";
      sub.textContent =
        sessionMode === "live"
          ? "Start a fresh coding conversation right from here, or type a prompt in Current thread."
          : "Start a fresh thread from here to clear the timeline and try a new task.";
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "button saved-empty-cta";
      btn.textContent = "+ Start new session";
      btn.addEventListener("click", () => {
        startNewSession();
      });
      li.append(iconWrap, title, sub, btn);
    }
    listEl.append(li);
    return;
  }
  for (const take of takes) {
    const li = document.createElement("li");
    li.className = "saved-take-item";
    li.dataset.takeId = take.id;

    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "saved-take-btn";
    const titleSpan = document.createElement("span");
    titleSpan.className = "saved-take-title";
    titleSpan.textContent = safe(take.title || take.preview || "Saved conversation");
    const metaSpan = document.createElement("span");
    metaSpan.className = "saved-take-meta";
    metaSpan.textContent = compact
      ? `Resume · ${safe(take.model || "")}`
      : `Resume · ${safe(take.model || "")} · ${Number(take.message_count || 0)} messages`;
    if (take.verified_pass || take.rl_grade === "verified_fail") {
      const badge = document.createElement("span");
      badge.className = take.verified_pass ? "take-rl-badge pass" : "take-rl-badge fail";
      badge.textContent = take.verified_pass ? "✓ Verified" : "✗ Check failed";
      metaSpan.append(badge);
    }
    btn.append(titleSpan, metaSpan);
    btn.addEventListener("click", () => void resumeTake(take.id));
    li.append(btn);
    listEl.append(li);
  }
}

/** A new chat with an agent of its own. Where there is one agent only, its session starts again in place. */
function startNewSession() {
  if (sessionMode === "live") return startNewChat();
  return (pendingAction = startNewHere());
}

async function startNewHere() {
  try {
    setStatus("Starting new session", "Preparing fresh thread");
    await fetch("/api/takes/new", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
    });
    clearTimelineEntries();
    window.RecodeWebGPU?.resetHistory?.();
    if (ralphState.active) stopRalphLoop("New session started.");
    if (ui["session-config"]) ui["session-config"].open = false;
    ended = false;
    finishing = false;
    active = false;
    firstSent = false;
    question = null;
    answerLine = null;
    switchView("session");
    setStatus("Ready", "New session ready — send a task to start");
    controls();
    ui.prompt?.focus();
  } catch {
    switchView("session");
    clearTimelineEntries();
    controls();
    ui.prompt?.focus();
  } finally {
    pendingAction = null;
  }
}

// Draws the saved conversation the agent is in now, in place of what the page shows.
function showConversation(data) {
  clearTimelineEntries();
  if (data.take?.id) takeId = data.take.id;
  startMissing = data.start_missing === true;
  const msgs = Array.isArray(data.messages) ? data.messages : [];
  for (const msg of msgs) renderStoredOrLiveMessage(msg);
  if (ui["session-config"] && msgs.length > 0) ui["session-config"].open = false;
  ended = finishing = active = firstSent = false;
  switchView("session");
  controls();
}

/** Says in the conversation that a choice holds now and is forgotten at the next start. */
function showNotSaved({ not_saved: why }) {
  if (why) entry("warning", "Not saved for the next start", "MODEL", safe(why));
}

async function switchModel(provider, model) {
  if (sessionMode !== "live") return;
  // Whichever chat is on the screen when the answer comes, it is about this one.
  const here = globalThis.stayHere?.() ?? ((run) => run());
  try {
    setStatus("Switching model", `${safe(provider)} / ${safe(model)}`);
    const res = await fetch("/api/model", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ provider, model }),
    });
    if (!res.ok) {
      here(() => {
        entry(
          "warning",
          "Model switch rejected",
          `HTTP ${res.status}`,
          "Could not switch provider or model.",
        );
        setStatus("Ready", "Waiting for your next instruction");
      });
      return;
    }
    const data = await res.json();
    const source = `${safe(data.provider)} / ${safe(data.model)}`;
    here(() => {
      ui["start-model"].textContent = source;
      ui.model.textContent = source;
      // The agent starts again with the new model and goes on with the conversation. What it says shows the rest.
      modelInUse = { provider: data.provider, model: data.model };
      globalThis.drawModelMix?.();
      ended = finishing = false;
      setStatus(active ? "Working" : "Ready", `Using ${source}`);
      controls();
      showNotSaved(data);
    });
    postMacShellMessage({ action: "syncModel", provider: data.provider, model: data.model });
  } finally {
    here(() => { pendingAction = null; });
  }
}

async function switchOrchestrator(mode, effortOverride) {
  const targetMode = ORCHESTRATORS[mode] ? mode : "smart";
  const nextEffort = effortOverride || activeEffort;
  const previous = activeOrchestrator;
  const prevEffort = activeEffort;
  activeEffort = nextEffort;
  renderOrchestratorUi(targetMode);
  renderEffortUi();
  if (sessionMode !== "live" && sessionMode !== "demo" && sessionMode !== "browser_os") {
    return;
  }
  const here = stayHere();
  try {
    setStatus("Updating mode", `${ORCHESTRATORS[targetMode].label} · ${nextEffort}`);
    const res = await fetch("/api/orchestrator", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ orchestrator: targetMode, effort: nextEffort }),
    });
    here(() => {
      if (!res.ok) {
        activeEffort = prevEffort;
        renderOrchestratorUi(previous);
        renderEffortUi();
        entry(
          "warning",
          "Mode switch rejected",
          `HTTP ${res.status}`,
          "Could not update agent mode.",
        );
        setStatus(active ? "Working" : "Ready", "Waiting for your next instruction");
        return;
      }
      ended = finishing = false;
      // In a chat the agent starts again with the new mode, and what it says shows whether it works.
      if (sessionMode !== "live") active = false;
      setStatus(active ? "Working" : "Ready", `${ORCHESTRATORS[targetMode].label} mode (${nextEffort} effort)`);
      controls();
    });
  } finally {
    here(() => { pendingAction = null; });
  }
}

function showReady(event) {
  if (
    ready ||
    event.format !== "recode-dashboard@v2" ||
    event.provider_verified !== false ||
    !["live", "mock", "demo"].includes(event.mode) ||
    !["ask", "workspace", "free", "unknown"].includes(event.gate) ||
    !["required", "auto", "off", "unknown"].includes(event.booth)
  ) {
    throw new Error("unsupported dashboard startup");
  }
  ready = true;
  sessionMode = event.mode;
  // Everything up to `caught_up` was said before the page joined.
  catchingUp = event.mode === "live";
  if (typeof event.chat === "string") chatId = event.chat;
  // It may also be the same one, of which the page missed more than the dashboard keeps.
  const isAnother = event.resumed === false && (takeId === null ? seen !== null : takeId !== event.take_id);
  if (typeof event.take_id === "string" || isAnother) takeId = event.take_id;
  if (typeof event.line === "string") lineId = event.line;
  if (typeof event.role === "string") role = event.role;
  if (event.resumed === false) drawAgain(isAnother);
  // What is being written now comes whole, into the row that has the beginning of it.
  else Object.assign(streaming, { thinkingText: "", dirtyThinking: false, textContent: "", dirtyText: false });
  startMissing = event.start_missing === true;
  if (event.mode === "live" && !event.editor_context && !document.body.dataset.projectReady) {
    document.body.dataset.projectReady = "true";
    document.dispatchEvent(new Event("recode-project-ready"));
  }
  const project =
    typeof event.project === "string" && event.project
      ? safe(event.project)
      : "Unknown";
  const provider =
    typeof event.provider === "string" && event.provider
      ? safe(event.provider)
      : "Unknown";
  const model =
    typeof event.model === "string" && event.model
      ? safe(event.model)
      : "Unknown";
  const source =
    event.mode === "live"
      ? `${provider} / ${model}`
      : event.mode === "demo"
        ? "Demo · scripted"
        : "Scripted mock";
  ui["start-project"].textContent =
    project + (event.project_redacted ? " (redacted)" : "");
  ui.project.textContent = shortProjectLabel(ui["start-project"].textContent);
  ui.project.title = ui["start-project"].textContent;
  ui["start-model"].textContent =
    source + (event.model_redacted ? " (redacted)" : "");
  ui.model.textContent = ui["start-model"].textContent;
  ui["start-gate"].textContent = {
    ask: "Ask for changes",
    workspace: "Workspace rules",
    free: "Free mode",
    unknown: "Unknown",
  }[event.gate];
  ui["start-booth"].textContent = {
    required: "Required for commands",
    auto: "Automatic",
    off: "Off",
    unknown: "Unknown",
  }[event.booth];
  ui["mode-label"].textContent =
    event.mode === "demo"
      ? "Offline demo"
      : event.mode === "mock"
        ? "Scripted mock"
        : "Local";
  ui["start-note"].textContent =
    event.mode === "live"
      ? "Project content may be sent to the selected provider and calls may cost money. Provider and model availability have not been verified; configured gate rules may allow calls."
      : "No AI provider is contacted. Scripted tool calls can still request project actions; gate rules apply.";
  ui["demo-note"].hidden = event.mode !== "demo";
  if (ui["session-config"]) ui["session-config"].open = false;
  if (event.mode === "demo") {
    const sugButtons = document.querySelectorAll("#suggestions .suggestion");
    if (sugButtons[0]) {
      sugButtons[0].dataset.prompt =
        "Add a TTL LRU cache and sliding-window rate limiter to src/server.py and add tests.";
      sugButtons[0].textContent = "Build TTL cache & rate limiter";
    }
    if (sugButtons[1]) {
      sugButtons[1].dataset.prompt = "Inspect the files in this workspace and explain the caching design.";
      sugButtons[1].textContent = "Inspect workspace files";
    }
    // The demo's script has no answer to the others.
    for (const other of Array.from(sugButtons).slice(2)) other.remove();
  }
  if (ui["orchestrator-wrap"]) {
    ui["orchestrator-wrap"].hidden = false;
  }
  renderOrchestratorUi(
    typeof event.orchestrator === "string" ? event.orchestrator : "smart",
  );
  void loadRunChoices();
  // The event has the models that were known when the dashboard started.
  syncModelSwitcher(provider, model, mergeAvailableModels(availableModels, event.available_models));
  helperInUse = { provider: event.subagent_provider, model: event.subagent_model };
  drawModelMix();
  if (!isProjectShown) showProject(event);
  if (!catchingUp) setStatus("Ready", "Send a task to start");
  controls();
}

let isProjectShown = false;
/** What the page shows of the project whichever chat is open: loaded once, with the first of them. */
function showProject(event) {
  isProjectShown = true;
  // In a chat these two come with the end of what was said before.
  if (!catchingUp) {
    loadSavedTakes();
    void loadChanges(false);
  }
  loadThemes();
  void loadPermissions();
  void loadTraceVault();
  void loadProviders(true);
  scheduleIdle(() => {
    void loadCliStatus();
    void loadOrchestratorConfig();
    void loadWorkspaces();
    void loadThreads();
    void loadGateConfig();
    void loadAutomations();
  });
  syncInspectorVisibility();
  if (event.editor_context !== null && event.editor_context !== undefined)
    showEditorContext(event.editor_context);
}

let lastReceiptRenderKey = "";
function renderReceipt(receipt) {
  if (!receipt || globalThis.isAway?.()) return;
  const prior =
    receiptTracker.current !== receipt &&
    receiptTracker.current &&
    !receiptTracker.current.done;
  const renderKey = `${receipt._id || 0}:${receipt._ver || 0}:${receipt.status || ""}:${receipt.tools?.size || 0}:${prior ? 1 : 0}`;
  if (renderKey === lastReceiptRenderKey && !ui.receipt.hidden) return;
  lastReceiptRenderKey = renderKey;
  ui.receipt.hidden = false;
  const labels = { ended: "Finished", failed: "Failed", cancelled: "Stopped", unknown: "Unknown how it ended" };
  const ver = receiptTracker.summarizeVerification(receipt);
  const root = workspacesState?.current_path || workspacesState?.current;
  const page = prior || standaloneBrowserOs ? null : receiptTracker.previewTarget(receipt, root);
  globalThis.RecodeAppCreator?.offerPreview?.(page);
  let baseLabel = labels[receipt.status] || labels.unknown;
  const changed = ver.filesModified.length === 1 ? "1 file changed" : `${ver.filesModified.length} files changed`;
  if (ver.rlGrade === "verified_pass") {
    baseLabel += `, ${changed}, ${ver.checksPassed === 1 ? "1 check" : `${ver.checksPassed} checks`} passed`;
  } else if (ver.rlGrade === "verified_fail") {
    baseLabel += `, ${changed}, a check failed`;
  } else if (ver.filesModified.length > 0) {
    baseLabel += `, ${changed}`;
  }
  ui["receipt-status"].textContent = baseLabel;
  ui["receipt-description"].textContent = prior
    ? "This is the previous turn; a new turn is in progress. An ended turn does not prove the task succeeded."
    : "This is a summary of reported tool activity. An ended turn does not prove the task succeeded.";
  ui["receipt-tools"].replaceChildren();
  const states = {
    proposed: "proposed; outcome not reported",
    started: "started; outcome not reported",
    blocked: "blocked",
    reported_success: "success reported",
    reported_error: "error reported",
    unknown: "outcome unknown",
  };
  for (const item of receipt.tools.values()) {
    const li = document.createElement("li");
    const paths =
      item.paths.length && item.status === "reported_success"
        ? ` · input named: ${item.paths.map(safe).join(", ")}`
        : "";
    li.textContent = `${safe(item.name)}: ${states[item.status] || "outcome unknown"}${paths}`;
    ui["receipt-tools"].append(li);
  }
  if (!receipt.tools.size) {
    const li = document.createElement("li");
    li.textContent =
      "No tool activity was summarized; this does not establish that nothing changed.";
    ui["receipt-tools"].append(li);
  }
  if (receipt.incomplete) {
    const li = document.createElement("li");
    li.textContent = "Some activity could not be summarized.";
    ui["receipt-tools"].append(li);
  }
}
