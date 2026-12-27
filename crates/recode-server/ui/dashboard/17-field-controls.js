
ui["field-start-btn"]?.addEventListener("click", () => {
  void startFieldBrowser(ui["field-url-input"]?.value || "");
});
ui["field-stop-btn"]?.addEventListener("click", () => void stopFieldBrowser());
ui["field-back-btn"]?.addEventListener("click", () => void performFieldAction({ action: "back" }));
ui["field-fwd-btn"]?.addEventListener("click", () => void performFieldAction({ action: "forward" }));
ui["field-reload-btn"]?.addEventListener("click", () => void performFieldAction({ action: "reload" }));
ui["field-url-form"]?.addEventListener("submit", (event) => {
  event.preventDefault();
  void navigateField(ui["field-url-input"]?.value || "");
});
ui["field-takeover-btn"]?.addEventListener("click", () => {
  const mode = fieldState?.control_mode === "takeover" ? "release" : "takeover";
  void performFieldAction({ action: mode });
});
ui["field-pause-btn"]?.addEventListener("click", () => {
  const mode =
    fieldState?.control_mode === "paused" || fieldState?.control_mode === "needs_human"
      ? "resume"
      : "pause";
  void performFieldAction({ action: mode });
});
ui["field-blocker-takeover-btn"]?.addEventListener("click", () => {
  void performFieldAction({ action: "takeover" });
});
ui["field-blocker-resume-btn"]?.addEventListener("click", () => {
  void performFieldAction({ action: "resume" });
});
ui["field-new-tab-btn"]?.addEventListener("click", () => {
  void manageFieldTabs({ action: "new", url: "" });
});
ui["field-key-enter"]?.addEventListener("click", () => {
  void performFieldAction({ action: "press", key: "Enter" });
});
ui["field-key-esc"]?.addEventListener("click", () => {
  void performFieldAction({ action: "press", key: "Escape" });
});
ui["field-key-tab"]?.addEventListener("click", () => {
  void performFieldAction({ action: "press", key: "Tab" });
});
ui["field-scroll-up"]?.addEventListener("click", () => {
  void performFieldAction({ action: "scroll", direction: "up" });
});
ui["field-scroll-down"]?.addEventListener("click", () => {
  void performFieldAction({ action: "scroll", direction: "down" });
});
ui["field-extract-btn"]?.addEventListener("click", async () => {
  await performFieldAction({ action: "extract" });
  switchFieldDrawer("inspect");
});
ui["field-diag-clear"]?.addEventListener("click", () => {
  void performFieldAction({ action: "clear_diagnostics" });
});
ui["field-elements-filter"]?.addEventListener("input", () => renderFieldElements());
ui["field-extract-send-btn"]?.addEventListener("click", () => {
  if (!fieldState?.extract) return;
  const ex = fieldState.extract;
  const lines = [
    `Extracted page context from Field (${safe(ex.url || fieldState.url || "")} — "${safe(ex.title || "")}"):`,
    Array.isArray(ex.headings) && ex.headings.length
      ? `Headings: ${ex.headings.slice(0, 10).map((h) => safe(h.text)).join(" | ")}`
      : "",
    Array.isArray(ex.links) && ex.links.length
      ? `Top links:\n${ex.links.slice(0, 12).map((l) => `- ${safe(l.text)}: ${safe(l.href)}`).join("\n")}`
      : "",
    ex.text ? `\nContent:\n${safe(ex.text).slice(0, 4000)}` : "",
  ].filter(Boolean);
  ui.prompt.value = `${lines.join("\n")}\n\n${ui.prompt.value || ""}`;
  switchView("session");
  ui.prompt.focus();
});
ui["field-send-thread-btn"]?.addEventListener("click", () => {
  if (!fieldState) return;
  const h = Array.isArray(fieldState.headings) && fieldState.headings.length
    ? `\nHeadings: ${fieldState.headings.slice(0, 8).map((x) => safe(x)).join(" | ")}`
    : "";
  const diag =
    (fieldState.console_errors?.length || 0) + (fieldState.network_errors?.length || 0);
  const diagNote = diag > 0 ? `\nDiagnostics: ${diag} console/network issue(s)` : "";
  const ctx = `Context from Field (${safe(fieldState.url || "")} — "${safe(fieldState.title || "")}"):${h}${diagNote}\n${safe(fieldState.excerpt || "").slice(0, 3000)}\n\n`;
  ui.prompt.value = ctx + (ui.prompt.value || "");
  switchView("session");
  ui.prompt.focus();
});
ui["field-viewport"]?.addEventListener("click", (event) => {
  if (!fieldState?.running) return;
  const rect = ui["field-viewport"].getBoundingClientRect();
  if (!rect.width || !rect.height) return;
  const x = Math.round(((event.clientX - rect.left) / rect.width) * 1280);
  const y = Math.round(((event.clientY - rect.top) / rect.height) * 800);
  void performFieldAction({ action: "click", x, y });
});
let fieldWheelCooldown = 0;
ui["field-viewport"]?.addEventListener(
  "wheel",
  (event) => {
    if (!fieldState?.running) return;
    const now = Date.now();
    if (now - fieldWheelCooldown < 240) return;
    fieldWheelCooldown = now;
    void performFieldAction({ action: "scroll", delta_y: event.deltaY || 240 });
  },
  { passive: true },
);
ui["field-type-form"]?.addEventListener("submit", (event) => {
  event.preventDefault();
  const text = ui["field-type-input"]?.value || "";
  if (ui["field-type-input"]) ui["field-type-input"].value = "";
  void performFieldAction({ action: "type", text, press_enter: true });
});
ui["field-origin-policy-pills"]?.querySelectorAll("[data-origin-policy]").forEach((btn) => {
  btn.addEventListener("click", async () => {
    const policy = btn.dataset.originPolicy;
    if (!policy) return;
    const res = await fetch("/api/field/policy", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ origin: fieldState?.origin || "", policy }),
    });
    if (res.ok) {
      renderFieldState(await res.json());
    } else {
      const err = await res.json().catch(() => ({}));
      setBanner(ui["field-feedback"], safe(err.error || "Could not update policy."), "error");
    }
  });
});

