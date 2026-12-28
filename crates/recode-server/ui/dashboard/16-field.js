
function renderDashboardWebMcpTools() {
  const box = ui["field-dashboard-tools-list"];
  if (!box) return;
  box.replaceChildren();
  const tools = window.RecodeWebMCP?.listDashboardTools() || [];
  if (tools.length === 0) {
    const empty = document.createElement("p");
    empty.className = "mods-empty";
    empty.textContent = "Dashboard WebMCP registry initializing…";
    box.append(empty);
    return;
  }
  for (const tool of tools) {
    const card = document.createElement("div");
    card.className = "webmcp-tool-card";
    const head = document.createElement("div");
    head.className = "webmcp-tool-head";
    const name = document.createElement("strong");
    name.textContent = safe(tool.name);
    const badge = document.createElement("span");
    badge.className = "theme-swatch-badge";
    badge.textContent = tool.readOnlyHint ? "read" : "action";
    head.append(name, badge);
    const desc = document.createElement("p");
    desc.className = "webmcp-tool-desc";
    desc.textContent = safe(tool.description);
    card.append(head, desc);
    box.append(card);
  }
}

function renderFieldPageWebMcpTools(tools) {
  const box = ui["field-page-tools-list"];
  if (!box) return;
  box.replaceChildren();
  if (!Array.isArray(tools) || tools.length === 0) {
    const empty = document.createElement("p");
    empty.className = "mods-empty";
    empty.textContent = fieldState?.running
      ? "No WebMCP tools declared on this page yet (navigator.modelContext or form[toolname])."
      : "Launch Field and visit any page to discover WebMCP tools.";
    box.append(empty);
    return;
  }
  for (const tool of tools) {
    const card = document.createElement("div");
    card.className = "webmcp-tool-card";

    const head = document.createElement("div");
    head.className = "webmcp-tool-head";
    const name = document.createElement("strong");
    name.textContent = safe(tool.name);
    const badge = document.createElement("span");
    badge.className = "theme-swatch-badge scene";
    badge.textContent = safe(tool.source || "webmcp");
    head.append(name, badge);

    const desc = document.createElement("p");
    desc.className = "webmcp-tool-desc";
    desc.textContent = safe(tool.description || "Schema-described page tool");

    const row = document.createElement("form");
    row.className = "webmcp-tool-invoke";
    const argsInput = document.createElement("input");
    argsInput.type = "text";
    argsInput.value = "{}";
    argsInput.setAttribute("aria-label", `JSON arguments for ${safe(tool.name)}`);
    const callBtn = document.createElement("button");
    callBtn.type = "submit";
    callBtn.className = "button secondary tiny";
    callBtn.textContent = "Invoke";
    row.append(argsInput, callBtn);

    row.addEventListener("submit", (event) => {
      event.preventDefault();
      let parsedArgs = {};
      try {
        parsedArgs = JSON.parse(argsInput.value || "{}");
      } catch {
        setBanner(ui["field-feedback"], "Invalid JSON arguments for WebMCP tool.", "error");
        return;
      }
      void invokeFieldWebMcp(tool.name, parsedArgs, false);
    });

    card.append(head, desc, row);
    box.append(card);
  }
}

function renderFieldTabs(tabs) {
  const bar = ui["field-tabs-list"];
  if (!bar) return;
  bar.replaceChildren();
  if (!Array.isArray(tabs) || tabs.length === 0) {
    const span = document.createElement("span");
    span.className = "theme-pop-hint";
    span.textContent = "No active tabs";
    bar.append(span);
    return;
  }
  for (const tab of tabs) {
    const pill = document.createElement("div");
    pill.className = `field-tab-pill${tab.active ? " active" : ""}`;
    pill.setAttribute("role", "tab");
    pill.setAttribute("aria-selected", tab.active ? "true" : "false");
    const labelBtn = document.createElement("button");
    labelBtn.type = "button";
    labelBtn.className = "field-tab-select";
    labelBtn.title = safe(tab.url || tab.title || "Tab");
    labelBtn.textContent = safe((tab.title || tab.url || "Tab").slice(0, 26));
    labelBtn.addEventListener("click", () => {
      if (!tab.active) void manageFieldTabs({ action: "switch", target_id: tab.id });
    });
    pill.append(labelBtn);
    if (tabs.length > 1) {
      const closeBtn = document.createElement("button");
      closeBtn.type = "button";
      closeBtn.className = "field-tab-close";
      closeBtn.setAttribute("aria-label", `Close ${safe(tab.title || "tab")}`);
      closeBtn.textContent = "×";
      closeBtn.addEventListener("click", (ev) => {
        ev.stopPropagation();
        void manageFieldTabs({ action: "close", target_id: tab.id });
      });
      pill.append(closeBtn);
    }
    bar.append(pill);
  }
}

