
function connectSocket(protocols) {
  socket = new WebSocket(`${location.protocol === "https:" ? "wss:" : "ws:"}//${location.host}/session`, protocols);
  socket.addEventListener("open", () => {
    ready = false;
    connected = true;
    hadSessionConnection = true;
    ui.connection.classList.remove("offline");
    ui.connection.classList.add("online");
    ui["connection-text"].textContent = "Connected";
    setStatus("Preparing", "Waiting for the local session details");
    controls();
  });
  socket.addEventListener("message", (event) => {
    try {
      onEvent(JSON.parse(event.data));
    } catch {
      entry(
        "warning",
        "Invalid session event",
        "inspect before retrying",
        "The dashboard could not read an event.",
      );
      socket.close();
    }
  });
  socket.addEventListener("error", () => {
    authChecked = true;
    ui["connection-text"].textContent = "Connection failed";
    controls();
  });
  socket.addEventListener("close", () => {
    connected = false;
    authChecked = true;
    ui.connection.classList.remove("online");
    ui.connection.classList.add("offline");
    ui["connection-text"].textContent = "Disconnected";
    if (!ended) {
      renderReceipt(
        receiptTracker.observe({ type: "dashboard", subtype: "error" }),
      );
      setStatus(
        "Disconnected",
        "Inspect any work before starting a new session",
      );
      entry(
        "warning",
        "Session disconnected",
        "outcome may be unknown",
        "The session is not automatically restarted. Actions already started may still have had effects.",
      );
    }
    controls();
  });
}

async function bootStandaloneBrowserOs() {
  standaloneBrowserOs = true;
  sessionMode = "browser_os";
  await window.RecodeBrowserOS?.installStandaloneFetch();
  connected = true;
  ready = true;
  if (ui["connection"]) ui["connection"].className = "connection ready";
  if (ui["connection-text"]) ui["connection-text"].textContent = "Browser OS";
  if (ui["brand-subtitle"]) ui["brand-subtitle"].textContent = "Web";
  if (ui["workspace-name"]) ui["workspace-name"].textContent = "Workspace";
  if (ui.project) {
    ui.project.textContent = shortProjectLabel("browser-opfs://workspace");
    ui.project.title = "browser-opfs://workspace";
  }
  if (ui.model) ui.model.textContent = "WebGPU + recode-wasm";
  if (ui["perm-label"]) ui["perm-label"].textContent = "Workspace Auto";
  if (ui["mode-label"]) ui["mode-label"].textContent = "Browser";
  if (ui["start-project"]) ui["start-project"].textContent = "browser-opfs://workspace";
  if (ui["start-model"]) ui["start-model"].textContent = "WebGPU + recode-wasm";
  if (ui["start-gate"]) ui["start-gate"].textContent = "OPFS Sandbox";
  if (ui["start-booth"]) ui["start-booth"].textContent = "In-Tab Wasm";
  setStatus("Ready", "Running locally in your browser");
  controls();
  void refreshWebGpuAndWasmUi();
  void loadChanges();
  scheduleIdle(() => {
    void loadThreads();
    void loadGateConfig();
    void loadAutomations();
  });
}

function initWallpaper() {
  wallpaper = window.RecodeWallpaper?.init({ apiHeaders }) || null;
  window.RecodeMaterialStudio?.init({ apiHeaders });
  // Re-apply the theme when a wallpaper turns on or off so the scene and glass follow it.
  window.addEventListener("recode:wallpaper-change", () => {
    const current = loadedThemes.find((t) => t.id === activeThemeId) || loadedThemes[0];
    if (current) applyTheme(current, activeFontOverride);
  });
}

async function init() {
  initWallpaper();
  renderOrchestratorUi("smart");
  initRunChoices();
  const params = new URLSearchParams(window.location.search);
  if (params.get("mode") === "web") {
    await bootStandaloneBrowserOs();
    return;
  }
  if (authToken) {
    // A fresh link opens the session; a reload offers the resume protocol, which the server
    // accepts only for a live session.
    connectSocket([linkToken ? `recode-v1.${authToken}` : `recode-v1r.${authToken}`]);
    return;
  }

  try {
    const res = await fetch("/api/auth", { credentials: "same-origin" });
    const ct = res.headers.get("content-type") || "";
    if (res.ok && ct.includes("application/json")) {
      const data = await res.json();
      if (data && data.authenticated === true) {
        connectSocket(["recode-v1"]);
        return;
      }
    } else {
      await bootStandaloneBrowserOs();
      return;
    }
  } catch {
    await bootStandaloneBrowserOs();
    return;
  }

  authChecked = true;
  setStatus(
    "Link unavailable",
    "Open the private link from the launching terminal",
  );
  ui["connection-text"].textContent = "No access link";
  controls();
}