ui["field-tab-webmcp"]?.addEventListener("click", () => switchFieldDrawer("webmcp"));
ui["field-tab-inspect"]?.addEventListener("click", () => switchFieldDrawer("inspect"));
ui["field-tab-memory"]?.addEventListener("click", () => switchFieldDrawer("memory"));
ui["field-tab-routines"]?.addEventListener("click", () => switchFieldDrawer("routines"));
ui["field-webmcp-refresh"]?.addEventListener("click", () => void scanFieldWebMcp());
ui["field-approval-confirm"]?.addEventListener("click", () => {
  if (!fieldPendingWebMcpCall) return;
  void invokeFieldWebMcp(fieldPendingWebMcpCall.tool, fieldPendingWebMcpCall.args, true);
});
ui["field-approval-cancel"]?.addEventListener("click", () => {
  fieldPendingWebMcpCall = null;
  if (ui["field-approval-banner"]) ui["field-approval-banner"].hidden = true;
});
ui["field-memory-save-btn"]?.addEventListener("click", () => {
  void saveFieldMemory(ui["field-memory-text"]?.value || "", false);
});
ui["field-memory-capture-btn"]?.addEventListener("click", () => {
  const note = fieldState?.url
    ? `- Visited ${safe(fieldState.url)} (${safe(fieldState.title || "")})`
    : "- Captured session note";
  void saveFieldMemory(note, true);
});
ui["field-routine-form"]?.addEventListener("submit", async (event) => {
  event.preventDefault();
  const name = ui["field-routine-name"]?.value?.trim() || "";
  const url = fieldState?.url && fieldState.url !== "about:blank"
    ? fieldState.url
    : window.RecodeField?.normalizeUrl(ui["field-url-input"]?.value || "");
  if (!name || !url) {
    setBanner(ui["field-feedback"], "Enter a routine name and visit an http(s) URL first.", "error");
    return;
  }
  const candidate = window.RecodeField?.validateRoutine({
    name,
    description: `Open ${url}`,
    steps: [{ action: "navigate", target: url }],
  });
  if (!candidate) {
    setBanner(ui["field-feedback"], "Invalid routine schema.", "error");
    return;
  }
  const res = await fetch("/api/field/routines", {
    method: "POST",
    credentials: "same-origin",
    headers: apiHeaders(true),
    body: JSON.stringify(candidate),
  });
  const data = await res.json().catch(() => ({}));
  if (res.ok) {
    if (ui["field-routine-name"]) ui["field-routine-name"].value = "";
    renderFieldRoutines(data.routines || []);
    setBanner(ui["field-feedback"], `Saved routine "${safe(name)}".`, "ok");
  } else {
    setBanner(ui["field-feedback"], safe(data.message || data.error || "Could not save routine."), "error");
  }
});

window.RecodeWebMCP?.registerDashboardTools({
  sendTask: (prompt) => {
    ui.prompt.value = safe(prompt);
    switchView("session");
    ui.composer.requestSubmit();
    return { queued: true };
  },
  setPermissionMode: (mode) => setPermissionMode(mode, mode === "free"),
  openCli: (tool, prompt = "") => {
    selectedCliTool = tool === "codex" || tool === "pi" ? tool : "claude";
    switchView("cli");
    renderCliToolAndModeButtons();
    if (prompt) return runCliCommand(selectedCliTool, "turn", prompt);
    return { opened: selectedCliTool };
  },
  fieldNavigate: (url) => {
    switchView("field");
    return navigateField(url);
  },
  fieldAction: (payload) => {
    switchView("field");
    return performFieldAction(payload);
  },
  fieldExtract: () => {
    switchView("field");
    return performFieldAction({ action: "extract" });
  },
  switchTheme: (themeId) => {
    const chosen = loadedThemes.find((t) => t.id === themeId);
    if (!chosen) return { ok: false };
    activeThemeId = chosen.id;
    applyTheme(chosen, null);
    void persistThemeSelection(chosen.id, null);
    return { ok: true, theme: chosen.id };
  },
  reviewChanges: () => {
    openChangesModal();
    return { opened: true };
  },
});