function renderFieldBlocker(data) {
  const banner = ui["field-blocker-banner"];
  if (!banner) return;
  const blocker = data?.blocker;
  if (!blocker || typeof blocker !== "object") {
    banner.hidden = true;
    return;
  }
  banner.hidden = false;
  if (ui["field-blocker-title"]) {
    ui["field-blocker-title"].textContent =
      blocker.kind === "human_verification"
        ? "Human verification detected"
        : "Sign-in detected on page";
  }
  if (ui["field-blocker-text"]) {
    ui["field-blocker-text"].textContent = safe(
      blocker.action_hint || blocker.reason || "Use Take Over to handle this directly, then resume.",
    );
  }
}

function renderFieldElements() {
  const box = ui["field-elements-list"];
  if (!box) return;
  const raw = Array.isArray(fieldState?.interactive) ? fieldState.interactive : [];
  if (ui["field-elem-count"]) ui["field-elem-count"].textContent = String(raw.length);
  const q = safe(ui["field-elements-filter"]?.value || "").trim().toLowerCase();
  const list = q
    ? raw.filter((el) =>
        `${el.ref || ""} ${el.tag || ""} ${el.role || ""} ${el.label || ""} ${el.placeholder || ""}`
          .toLowerCase()
          .includes(q),
      )
    : raw;
  box.replaceChildren();
  if (list.length === 0) {
    const empty = document.createElement("p");
    empty.className = "mods-empty";
    empty.textContent = fieldState?.running
      ? "No matching interactive elements on this page."
      : "Open a page to index interactive DOM, Shadow DOM, and iframe elements.";
    box.append(empty);
    return;
  }
  for (const el of list.slice(0, 60)) {
    const card = document.createElement("div");
    card.className = "field-elem-card";
    const head = document.createElement("div");
    head.className = "webmcp-tool-head";
    const refBadge = document.createElement("span");
    refBadge.className = "theme-swatch-badge mono";
    refBadge.textContent = `@${safe(el.ref || "")}`;
    const label = document.createElement("strong");
    label.textContent = safe(el.label || el.tag || "element");
    const meta = document.createElement("span");
    meta.className = "theme-pop-hint mono";
    meta.textContent = safe(el.role || el.tag || "");
    head.append(refBadge, label, meta);

    const acts = document.createElement("div");
    acts.className = "field-elem-actions";
    const clickBtn = document.createElement("button");
    clickBtn.type = "button";
    clickBtn.className = "button secondary tiny";
    clickBtn.textContent = "Click";
    clickBtn.addEventListener("click", () => {
      void performFieldAction({ action: "click_ref", ref: el.ref });
    });
    acts.append(clickBtn);

    const tag = String(el.tag || "").toLowerCase();
    const typeAttr = String(el.type || "").toLowerCase();
    if (
      (tag === "input" && typeAttr !== "submit" && typeAttr !== "button") ||
      tag === "textarea" ||
      tag === "select"
    ) {
      const valInput = document.createElement("input");
      valInput.type = typeAttr === "password" ? "password" : "text";
      valInput.className = "field-inline-input";
      valInput.placeholder = tag === "select" ? "Option value…" : safe(el.placeholder || "Value…");
      if (typeof el.value === "string" && el.value) valInput.value = el.value;
      const fillBtn = document.createElement("button");
      fillBtn.type = "button";
      fillBtn.className = "button primary tiny";
      fillBtn.textContent = tag === "select" ? "Select" : "Fill";
      fillBtn.addEventListener("click", () => {
        void performFieldAction({
          action: tag === "select" ? "select" : "fill",
          ref: el.ref,
          value: valInput.value,
        });
      });
      acts.append(valInput, fillBtn);
    }

    card.append(head, acts);
    box.append(card);
  }
}

