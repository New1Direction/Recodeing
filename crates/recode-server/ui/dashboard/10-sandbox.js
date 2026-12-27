
function setSandboxBanner(text, isError = false) {
  const banner = ui["sandbox-banner"];
  if (!banner) return;
  if (!text) {
    banner.hidden = true;
    banner.textContent = "";
    banner.classList.remove("error");
    return;
  }
  banner.hidden = false;
  banner.classList.toggle("error", Boolean(isError));
  banner.textContent = safe(text);
}

const sandboxCmdHistory = [];
let sandboxHistoryCursor = -1;

function createAnsiFragment(text) {
  const frag = document.createDocumentFragment();
  const sgrRe = /\x1b\[([0-9;]*)m/g;
  let last = 0;
  let classes = [];
  let m;
  const emit = (chunk) => {
    if (!chunk) return;
    if (classes.length === 0) {
      frag.append(document.createTextNode(chunk));
    } else {
      const sp = document.createElement("span");
      sp.className = classes.join(" ");
      sp.textContent = chunk;
      frag.append(sp);
    }
  };
  while ((m = sgrRe.exec(text)) !== null) {
    emit(text.slice(last, m.index));
    last = sgrRe.lastIndex;
    const codes = (m[1] || "0").split(";").map((x) => Number(x || 0));
    for (const c of codes) {
      if (c === 0) {
        classes = [];
      } else if (c === 1) {
        if (!classes.includes("ansi-bold")) classes.push("ansi-bold");
      } else if (c === 2) {
        if (!classes.includes("ansi-dim")) classes.push("ansi-dim");
      } else if ((c >= 30 && c <= 37) || (c >= 90 && c <= 97)) {
        classes = classes.filter((cl) => !/^ansi-\d+$/.test(cl));
        classes.push(`ansi-${c}`);
      } else if (c === 39) {
        classes = classes.filter((cl) => !/^ansi-\d+$/.test(cl));
      }
    }
  }
  emit(text.slice(last));
  return frag;
}

function appendSandboxOutput(text) {
  const out = ui["sandbox-output"];
  if (!out) return;
  const raw = String(text || "").replace(/\r\n/g, "\n").replace(/\x1b\[[0-9;?]*[A-Za-ln-z]/g, "");
  if (!raw.trim()) return;
  if (out.dataset.touched !== "1") {
    out.replaceChildren();
    out.dataset.touched = "1";
  } else {
    out.append(document.createTextNode("\n"));
  }
  out.append(createAnsiFragment(raw.replace(/\n+$/, "")));
  out.scrollTop = out.scrollHeight;
}

function clearSandboxOutput() {
  const out = ui["sandbox-output"];
  if (!out) return;
  out.textContent = "";
  out.dataset.touched = "1";
}

function renderSandboxControls(activeInfo) {
  const pill = ui["sandbox-status-pill"];
  if (pill) {
    if (sandboxBusy) {
      pill.textContent = "Working…";
    } else if (sandboxRunning && activeInfo) {
      pill.textContent = `Running · ${safe(activeInfo.preset_name || activeInfo.preset_id)}`;
    } else {
      pill.textContent = "Off";
    }
  }
  if (ui["sandbox-start-btn"]) {
    ui["sandbox-start-btn"].hidden = sandboxRunning;
    ui["sandbox-start-btn"].disabled = sandboxBusy;
  }
  if (ui["sandbox-reset-btn"]) {
    ui["sandbox-reset-btn"].hidden = !sandboxRunning;
    ui["sandbox-reset-btn"].disabled = sandboxBusy;
  }
  if (ui["sandbox-stop-btn"]) {
    ui["sandbox-stop-btn"].hidden = !sandboxRunning;
    ui["sandbox-stop-btn"].disabled = sandboxBusy;
  }
  if (ui["sandbox-cmd-input"]) {
    ui["sandbox-cmd-input"].disabled = !sandboxRunning || sandboxBusy;
  }
  if (ui["sandbox-run-btn"]) {
    ui["sandbox-run-btn"].disabled = !sandboxRunning || sandboxBusy;
  }
}

function renderSandboxPresets() {
  const host = ui["sandbox-presets"];
  if (!host) return;
  host.replaceChildren();
  for (const preset of sandboxPresets) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = `sandbox-preset-card${preset.id === selectedSandboxPreset ? " active" : ""}`;
    btn.dataset.sandboxId = preset.id;

    const head = document.createElement("div");
    head.className = "sandbox-preset-head";
    const title = document.createElement("strong");
    title.textContent = safe(preset.name);
    const badge = document.createElement("span");
    badge.className = "sandbox-preset-badge";
    const distroLabel =
      preset.distro === "debian" ? "Debian" : preset.distro === "none" ? "Base" : "Alpine";
    badge.textContent = `${distroLabel} · ${Number(preset.mem_mb || 256)}M`;
    head.append(title, badge);

    const desc = document.createElement("p");
    desc.textContent = safe(preset.description || "");
    btn.append(head, desc);
    // A project preset's network and setup commands wait until its file is trusted.
    if (typeof preset.held_back === "string" && preset.held_back) {
      const held = document.createElement("p");
      held.textContent = safe(preset.held_back);
      btn.append(held);
    }

    btn.addEventListener("click", () => {
      selectedSandboxPreset = preset.id;
      if (ui["sandbox-net-toggle"]) {
        ui["sandbox-net-toggle"].checked = Boolean(preset.network);
      }
      renderSandboxPresets();
    });
    host.append(btn);
  }
}

async function loadSandboxStatus() {
  try {
    const res = await fetch("/api/sandbox", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    const data = await res.json();
    sandboxPresets = Array.isArray(data.presets) ? data.presets : [];
    if (window.RecodeBrowserOS?.isStandalone?.() && selectedSandboxPreset === "quick" && !data.active) {
      selectedSandboxPreset = sandboxPresets[0]?.id || "unkernel-base";
    }
    if (!sandboxPresets.some((p) => p.id === selectedSandboxPreset) && sandboxPresets[0]) {
      selectedSandboxPreset = sandboxPresets[0].id;
    }
    sandboxRunning = data.status === "running";
    activeSandboxInfo = data.active || null;
    if (data.active?.preset_id) {
      selectedSandboxPreset = data.active.preset_id;
    }
    // Project presets that were refused or held back are said, not dropped quietly.
    const notices = Array.isArray(data.notices) ? data.notices.map((n) => safe(n)).filter(Boolean) : [];
    if (!data.node_ready && data.node_hint) {
      setSandboxBanner([data.node_hint, ...notices].join(" "), false);
    } else if (sandboxRunning) {
      setSandboxBanner("", false);
    } else if (notices.length) {
      setSandboxBanner(notices.join(" "), false);
    }
    renderSandboxPresets();
    renderSandboxControls(activeSandboxInfo);
  } catch {
    // Non-fatal.
  }
}

async function startSandbox() {
  if (sandboxBusy) return false;
  sandboxBusy = true;
  setSandboxBanner(
    "Starting clean Linux sandbox… (first run downloads and caches runtime images once)",
    false,
  );
  renderSandboxControls(null);
  try {
    const net = Boolean(ui["sandbox-net-toggle"]?.checked);
    const distroUrl = safe(ui["sandbox-distro-url"]?.value || "").trim();
    const wispUrl = safe(ui["sandbox-wisp-url"]?.value || "").trim();
    try {
      if (distroUrl) window.localStorage?.setItem("recode.unkernel.distroUrl", distroUrl);
      else window.localStorage?.removeItem("recode.unkernel.distroUrl");
      if (wispUrl) window.localStorage?.setItem("recode.unkernel.wispUrl", wispUrl);
      else window.localStorage?.removeItem("recode.unkernel.wispUrl");
    } catch {
      // Ignore storage errors.
    }
    const res = await fetch("/api/sandbox/start", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({
        preset: selectedSandboxPreset,
        network: net,
        distro_url: distroUrl || null,
        wisp_url: wispUrl || null,
      }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      sandboxRunning = false;
      setSandboxBanner(data.message || "Could not start sandbox.", true);
      return false;
    }
    sandboxRunning = true;
    activeSandboxInfo = data.active || { preset_id: selectedSandboxPreset };
    setSandboxBanner("", false);
    const info = activeSandboxInfo;
    appendSandboxOutput(
      `[ready: ${safe(info.preset_name || selectedSandboxPreset)} in ${Number(info.boot_ms || 0)}ms · ${Number(info.staged_files || 0)} project files copied to /work]`,
    );
    if (typeof data.notice === "string" && data.notice) {
      appendSandboxOutput(`[note: ${safe(data.notice)}]`);
    }
    renderSandboxControls(info);
    ui["sandbox-cmd-input"]?.focus();
    return true;
  } catch (err) {
    setSandboxBanner(safe(err?.message || "Could not start sandbox."), true);
    return false;
  } finally {
    sandboxBusy = false;
    renderSandboxControls(sandboxRunning ? activeSandboxInfo : null);
  }
}

async function stopSandbox() {
  if (sandboxBusy) return;
  sandboxBusy = true;
  renderSandboxControls(null);
  try {
    await fetch("/api/sandbox/stop", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
    });
    sandboxRunning = false;
    activeSandboxInfo = null;
    setSandboxBanner("", false);
    appendSandboxOutput("[sandbox stopped]");
  } finally {
    sandboxBusy = false;
    renderSandboxControls(null);
  }
}

async function runSandboxCommand(command) {
  const cmd = String(command || "").trim();
  if (!cmd || sandboxBusy) return;
  if (!sandboxRunning) {
    const ok = await startSandbox();
    if (!ok) return;
  }
  sandboxBusy = true;
  renderSandboxControls(activeSandboxInfo);
  appendSandboxOutput(`$ ${cmd}`);
  try {
    const res = await fetch("/api/sandbox/exec", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ command: cmd }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      appendSandboxOutput(`[error: ${safe(data.message || "Command failed")}]`);
      return;
    }
    if (data.stdout) appendSandboxOutput(data.stdout);
    if (data.stderr) appendSandboxOutput(data.stderr);
    if (Number(data.exit_code) !== 0) {
      appendSandboxOutput(`[exit ${Number(data.exit_code)}]`);
    }
  } catch (err) {
    appendSandboxOutput(`[error: ${safe(err?.message || "Request failed")}]`);
  } finally {
    sandboxBusy = false;
    renderSandboxControls(activeSandboxInfo);
    ui["sandbox-cmd-input"]?.focus();
  }
}

ui["sandbox-start-btn"]?.addEventListener("click", () => void startSandbox());
ui["sandbox-reset-btn"]?.addEventListener("click", () => void startSandbox());
ui["sandbox-stop-btn"]?.addEventListener("click", () => void stopSandbox());
ui["sandbox-clear-btn"]?.addEventListener("click", () => clearSandboxOutput());
ui["sandbox-cmd-input"]?.addEventListener("keydown", (event) => {
  const input = ui["sandbox-cmd-input"];
  if (!input) return;
  if (event.key === "ArrowUp") {
    if (sandboxCmdHistory.length === 0) return;
    event.preventDefault();
    if (sandboxHistoryCursor < sandboxCmdHistory.length - 1) sandboxHistoryCursor += 1;
    input.value = sandboxCmdHistory[sandboxCmdHistory.length - 1 - sandboxHistoryCursor] || "";
  } else if (event.key === "ArrowDown") {
    if (sandboxCmdHistory.length === 0) return;
    event.preventDefault();
    if (sandboxHistoryCursor > 0) {
      sandboxHistoryCursor -= 1;
      input.value = sandboxCmdHistory[sandboxCmdHistory.length - 1 - sandboxHistoryCursor] || "";
    } else {
      sandboxHistoryCursor = -1;
      input.value = "";
    }
  } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "l") {
    event.preventDefault();
    clearSandboxOutput();
  } else if (event.ctrlKey && event.key.toLowerCase() === "c") {
    event.preventDefault();
    appendSandboxOutput("^C");
    input.value = "";
    sandboxHistoryCursor = -1;
  }
});
ui["sandbox-cmd-form"]?.addEventListener("submit", (event) => {
  event.preventDefault();
  const input = ui["sandbox-cmd-input"];
  if (!input) return;
  const cmd = input.value;
  if (cmd.trim() && sandboxCmdHistory[sandboxCmdHistory.length - 1] !== cmd.trim()) {
    sandboxCmdHistory.push(cmd.trim());
    if (sandboxCmdHistory.length > 50) sandboxCmdHistory.shift();
  }
  sandboxHistoryCursor = -1;
  input.value = "";
  void runSandboxCommand(cmd);
});
ui["sandbox-quick-cmds"]?.addEventListener("click", (event) => {
  const btn = event.target?.closest?.(".sandbox-quick-btn");
  if (!btn || !btn.dataset.sbCmd) return;
  void runSandboxCommand(btn.dataset.sbCmd);
});
