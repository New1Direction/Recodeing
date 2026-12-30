
function renderCliToolAndModeButtons() {
  ui["cli-tool-pills"]?.querySelectorAll("[data-cli-tool]").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.cliTool === selectedCliTool);
  });
  ui["cli-mode-pills"]?.querySelectorAll("[data-cli-mode]").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.cliMode === selectedCliMode);
  });
  if (ui["cli-run-btn"]) {
    ui["cli-run-btn"].textContent = selectedCliMode !== "interactive" ? "Run" : cliRunning ? "Send" : "Start";
  }
  if (ui["cli-input"]) {
    ui["cli-input"].placeholder = selectedCliMode === "interactive" ? "What to type in its terminal" : "What should it do?";
  }
}

function renderCliState(data) {
  if (!data || typeof data !== "object") return;
  cliRunning = Boolean(data.running);
  if (ui["cli-status-pill"]) {
    ui["cli-status-pill"].textContent = cliRunning
      ? "Running"
      : data.exit_code === 0
        ? "Finished"
        : data.exit_code !== null && data.exit_code !== undefined
          ? `Ended with status ${data.exit_code}`
          : "Not running";
  }
  if (ui["cli-cwd-label"] && data.project) {
    ui["cli-cwd-label"].textContent = safe(data.project);
  }
  if (ui["cli-perm-badge"] && data.gate_mode) {
    ui["cli-perm-badge"].textContent = `Permissions: ${permissionModeLabel(data.gate_mode)}`;
  }
  if (Array.isArray(data.tools) && ui["cli-detected-hint"]) {
    const missing = data.tools.filter((tool) => !tool.installed).map((tool) => safe(tool.label));
    ui["cli-detected-hint"].textContent = missing.length > 0 ? `Not on this computer: ${missing.join(", ")}` : "";
  }
  if (ui["cli-stop-btn"]) ui["cli-stop-btn"].disabled = !cliRunning;
  if (ui["cli-ctrlc-btn"]) {
    ui["cli-ctrlc-btn"].disabled = !cliRunning || data.mode !== "interactive";
  }
  renderCliToolAndModeButtons();

  if (Array.isArray(data.lines) && data.lines.length > 0 && ui["cli-console"]) {
    const rendered = data.lines
      .map((l) => safe(l.text || ""))
      .join("\n");
    cliLastOutputText = rendered;
    ui["cli-console"].textContent = rendered;
    ui["cli-console"].scrollTop = ui["cli-console"].scrollHeight;
  }

  if (cliRunning && !cliPollTimer) {
    cliPollTimer = setInterval(() => {
      void loadCliStatus();
    }, 650);
  } else if (!cliRunning && cliPollTimer) {
    clearInterval(cliPollTimer);
    cliPollTimer = null;
  }
}

async function loadCliStatus() {
  try {
    const res = await fetch("/api/cli/status", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    const data = await res.json();
    renderCliState(data);
  } catch {
    // Non-fatal in offline/unavailable state.
  }
}

async function runCliCommand(tool, mode, prompt) {
  setBanner(ui["cli-feedback"], "");
  try {
    const res = await fetch("/api/cli/run", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ tool, mode, prompt }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["cli-feedback"], safe(data.message || data.error || "It did not start."), "error");
      return;
    }
    if (ui["cli-input"]) ui["cli-input"].value = "";
    renderCliState(data);
  } catch {
    setBanner(ui["cli-feedback"], "The dashboard did not answer, so nothing was started.", "error");
  }
}

async function sendCliInput(input, signal = null) {
  try {
    const res = await fetch("/api/cli/input", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ data: input, signal }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["cli-feedback"], safe(data.message || data.error || "It was not sent."), "error");
      return;
    }
    if (!signal && ui["cli-input"]) ui["cli-input"].value = "";
    renderCliState(data);
  } catch {
    setBanner(ui["cli-feedback"], "The dashboard did not answer, so nothing was sent.", "error");
  }
}

async function stopCliProcess() {
  try {
    const res = await fetch("/api/cli/stop", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
    });
    if (!res.ok) return;
    const data = await res.json();
    renderCliState(data);
  } catch {
    // Non-fatal.
  }
}

async function clearCliConsole() {
  cliLastOutputText = "";
  if (ui["cli-console"]) {
    ui["cli-console"].textContent = "";
  }
  try {
    await fetch("/api/cli/clear", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
    });
  } catch {
    // Non-fatal.
  }
}

