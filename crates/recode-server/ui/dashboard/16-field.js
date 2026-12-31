
function renderDashboardWebMcpTools() {
  const box = ui["field-dashboard-tools-list"];
  if (!box) return;
  box.replaceChildren();
  const tools = window.RecodeWebMCP?.listDashboardTools() || [];
  if (tools.length === 0) {
    const empty = document.createElement("p");
    empty.className = "mods-empty";
    empty.textContent = "None yet.";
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
    empty.textContent = fieldState?.running ? "This page offers none." : "Some pages offer tools to agents (WebMCP). They are listed here.";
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
    desc.textContent = safe(tool.description || "The page does not say what it does.");

    const row = document.createElement("form");
    row.className = "webmcp-tool-invoke";
    const argsInput = document.createElement("input");
    argsInput.type = "text";
    argsInput.value = "{}";
    argsInput.setAttribute("aria-label", `What to give ${safe(tool.name)}, as JSON`);
    const callBtn = document.createElement("button");
    callBtn.type = "submit";
    callBtn.className = "button secondary tiny";
    callBtn.textContent = "Run";
    row.append(argsInput, callBtn);

    row.addEventListener("submit", (event) => {
      event.preventDefault();
      let parsedArgs = {};
      try {
        parsedArgs = JSON.parse(argsInput.value || "{}");
      } catch {
        setBanner(ui["field-feedback"], "That is not valid JSON.", "error");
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
    span.textContent = "No tabs";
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
        ? "The page wants to know that you are a person"
        : "The page asks to sign in";
  }
  if (ui["field-blocker-text"]) {
    ui["field-blocker-text"].textContent = safe(
      blocker.action_hint || blocker.reason || "Take over and do this step yourself, then let it go on.",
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
      ? "Nothing on this page is like that."
      : "Open a page first.";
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
      valInput.placeholder = tag === "select" ? "Which one" : safe(el.placeholder || "Text");
      if (typeof el.value === "string" && el.value) valInput.value = el.value;
      const fillBtn = document.createElement("button");
      fillBtn.type = "button";
      fillBtn.className = "button primary tiny";
      fillBtn.textContent = tag === "select" ? "Choose" : "Fill in";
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
    empty.textContent = "Nothing so far.";
    box.append(empty);
    return;
  }
  for (const d of dialogs.slice(-6).reverse()) {
    const row = document.createElement("div");
    row.className = "field-diag-row mono";
    row.textContent = `A ${safe(d.type)} of the page (${safe(d.handled)}): ${safe(d.message)}`;
    box.append(row);
  }
  for (const n of netErrs.slice(-10).reverse()) {
    const row = document.createElement("div");
    row.className = "field-diag-row mono";
    row.textContent = n.status
      ? `Status ${safe(n.status)}: ${safe(n.url || "")}`
      : `Not loaded: ${safe(n.error || "no reason given")}`;
    box.append(row);
  }
  for (const c of consoleErrs.slice(-10).reverse()) {
    const row = document.createElement("div");
    row.className = "field-diag-row mono";
    row.textContent = `${safe(c.level || "error")}: ${safe(c.text || "")}`;
    box.append(row);
  }
}

function renderFieldExtract(extract) {
  const box = ui["field-extract-preview"];
  const sendBtn = ui["field-extract-send-btn"];
  if (!box) return;
  if (!extract || typeof extract !== "object" || (!extract.text && !extract.headings?.length)) {
    box.textContent = "Press Read the page to get its text, headings, links and tables.";
    if (sendBtn) sendBtn.disabled = true;
    return;
  }
  if (sendBtn) sendBtn.disabled = false;
  const hCount = Array.isArray(extract.headings) ? extract.headings.length : 0;
  const lCount = Array.isArray(extract.links) ? extract.links.length : 0;
  const tCount = Array.isArray(extract.tables) ? extract.tables.length : 0;
  const summary = [
    `${safe(extract.title || extract.url || "")}`,
    `${hCount} headings, ${lCount} links, ${tCount} tables`,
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
      data.control_mode === "takeover" ? "Give it back" : "Take over";
  }
  if (ui["field-pause-btn"]) {
    ui["field-pause-btn"].disabled = !running;
    ui["field-pause-btn"].textContent =
      data.control_mode === "paused" || data.control_mode === "needs_human" ? "Go on" : "Pause";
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
    label: running ? "The agent is in control" : "Not started",
    tone: running ? "agent" : "idle",
  };
  if (ui["field-control-pill"]) {
    ui["field-control-pill"].textContent = badge.label;
  }
  if (ui["field-origin-badge"]) {
    ui["field-origin-badge"].textContent = safe(data.origin || "");
    ui["field-origin-badge"].hidden = !data.origin;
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
      setBanner(ui["field-feedback"], safe(data.message || data.error || "The browser did not start."), "error");
      return;
    }
    renderFieldState(data);
  } catch {
    setBanner(ui["field-feedback"], "The dashboard did not answer, so the browser was not started.", "error");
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
      setBanner(ui["field-feedback"], safe(data.message || data.error || "The tab did not change."), "error");
      return null;
    }
    renderFieldState(data);
    return data;
  } catch {
    setBanner(ui["field-feedback"], "The dashboard did not answer, so the tabs are as they were.", "error");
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
      "Only addresses that begin with http:// or https:// can be opened.",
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
      setBanner(ui["field-feedback"], safe(data.message || data.error || "The page did not open."), "error");
      return;
    }
    renderFieldState(data);
  } catch {
    setBanner(ui["field-feedback"], "The dashboard did not answer, so the page was not opened.", "error");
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
      setBanner(ui["field-feedback"], safe(data.message || data.error || "That did not work."), "error");
      return;
    }
    renderFieldState(data);
  } catch {
    setBanner(ui["field-feedback"], "The dashboard did not answer, so nothing was done.", "error");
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
      setBanner(ui["field-feedback"], safe(data.message || data.error || "The tool did not run."), "error");
      return;
    }
    if (data.requires_approval) {
      fieldPendingWebMcpCall = { tool: toolName, args };
      if (ui["field-approval-text"]) {
        ui["field-approval-text"].textContent = safe(
          data.message || `May the page's tool ${toolName} run?`,
        );
      }
      if (ui["field-approval-banner"]) ui["field-approval-banner"].hidden = false;
      return;
    }
    if (ui["field-approval-banner"]) ui["field-approval-banner"].hidden = true;
    fieldPendingWebMcpCall = null;
    setBanner(
      ui["field-feedback"],
      `${safe(toolName)} said: ${safe(JSON.stringify(data.result ?? data))}`,
      "ok",
    );
    await scanFieldWebMcp();
  } catch {
    setBanner(ui["field-feedback"], "The dashboard did not answer, so the tool did not run.", "error");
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
      setBanner(ui["field-feedback"], safe(data.message || data.error || "The notes could not be read."), "error");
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
      setBanner(ui["field-feedback"], safe(data.message || data.error || "The notes were not saved."), "error");
      return;
    }
    if (ui["field-memory-text"]) ui["field-memory-text"].value = safe(data.content || "");
    setBanner(ui["field-feedback"], "Saved.", "ok");
  } catch {
    setBanner(ui["field-feedback"], "The dashboard did not answer, so the notes were not saved.", "error");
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
    p.textContent = "None yet. Open a page, give it a name and save it.";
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
        setBanner(ui["field-feedback"], `Opened ${safe(r.name)}.`, "ok");
      } else {
        setBanner(ui["field-feedback"], safe(data.message || data.error || "That did not work."), "error");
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
      else setBanner(ui["field-feedback"], safe(d.message || d.error || "It was not deleted."), "error");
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