function renderFieldDiagnostics(data) {
  const box = ui["field-diagnostics-list"];
  const consoleErrs = Array.isArray(data?.console_errors) ? data.console_errors : [];
  const netErrs = Array.isArray(data?.network_errors) ? data.network_errors : [];
  const dialogs = Array.isArray(data?.dialogs) ? data.dialogs : [];
  const total = consoleErrs.length + netErrs.length + dialogs.length;
  if (ui["field-diag-count"]) ui["field-diag-count"].textContent = String(total);
  if (!box) return;
  box.replaceChildren();
  if (total === 0) {
    const empty = document.createElement("p");
    empty.className = "mods-empty";
    empty.textContent = "No console, network, or dialog events recorded.";
    box.append(empty);
    return;
  }
  for (const d of dialogs.slice(-6).reverse()) {
    const row = document.createElement("div");
    row.className = "field-diag-row mono";
    row.textContent = `[dialog:${safe(d.type)}] ${safe(d.handled)} — ${safe(d.message)}`;
    box.append(row);
  }
  for (const n of netErrs.slice(-10).reverse()) {
    const row = document.createElement("div");
    row.className = "field-diag-row mono";
    row.textContent = n.status
      ? `[HTTP ${safe(n.status)}] ${safe(n.url || "")}`
      : `[net] ${safe(n.error || "failed")}`;
    box.append(row);
  }
  for (const c of consoleErrs.slice(-10).reverse()) {
    const row = document.createElement("div");
    row.className = "field-diag-row mono";
    row.textContent = `[${safe(c.level || "error")}] ${safe(c.text || "")}`;
    box.append(row);
  }
}

function renderFieldExtract(extract) {
  const box = ui["field-extract-preview"];
  const sendBtn = ui["field-extract-send-btn"];
  if (!box) return;
  if (!extract || typeof extract !== "object" || (!extract.text && !extract.headings?.length)) {
    box.textContent = "Click Extract to capture structured headings, links, tables, forms, and text.";
    if (sendBtn) sendBtn.disabled = true;
    return;
  }
  if (sendBtn) sendBtn.disabled = false;
  const hCount = Array.isArray(extract.headings) ? extract.headings.length : 0;
  const lCount = Array.isArray(extract.links) ? extract.links.length : 0;
  const tCount = Array.isArray(extract.tables) ? extract.tables.length : 0;
  const summary = [
    `${safe(extract.title || extract.url || "")}`,
    `Headings: ${hCount} · Links: ${lCount} · Tables: ${tCount}`,
    "",
    safe(String(extract.text || "").slice(0, 1400)),
  ].join("\n");
  box.textContent = summary;
}

function renderFieldState(data) {
  if (!data || typeof data !== "object") return;
  fieldState = data;
  const running = Boolean(data.running);

  if (ui["field-start-btn"]) ui["field-start-btn"].hidden = running;
  if (ui["field-stop-btn"]) ui["field-stop-btn"].hidden = !running;
  if (ui["field-back-btn"]) ui["field-back-btn"].disabled = !running;
  if (ui["field-fwd-btn"]) ui["field-fwd-btn"].disabled = !running;
  if (ui["field-reload-btn"]) ui["field-reload-btn"].disabled = !running;
  if (ui["field-new-tab-btn"]) ui["field-new-tab-btn"].disabled = !running;
  if (ui["field-takeover-btn"]) {
    ui["field-takeover-btn"].disabled = !running;
    ui["field-takeover-btn"].textContent =
      data.control_mode === "takeover" ? "Release Takeover" : "Take Over";
  }
  if (ui["field-pause-btn"]) {
    ui["field-pause-btn"].disabled = !running;
    ui["field-pause-btn"].textContent =
      data.control_mode === "paused" || data.control_mode === "needs_human" ? "Resume" : "Pause";
  }
  if (ui["field-send-thread-btn"]) ui["field-send-thread-btn"].disabled = !running;
  if (ui["field-type-input"]) ui["field-type-input"].disabled = !running;
  for (const id of [
    "field-key-enter",
    "field-key-esc",
    "field-key-tab",
    "field-scroll-up",
    "field-scroll-down",
    "field-extract-btn",
  ]) {
    if (ui[id]) ui[id].disabled = !running;
  }

  const badge = window.RecodeField?.formatControlBadge(data.control_mode || "idle") || {
    label: running ? "Agent Active" : "Standby",
    tone: running ? "agent" : "idle",
  };
  if (ui["field-control-pill"]) {
    ui["field-control-pill"].textContent = badge.label;
  }
  if (ui["field-origin-badge"]) {
    ui["field-origin-badge"].textContent = safe(data.origin || "No origin");
  }
  if (ui["field-url-input"] && document.activeElement !== ui["field-url-input"]) {
    if (typeof data.url === "string" && data.url !== "about:blank") {
      ui["field-url-input"].value = data.url;
    }
  }
  ui["field-origin-policy-pills"]?.querySelectorAll("[data-origin-policy]").forEach((pill) => {
    pill.classList.toggle("active", pill.dataset.originPolicy === data.origin_policy);
  });

  const img = ui["field-viewport"];
  const empty = ui["field-empty-stage"];
  if (img && empty) {
    if (running && typeof data.screenshot === "string" && data.screenshot.startsWith("data:image/")) {
      img.src = data.screenshot;
      img.hidden = false;
      empty.hidden = true;
    } else {
      img.hidden = true;
      empty.hidden = false;
    }
  }
  renderFieldTabs(data.tabs || []);
  renderFieldBlocker(data);
  renderFieldPageWebMcpTools(data.webmcp_tools || []);
  renderFieldElements();
  renderFieldDiagnostics(data);
  renderFieldExtract(data.extract);
}