ui["perm-trigger"]?.addEventListener("click", (event) => {
  event.stopPropagation();
  if (ui["perm-popover"]?.hidden) openPermPopover();
  else closePermPopover();
});
ui["perm-close"]?.addEventListener("click", closePermPopover);
ui["perm-options"]?.querySelectorAll(".perm-option").forEach((btn) => {
  btn.addEventListener("click", () => {
    const gate = btn.dataset.gate;
    if (!gate) return;
    void setPermissionMode(gate, false);
  });
});
ui["perm-full-confirm-btn"]?.addEventListener("click", () => {
  void setPermissionMode("free", true);
});
ui["perm-full-cancel-btn"]?.addEventListener("click", () => {
  if (ui["perm-full-confirm"]) ui["perm-full-confirm"].hidden = true;
});
ui["perm-ultraspeed"]?.addEventListener("change", (ev) => {
  void updatePermissionFlags({ ultraspeed: Boolean(ev.target.checked) });
});
ui["composer-unplugged"]?.addEventListener("click", (event) => {
  event.stopPropagation();
  ui["perm-trigger"]?.click();
});
ui["perm-unplugged"]?.addEventListener("change", (ev) => {
  void updatePermissionFlags({ unplugged: Boolean(ev.target.checked) });
});
ui["perm-network"]?.addEventListener("change", (ev) => {
  void updatePermissionFlags({ network: ev.target.checked ? "folder_on" : "folder_off" });
});
ui["perm-no-push"]?.addEventListener("change", (ev) => {
  void updatePermissionFlags({ no_push: Boolean(ev.target.checked) });
});

ui["vault-trigger"]?.addEventListener("click", (event) => {
  event.stopPropagation();
  if (ui["vault-popover"]?.hidden) openVaultPopover();
  else closeVaultPopover();
});
ui["vault-close"]?.addEventListener("click", closeVaultPopover);
[
  "vault-enabled",
  "vault-cadence",
  "vault-license",
  "vault-anon-paths",
  "vault-scrub-pii",
  "vault-only-new",
].forEach((id) => {
  ui[id]?.addEventListener("change", () => {
    void saveTraceVaultConfig();
  });
});
ui["vault-export-now"]?.addEventListener("click", () => {
  void exportTraceVault(null);
});
ui["vault-export-all"]?.addEventListener("click", () => {
  void exportTraceVault(false);
});
ui["vault-sync-memory"]?.addEventListener("click", () => {
  void syncMemoryIndex();
});
ui["vault-open-memory"]?.addEventListener("click", (event) => {
  event.stopPropagation();
  openMemoryPopover("");
});
ui["memory-close"]?.addEventListener("click", closeMemoryPopover);
ui["memory-search-form"]?.addEventListener("submit", (event) => {
  event.preventDefault();
  void runMemorySearch();
});
ui["main-chat-resume-btn"]?.addEventListener("click", () => {
  if (latestMainTakeId) {
    void resumeTake(latestMainTakeId);
  }
});
ui["main-chat-auto-toggle"]?.addEventListener("change", (ev) => {
  try {
    window.localStorage?.setItem("recode.autoMainChat", ev.target.checked ? "1" : "0");
  } catch {
    // Ignore storage errors.
  }
});

ui["cli-tool-pills"]?.querySelectorAll("[data-cli-tool]").forEach((btn) => {
  btn.addEventListener("click", () => {
    selectedCliTool = btn.dataset.cliTool || "claude";
    renderCliToolAndModeButtons();
  });
});
ui["cli-mode-pills"]?.querySelectorAll("[data-cli-mode]").forEach((btn) => {
  btn.addEventListener("click", () => {
    selectedCliMode = btn.dataset.cliMode || "turn";
    renderCliToolAndModeButtons();
  });
});
ui["cli-form"]?.addEventListener("submit", (event) => {
  event.preventDefault();
  const value = ui["cli-input"]?.value || "";
  if (cliRunning && selectedCliMode === "interactive") {
    void sendCliInput(value, null);
  } else {
    void runCliCommand(selectedCliTool, selectedCliMode, value);
  }
});
ui["cli-stop-btn"]?.addEventListener("click", () => void stopCliProcess());
ui["cli-ctrlc-btn"]?.addEventListener("click", () => void sendCliInput("", "ctrl_c"));
ui["cli-clear-btn"]?.addEventListener("click", () => void clearCliConsole());
ui["cli-send-thread-btn"]?.addEventListener("click", () => {
  const snippet = (cliLastOutputText || ui["cli-console"]?.textContent || "").trim();
  if (!snippet) return;
  const bounded = snippet.length > 6000 ? snippet.slice(-6000) : snippet;
  ui.prompt.value = `This is what ${{ claude: "Claude Code", codex: "Codex", pi: "Pi" }[selectedCliTool] || selectedCliTool} said:\n\`\`\`\n${bounded}\n\`\`\`\n`;
  switchView("session");
  ui.prompt.focus();
});

function switchFieldDrawer(tab) {
  const mapping = {
    webmcp: [ui["field-tab-webmcp"], ui["field-panel-webmcp"]],
    inspect: [ui["field-tab-inspect"], ui["field-panel-inspect"]],
    memory: [ui["field-tab-memory"], ui["field-panel-memory"]],
    routines: [ui["field-tab-routines"], ui["field-panel-routines"]],
  };
  for (const [k, [btn, panel]] of Object.entries(mapping)) {
    const activeTab = k === tab;
    if (btn) {
      btn.classList.toggle("active", activeTab);
      btn.setAttribute("aria-selected", activeTab ? "true" : "false");
    }
    if (panel) panel.hidden = !activeTab;
  }
}