function setOrchConfigFeedback(msg, tone = "") {
  const box = ui["orch-config-feedback"];
  if (!box) return;
  if (!msg) {
    box.hidden = true;
    box.textContent = "";
    box.className = "models-banner";
    return;
  }
  box.hidden = false;
  box.textContent = safe(msg);
  box.className = tone ? `models-banner ${tone}` : "models-banner";
}

function syncEscalationSelect(models, verifyCfg) {
  const sel = ui["escalation-model-select"];
  if (!sel) return;
  sel.replaceChildren();
  const noneOpt = document.createElement("option");
  noneOpt.value = "";
  noneOpt.textContent = "None (retry same model)";
  sel.append(noneOpt);

  const seen = new Set();
  const addOpt = (provider, model, suffix) => {
    if (!provider || !model) return;
    const key = `${provider}::${model}`;
    if (seen.has(key)) return;
    seen.add(key);
    const opt = document.createElement("option");
    opt.value = key;
    opt.textContent = safe(suffix ? `${provider} / ${model} · ${suffix}` : `${provider} / ${model}`);
    sel.append(opt);
  };

  if (verifyCfg?.escalation_provider && verifyCfg?.escalation_model) {
    addOpt(verifyCfg.escalation_provider, verifyCfg.escalation_model, "configured");
  }
  if (Array.isArray(models)) {
    for (const item of models) {
      const badge = item.custom ? "custom" : item.connected ? "connected" : "";
      addOpt(item.provider, item.model, badge);
    }
  }
  if (verifyCfg?.escalation_provider && verifyCfg?.escalation_model) {
    sel.value = `${verifyCfg.escalation_provider}::${verifyCfg.escalation_model}`;
  } else {
    sel.value = "";
  }
}

function formatRouteSummary(route) {
  if (!route || !route.chosen_mode) {
    return "Last route: Waiting for Auto mode turn.";
  }
  const pct =
    typeof route.confidence === "number" ? ` · ${Math.round(route.confidence * 100)}%` : "";
  const src = route.source ? ` (${route.source})` : "";
  const reason = route.reason ? ` — ${route.reason}` : "";
  return `Last route: ${String(route.chosen_mode).toUpperCase()}${pct}${src}${reason}`;
}

function updatePipelineExtras() {
  const box = ui["insp-orch-extras"];
  if (!box) return;
  const parts = [];
  if (lastAutoRoute?.chosen_mode && activeOrchestrator === "auto") {
    const pct =
      typeof lastAutoRoute.confidence === "number"
        ? ` ${Math.round(lastAutoRoute.confidence * 100)}%`
        : "";
    parts.push(`Auto→${lastAutoRoute.chosen_mode}${pct}`);
  }
  const verifyCmd = orchConfigState?.verification?.command;
  if (verifyCmd) {
    parts.push(`Check: ${verifyCmd}`);
  }
  const cliWorker = orchConfigState?.external_cli_worker;
  if (cliWorker) {
    parts.push(`Worker: ${cliWorker}`);
  }
  if (parts.length === 0) {
    box.hidden = true;
    box.textContent = "";
  } else {
    box.hidden = false;
    box.textContent = safe(parts.join(" · "));
  }
}