async function loadFieldStatus() {
  try {
    const res = await fetch("/api/field/status", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    renderFieldState(await res.json());
  } catch {
    // Non-fatal.
  }
}

async function startFieldBrowser(initialUrl = "") {
  setBanner(ui["field-feedback"], "");
  try {
    const visible = Boolean(ui["field-visible-toggle"]?.checked);
    const persistent_profile = Boolean(ui["field-persist-toggle"]?.checked);
    const res = await fetch("/api/field/start", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ url: initialUrl, visible, persistent_profile }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["field-feedback"], safe(data.error || "Could not start browser."), "error");
      return;
    }
    renderFieldState(data);
  } catch {
    setBanner(ui["field-feedback"], "Could not launch the Field browser.", "error");
  }
}

async function manageFieldTabs(payload) {
  setBanner(ui["field-feedback"], "");
  try {
    const res = await fetch("/api/field/tabs", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(payload),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["field-feedback"], safe(data.error || "Tab operation failed."), "error");
      return null;
    }
    renderFieldState(data);
    return data;
  } catch {
    setBanner(ui["field-feedback"], "Could not update browser tabs.", "error");
    return null;
  }
}

async function stopFieldBrowser() {
  try {
    const res = await fetch("/api/field/stop", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
    });
    if (!res.ok) return;
    renderFieldState(await res.json());
  } catch {
    // Non-fatal.
  }
}

async function navigateField(rawUrl) {
  const normalized = window.RecodeField?.normalizeUrl(rawUrl);
  if (!normalized) {
    setBanner(
      ui["field-feedback"],
      "Blocked or invalid URL — only http:// and https:// URLs are permitted.",
      "error",
    );
    return;
  }
  setBanner(ui["field-feedback"], "");
  try {
    const res = await fetch("/api/field/navigate", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ url: normalized }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["field-feedback"], safe(data.error || "Navigation failed."), "error");
      return;
    }
    renderFieldState(data);
  } catch {
    setBanner(ui["field-feedback"], "Could not navigate the Field browser.", "error");
  }
}

async function performFieldAction(payload) {
  setBanner(ui["field-feedback"], "");
  try {
    const res = await fetch("/api/field/action", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(payload),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["field-feedback"], safe(data.error || "Browser action failed."), "error");
      return;
    }
    renderFieldState(data);
  } catch {
    setBanner(ui["field-feedback"], "Could not perform browser action.", "error");
  }
}