function renderOrchestratorConfig(data) {
  if (!data) return;
  orchConfigState = data;
  if (data.last_route) lastAutoRoute = data.last_route;

  const pill = ui["decider-status-pill"];
  if (pill) {
    const reachable = Boolean(data.decider?.reachable);
    pill.textContent = reachable ? "Strands Decider live" : "Heuristic fallback";
    pill.className = reachable ? "provider-badge connected" : "provider-badge";
  }
  if (ui["decider-url-input"]) {
    ui["decider-url-input"].value = data.decider?.url || "http://127.0.0.1:8000/v1/systemone";
  }
  const thr = Number(data.decider?.threshold ?? 0.75);
  if (ui["decider-threshold-input"]) {
    ui["decider-threshold-input"].value = thr.toFixed(2);
  }
  if (ui["decider-threshold-value"]) {
    ui["decider-threshold-value"].textContent = `${Math.round(thr * 100)}%`;
  }
  if (ui["last-route-summary"]) {
    ui["last-route-summary"].textContent = safe(formatRouteSummary(data.last_route || lastAutoRoute));
  }

  const v = data.verification || {};
  if (ui["verify-cmd-input"]) {
    ui["verify-cmd-input"].value = v.command || "";
  }
  if (ui["verify-retries-select"]) {
    ui["verify-retries-select"].value = String(v.max_retries || 2);
  }
  if (ui["verify-sandbox-toggle"]) {
    ui["verify-sandbox-toggle"].checked = Boolean(v.use_sandbox);
  }
  syncEscalationSelect(providersState?.models || [], v);

  const cliList = ui["cli-workers-list"];
  if (cliList) {
    cliList.replaceChildren();
    for (const worker of Array.isArray(data.cli_workers) ? data.cli_workers : []) {
      const span = document.createElement("span");
      span.className = worker.installed ? "cli-worker-pill installed" : "cli-worker-pill";
      span.textContent = safe(
        worker.installed ? `${worker.name} · Installed` : `${worker.name} · Not found`,
      );
      cliList.append(span);
    }
  }
  if (ui["cli-worker-select"]) {
    ui["cli-worker-select"].value = data.external_cli_worker || "";
  }
  updatePipelineExtras();
}

async function loadOrchestratorConfig() {
  try {
    const res = await fetch("/api/orchestrator/config", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    const data = await res.json();
    renderOrchestratorConfig(data);
  } catch {
    // Non-fatal UI refresh failure.
  }
}

async function saveOrchestratorConfig() {
  const escRaw = ui["escalation-model-select"]?.value || "";
  const [escalation_provider, escalation_model] = escRaw.includes("::")
    ? escRaw.split("::")
    : [null, null];
  const payload = {
    decider_url: ui["decider-url-input"]?.value?.trim() || null,
    decider_threshold: Number(ui["decider-threshold-input"]?.value ?? 0.75),
    verify_command: ui["verify-cmd-input"]?.value?.trim() || null,
    verify_max_retries: Number(ui["verify-retries-select"]?.value ?? 2),
    verify_in_sandbox: Boolean(ui["verify-sandbox-toggle"]?.checked),
    escalation_provider,
    escalation_model,
    external_cli_worker: ui["cli-worker-select"]?.value || null,
  };
  try {
    setOrchConfigFeedback("Saving orchestration settings...");
    const res = await fetch("/api/orchestrator/config", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(payload),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setOrchConfigFeedback(data.message || `Could not save config (${res.status}).`, "error");
      return;
    }
    renderOrchestratorConfig(data);
    setOrchConfigFeedback("Orchestration settings saved and active.", "ok");
  } catch {
    setOrchConfigFeedback("Network error while saving orchestration settings.", "error");
  } finally {
    pendingAction = null;
  }
}

async function routePromptIfAuto(promptText) {
  try {
    const res = await fetch("/api/orchestrator/route", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ prompt: promptText }),
    });
    if (!res.ok) return;
    const route = await res.json();
    lastAutoRoute = route;
    if (ui["last-route-summary"]) {
      ui["last-route-summary"].textContent = safe(formatRouteSummary(route));
    }
    updatePipelineExtras();
  } catch {
    // Fail-open routing: send the task directly even if route preview fails.
  }
}

ui["decider-threshold-input"]?.addEventListener("input", () => {
  const val = Number(ui["decider-threshold-input"].value ?? 0.75);
  if (ui["decider-threshold-value"]) {
    ui["decider-threshold-value"].textContent = `${Math.round(val * 100)}%`;
  }
});

document.getElementById("verify-presets")?.addEventListener("click", (event) => {
  const btn = event.target?.closest?.("button[data-verify-cmd]");
  if (!btn || !ui["verify-cmd-input"]) return;
  ui["verify-cmd-input"].value = btn.dataset.verifyCmd ?? "";
});

ui["orch-config-save"]?.addEventListener("click", () => {
  pendingAction = saveOrchestratorConfig();
});

function setBanner(box, msg, tone = "") {
  if (!box) return;
  if (!msg) {
    box.hidden = true;
    box.textContent = "";
    box.className = "models-banner";
    return;
  }
  box.hidden = false;
  box.textContent = safe(msg);
  box.className = tone ? `models-banner ${tone}` : "models-banner";
}