async function scanFieldWebMcp() {
  try {
    const res = await fetch("/api/field/webmcp", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    renderFieldState(await res.json());
  } catch {
    // Non-fatal.
  }
}

async function invokeFieldWebMcp(toolName, args, approved) {
  setBanner(ui["field-feedback"], "");
  try {
    const res = await fetch("/api/field/webmcp/call", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ tool: toolName, args, approved }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["field-feedback"], safe(data.error || "WebMCP invocation failed."), "error");
      return;
    }
    if (data.requires_approval) {
      fieldPendingWebMcpCall = { tool: toolName, args };
      if (ui["field-approval-text"]) {
        ui["field-approval-text"].textContent = safe(
          data.message || `Approve WebMCP call ${toolName}?`,
        );
      }
      if (ui["field-approval-banner"]) ui["field-approval-banner"].hidden = false;
      return;
    }
    if (ui["field-approval-banner"]) ui["field-approval-banner"].hidden = true;
    fieldPendingWebMcpCall = null;
    setBanner(
      ui["field-feedback"],
      `WebMCP \`${safe(toolName)}\`: ${safe(JSON.stringify(data.result ?? data))}`,
      "ok",
    );
    await scanFieldWebMcp();
  } catch {
    setBanner(ui["field-feedback"], "WebMCP invocation error.", "error");
  }
}

async function loadFieldMemory() {
  try {
    const res = await fetch("/api/field/memory", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["field-feedback"], safe(data.error || "Field's memory could not be read."), "error");
      return;
    }
    if (ui["field-memory-text"]) {
      ui["field-memory-text"].value = safe(data.content || "");
    }
  } catch {
    // Non-fatal.
  }
}

async function saveFieldMemory(content, append = false) {
  try {
    const res = await fetch("/api/field/memory", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ content, append }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["field-feedback"], safe(data.error || "Failed saving memory."), "error");
      return;
    }
    if (ui["field-memory-text"]) ui["field-memory-text"].value = safe(data.content || "");
    setBanner(ui["field-feedback"], "Saved Field memory.md.", "ok");
  } catch {
    setBanner(ui["field-feedback"], "Failed saving memory.md.", "error");
  }
}

async function loadFieldRoutines() {
  try {
    const res = await fetch("/api/field/routines", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    const data = await res.json();
    if (!res.ok) return void setBanner(ui["field-feedback"], safe(data.message || data.error), "error");
    renderFieldRoutines(data.routines || []);
  } catch {
    // Non-fatal.
  }
}

function renderFieldRoutines(routines) {
  const box = ui["field-routines-list"];
  if (!box) return;
  box.replaceChildren();
  if (!Array.isArray(routines) || routines.length === 0) {
    const p = document.createElement("p");
    p.className = "mods-empty";
    p.textContent = "No saved routines yet. Open a page and save a reusable routine above.";
    box.append(p);
    return;
  }
  for (const r of routines) {
    const row = document.createElement("div");
    row.className = "webmcp-tool-card";
    const head = document.createElement("div");
    head.className = "webmcp-tool-head";
    const title = document.createElement("strong");
    title.textContent = safe(r.name);
    const acts = document.createElement("div");
    acts.className = "secondary-actions";
    const runBtn = document.createElement("button");
    runBtn.type = "button";
    runBtn.className = "button primary tiny";
    runBtn.textContent = "Run";
    runBtn.addEventListener("click", async () => {
      const res = await fetch("/api/field/routines/run", {
        method: "POST",
        credentials: "same-origin",
        headers: apiHeaders(true),
        body: JSON.stringify({ id: r.id, approved: true }),
      });
      const data = await res.json().catch(() => ({}));
      if (res.ok) {
        renderFieldState(data);
        setBanner(ui["field-feedback"], `Ran routine: ${safe(r.name)}`, "ok");
      } else {
        setBanner(ui["field-feedback"], safe(data.message || data.error || "Routine failed."), "error");
      }
    });
    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "button quiet tiny";
    delBtn.textContent = "✕";
    delBtn.addEventListener("click", async () => {
      const res = await fetch("/api/field/routines/delete", {
        method: "POST",
        credentials: "same-origin",
        headers: apiHeaders(true),
        body: JSON.stringify({ id: r.id }),
      });
      const d = await res.json().catch(() => ({}));
      if (res.ok) renderFieldRoutines(d.routines || []);
      else setBanner(ui["field-feedback"], safe(d.message || d.error || "Could not delete the routine."), "error");
    });
    acts.append(runBtn, delBtn);
    head.append(title, acts);
    const desc = document.createElement("p");
    desc.className = "webmcp-tool-desc";
    desc.textContent = safe(
      r.description || `${Array.isArray(r.steps) ? r.steps.length : 0} step(s)`,
    );
    row.append(head, desc);
    box.append(row);
  }
}
