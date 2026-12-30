
function setStatus(label, description = "One local agent session") {
  // An agent that was told to stop goes on until it has, and one that asks waits for the answer: "Working" would not be news.
  if ((stopping || question) && label === "Working") return;
  const isFinished = label === "Ready" && statusWords[0] === "Working";
  statusWords = [label, description];
  // For the scripts that wait for the end of a turn, in whichever chat.
  document.dispatchEvent(new CustomEvent("recode-status", { detail: { label, thread: ui.timeline, mode: activeOrchestrator } }));
  drawStatus();
  drawOpenChats();
  if (isFinished && !isAway()) wallpaper?.turnFinished();
}

/** What the page says about the chat on the screen. */
function drawStatus() {
  if (isAway()) return;
  const isDown = joinsAgain() && !connected && hadSessionConnection;
  // What was said before is not there yet.
  const isComing = connected && (!ready || catchingUp);
  const [label, description] = isDown ? ["Disconnected", "Connecting again. Nothing is resent"]
    : isComing ? ["Preparing", "Waiting for the local session details"] : statusWords;
  wallpaper?.setStatus(label);
  // The script that shows the output of a running command asks for that of this chat.
  ui.state.dataset.chat = chatName();
  ui.state.textContent = label;
  ui.state.classList.toggle("is-idle", /^(ready|starting|preparing)$/i.test(String(label || "").trim()));
  ui["summary-state"].textContent = label;
  ui["summary-detail"].textContent = description;
}

let pendingAttachments = [];
const noRalphLoop = () => ({ active: false, goal: "", iter: 0, max: 5, lastAssistantText: "" });
let ralphState = noRalphLoop();

function syncComposerReadyState() {
  if (!ui.composer || globalThis.isAway?.()) return;
  const hasInput = Boolean(ui.prompt?.value?.trim() || pendingAttachments.length > 0);
  ui.composer.classList.toggle("has-input", hasInput);
}

/**
 * What the composer says while it cannot send. A connection that dropped after it worked is not a
 * missing link: the last run may have finished or not, and nothing is sent again by itself.
 */
function offlineWords(ended, hadConnection) {
  if (ended) {
    return {
      placeholder: "This session has ended. Start Recodeing again, or work in the browser",
      bar: "This session has ended.",
    };
  }
  if (hadConnection && globalThis.joinsAgain?.()) {
    return {
      placeholder: "Connecting again. You can go on writing",
      bar: "The connection is lost and is being made again. What the agent did meanwhile is not known until then, and nothing is sent again by itself.",
    };
  }
  if (hadConnection) {
    return {
      placeholder: "Not connected. Load the page again to go on",
      bar: "The connection is lost. Whether the last answer was finished is not known, and nothing is sent again by itself. Load the page again, and look at the chat before you send.",
    };
  }
  return {
    placeholder: "Open the link that Recodeing shows in the terminal, or work in the browser",
    bar: "This page has no session: Recodeing was started again, or the address has no key in it.",
  };
}

function controls() {
  syncTypingIndicator();
  drawOpenChats();
  if (isAway()) return;
  // In a chat of its own a message can be written while the agent starts or the line is down. It is sent when it can be.
  const isChat = sessionMode === "live";
  const canSend = connected && ready;
  const locked = finishing || ended || !(isChat || canSend);
  // A message to a chat that does not connect again by itself connects it. While that happens nothing is sent.
  ui.send.disabled = locked || !(isChat ? connected || !joinsAgain() : canSend || pendingAction);
  ui.send.title = active ? "Send to the agent at work (Enter), or for after it is done (⌘Enter)" : "Send (Enter)";
  if (ui["send-later"]) {
    ui["send-later"].hidden = !active;
    ui["send-later"].disabled = locked;
  }
  ui.cut.disabled = !connected || !firstSent || !active || ended || Boolean(stopping);
  ui.cut.textContent = stopping ? "Stopping…" : "Stop";
  ui.finish.disabled = !connected || !firstSent || finishing || ended;
  ui.delivery.disabled = locked;
  ui.prompt.disabled = locked;
  if (ui["composer-attach-btn"]) ui["composer-attach-btn"].disabled = locked;
  if (ui["composer-at-btn"]) ui["composer-at-btn"].disabled = locked;
  if (ui["composer-slash-btn"]) ui["composer-slash-btn"].disabled = locked;
  if (ui["orchestrator-btn"]) {
    ui["orchestrator-btn"].disabled = locked || active || !connected;
  }
  ui.composer?.classList.toggle("is-disabled", locked);
  ui.composer?.classList.toggle("is-streaming", active && connected && !ended);
  if (ui["composer-mic-btn"]) ui["composer-mic-btn"].disabled = locked;
  // A chat that is only just being opened is not offline.
  const isOffline = ended || (authChecked && !connected && (hadSessionConnection || !isChat));
  if (ui.prompt) {
    if (isOffline && !standaloneBrowserOs) {
      ui.prompt.placeholder = offlineWords(ended, hadSessionConnection).placeholder;
    } else if (!locked) {
      ui.prompt.placeholder = "Ask anything… (@ files, / commands, ! shell)";
    } else {
      ui.prompt.placeholder = "Connecting to session…";
    }
  }
  const showOfflineBar = !standaloneBrowserOs && isOffline;
  if (ui["composer-offline-bar"]) {
    ui["composer-offline-bar"].hidden = !showOfflineBar;
  }
  if (showOfflineBar && ui["composer-offline-msg"]) {
    ui["composer-offline-msg"].textContent = offlineWords(ended, hadSessionConnection).bar;
  }
  syncComposerReadyState();
}

function renderOrchestratorUi(mode) {
  const normalized = mode === "fast" ? "rush" : mode === "team" ? "deep" : mode;
  const key = ORCHESTRATORS[normalized] ? normalized : "smart";
  activeOrchestrator = key;
  if (isAway()) return;
  if (ui.composer) ui.composer.dataset.orchMode = key;
  globalThis.__recodeSessionPrefs = { mode: key, effort: activeEffort };
  const spec = ORCHESTRATORS[key];

  if (ui["orchestrator-label"]) ui["orchestrator-label"].textContent = spec.label;
  if (ui["top-orch-pill"]) {
    ui["top-orch-pill"].textContent = spec.label;
    ui["top-orch-pill"].hidden = sessionMode !== "live";
  }
  if (ui["insp-orch-tag"]) ui["insp-orch-tag"].textContent = spec.label;
  if (ui["insp-orch-desc"]) ui["insp-orch-desc"].textContent = spec.desc;

  if (ui["insp-orch-roles"]) {
    ui["insp-orch-roles"].replaceChildren();
    for (const role of spec.roles) {
      const li = document.createElement("li");
      li.className = "pipeline-role-item";
      const textWrap = document.createElement("div");
      const name = document.createElement("strong");
      name.textContent = role.name;
      const desc = document.createElement("span");
      desc.textContent = role.desc;
      textWrap.append(name, desc);
      li.append(textWrap);
      ui["insp-orch-roles"].append(li);
    }
  }

  document.querySelectorAll(".orch-choice").forEach((btn) => {
    const selected = btn.dataset.orch === key;
    btn.classList.toggle("active", selected);
    btn.setAttribute("aria-checked", selected ? "true" : "false");
  });
  updatePipelineExtras();
}

function closeOrchestratorMenu() {
  if (!ui["orchestrator-menu"] || !ui["orchestrator-btn"]) return;
  ui["orchestrator-menu"].hidden = true;
  ui["orchestrator-btn"].setAttribute("aria-expanded", "false");
}

/** The head of a screen that a script draws: what it is, one sentence, and what can be done. index.html has the same. */
function screenHead(title, text, ...actions) {
  const head = document.createElement("header");
  head.className = "secondary-head";
  const words = document.createElement("div");
  words.append(textIn("h1", title), textIn("p", text));
  head.append(words, ...actionRow(actions));
  return head;
}

/** What a screen shows when there is nothing in it yet: what it is for, and how to begin. */
function emptyScreen(title, text, ...actions) {
  const empty = document.createElement("div");
  empty.className = "screen-empty";
  empty.append(textIn("h2", title), textIn("p", text), ...actionRow(actions));
  return empty;
}

function textIn(tag, text) {
  const node = document.createElement(tag);
  node.textContent = text;
  return node;
}

function actionRow(actions) {
  if (actions.length === 0) return [];
  const row = document.createElement("div");
  row.className = "secondary-actions";
  row.append(...actions);
  return [row];
}

/** Every screen, with its entry in the side bar. */
function getViewMap() {
  return {
    home: { nav: ui["nav-home"], panel: ui["home-view"], label: "Home", shortLabel: "Home" },
    board: { nav: ui["nav-board"], panel: ui["board-view"], label: "Board", shortLabel: "Board" },
    walkaway: { nav: ui["nav-walkaway"], panel: ui["walkaway-view"], label: "Background runs", shortLabel: "Background" },
    plugins: { nav: ui["nav-plugins"], panel: ui["plugins-view"], label: "Plugins", shortLabel: "Plugins" },
    session: { nav: ui["nav-session"], panel: ui["session-view"], label: "Chat", shortLabel: "Chat" },
    sessions: {
      nav: ui["nav-sessions"],
      panel: ui["saved-sessions-view"],
      label: "History",
      shortLabel: "History",
    },
    swarm: { nav: ui["nav-swarm"], panel: ui["swarm-view"], label: "Rules and tools", shortLabel: "Rules" },
    labs: { nav: ui["nav-labs"], panel: ui["labs-view"], label: "Labs", shortLabel: "Labs" },
    sandbox: { nav: ui["nav-sandbox"], panel: ui["sandbox-view"], label: "Sandbox", shortLabel: "Sandbox" },
    cli: { nav: ui["nav-cli"], panel: ui["cli-view"], label: "CLI", shortLabel: "CLI" },
    field: { nav: ui["nav-field"], panel: ui["field-view"], label: "Browser", shortLabel: "Browser" },
    files: { nav: ui["nav-files"], panel: ui["files-view"], label: "Files", shortLabel: "Files" },
    bots: { nav: ui["nav-bots"], panel: ui["bots-view"], label: "Bots", shortLabel: "Bots" },
    swarms: { nav: ui["nav-swarms"], panel: ui["swarms-view"], label: "Swarms", shortLabel: "Swarms" },
    pressings: { nav: ui["nav-pressings"], panel: ui["pressings-view"], label: "Pressings", shortLabel: "Pressings" },
  };
}

function ensureViewLoaded(view) {
  if (view === "home") void globalThis.RecodeRebotHome?.refresh();
  if (view === "board") void globalThis.RecodeCoordinator?.open();
  if (view === "walkaway") void globalThis.RecodeWalkAway?.load();
  if (view === "plugins") openPlugins();
  if (view === "bots") {
    void globalThis.RecodeBots?.open();
  }
  if (view === "swarms") {
    openSwarms();
  }
  if (view === "pressings") openPressings();
  if (view === "sessions") void withHistory((history) => history.load());
  if (view === "swarm") {
    void loadToolbox();
    void loadOrchestratorConfig();
    void loadLearnSuggestions();
    void loadGateConfig();
  }
  if (view === "labs") {
    void loadOrchestratorConfig();
    void loadAutomations();
  }
  if (view === "sandbox") void loadSandboxStatus();
  if (view === "cli") void loadCliStatus();
  if (view === "field") {
    void loadFieldStatus();
    void loadFieldMemory();
    void loadFieldRoutines();
    renderDashboardWebMcpTools();
  }
  if (view === "files") {
    void loadFilesList();
  }
}

function closeSplitMenu() {
  if (!ui["split-menu"] || !ui["split-trigger"]) return;
  ui["split-menu"].hidden = true;
  ui["split-trigger"].setAttribute("aria-expanded", "false");
}

// Where the sidebar button sat while the sidebar was open, so hiding the sidebar does not move it.
let railToggleLeftWhenOpen = null;

function syncRailVisibility() {
  const collapsed = Boolean(layoutState.railCollapsed);
  const toggle = ui["rail-toggle"];
  const bar = toggle?.closest(".topbar");
  const isDesktop = window.innerWidth > 780;
  if (toggle && appShell && !appShell.classList.contains("rail-collapsed")) {
    const left = toggle.getBoundingClientRect().left;
    if (left > 0) railToggleLeftWhenOpen = left;
  }
  if (appShell) appShell.classList.toggle("rail-collapsed", collapsed);
  if (bar) {
    // The button stays under the pointer: the top bar grows to the left under it instead.
    bar.style.paddingLeft = "";
    if (collapsed && isDesktop && railToggleLeftWhenOpen !== null) {
      const shift = railToggleLeftWhenOpen - toggle.getBoundingClientRect().left;
      if (shift > 0) {
        const base = Number.parseFloat(getComputedStyle(bar).paddingLeft) || 0;
        bar.style.paddingLeft = `${base + shift}px`;
      }
    }
  }
  if (ui["rail-toggle"]) {
    const isNarrow = window.innerWidth <= 780;
    const expanded = isNarrow
      ? Boolean(appShell?.classList.contains("mobile-rail-open"))
      : !collapsed;
    ui["rail-toggle"].setAttribute("aria-expanded", expanded ? "true" : "false");
    ui["rail-toggle"].classList.toggle("active", expanded);
  }
}

function syncInspectorVisibility() {
  const show = inspectorPinned === true;
  if (appShell) appShell.classList.toggle("inspector-collapsed", !show);
  if (ui["inspector-toggle"]) {
    ui["inspector-toggle"].setAttribute("aria-expanded", show ? "true" : "false");
    ui["inspector-toggle"].classList.toggle("active", show);
  }
}

function syncSplitLayout() {
  const map = getViewMap();
  const canSplit = window.innerWidth > 980;
  let secondary = canSplit && layoutState.splitView && layoutState.splitView !== currentView
    ? layoutState.splitView
    : null;
  if (layoutState.splitView === currentView && canSplit) {
    secondary = null;
  }
  const viewsEl = ui["workspace-views"];
  if (viewsEl) {
    viewsEl.classList.toggle("is-split", Boolean(secondary));
  }
  if (ui["split-bar"]) ui["split-bar"].hidden = !secondary;
  if (ui["splitter-pane"]) ui["splitter-pane"].hidden = !secondary;
  if (ui["split-swap-choice"]) ui["split-swap-choice"].hidden = !secondary;
  if (ui["split-close-choice"]) ui["split-close-choice"].hidden = !secondary;

  for (const [key, item] of Object.entries(map)) {
    const isPrimary = key === currentView;
    const isSecondary = key === secondary;
    if (item.nav) {
      item.nav.classList.toggle("active", isPrimary);
      item.nav.setAttribute("aria-selected", isPrimary ? "true" : "false");
      item.nav.classList.toggle("is-split-secondary", isSecondary);
    }
    if (item.panel) {
      item.panel.hidden = !(isPrimary || isSecondary);
      item.panel.classList.toggle("pane-primary", isPrimary && Boolean(secondary));
      item.panel.classList.toggle("pane-secondary", isSecondary);
    }
  }

  if (ui["split-label"]) {
    ui["split-label"].textContent = secondary ? `With ${map[secondary]?.shortLabel || secondary}` : "Split";
  }
  if (ui["split-trigger"]) {
    ui["split-trigger"].classList.toggle("active", Boolean(secondary));
  }
  if (ui["split-bar-label"] && secondary) {
    const leftName = map[currentView]?.label || currentView;
    const rightName = map[secondary]?.label || secondary;
    ui["split-bar-label"].textContent = `${leftName} and ${rightName}`;
  }
  document.querySelectorAll(".split-choice").forEach((btn) => {
    btn.classList.toggle("active", Boolean(secondary && btn.dataset.splitTarget === secondary));
  });
}

function applyLayoutState() {
  const root = document.documentElement;
  root.style.setProperty("--rail-width", `${layoutState.railWidth}px`);
  root.style.setProperty("--inspector-width", `${layoutState.inspectorWidth}px`);
  root.style.setProperty("--split-ratio", `${layoutState.splitRatio}%`);
  root.style.setProperty("--field-ratio", `${layoutState.fieldRatio}%`);
  syncRailVisibility();
  syncInspectorVisibility();
  syncSplitLayout();
}

function toggleRail() {
  if (window.innerWidth <= 780 && appShell) {
    appShell.classList.toggle("mobile-rail-open");
    syncRailVisibility();
    return;
  }
  layoutState.railCollapsed = !layoutState.railCollapsed;
  applyLayoutState();
  saveLayoutState();
}

function toggleInspector() {
  const currentlyShown = !appShell?.classList.contains("inspector-collapsed");
  inspectorPinned = !currentlyShown;
  layoutState.inspectorPinned = inspectorPinned;
  syncInspectorVisibility();
  saveLayoutState();
}

function toggleFocusMode() {
  const bothHidden = layoutState.railCollapsed && appShell?.classList.contains("inspector-collapsed");
  if (bothHidden) {
    layoutState.railCollapsed = false;
    inspectorPinned = false;
  } else {
    layoutState.railCollapsed = true;
    inspectorPinned = false;
  }
  layoutState.inspectorPinned = inspectorPinned;
  applyLayoutState();
  saveLayoutState();
}

function resetLayoutSizes() {
  layoutState.railWidth = LAYOUT_DEFAULTS.railWidth;
  layoutState.railCollapsed = false;
  layoutState.inspectorWidth = LAYOUT_DEFAULTS.inspectorWidth;
  layoutState.splitRatio = LAYOUT_DEFAULTS.splitRatio;
  layoutState.fieldRatio = LAYOUT_DEFAULTS.fieldRatio;
  inspectorPinned = null;
  layoutState.inspectorPinned = null;
  applyLayoutState();
  saveLayoutState();
}

function setSplitView(targetView) {
  closeSplitMenu();
  if (!targetView || targetView === "off" || targetView === "none") {
    layoutState.splitView = null;
    syncSplitLayout();
    saveLayoutState();
    return;
  }
  if (targetView === "swap") {
    swapSplitPanes();
    return;
  }
  if (targetView === currentView) {
    if (layoutState.splitView && layoutState.splitView !== currentView) {
      swapSplitPanes();
    } else {
      setStatus("Split pane", "Choose a different tab to open side-by-side");
    }
    return;
  }
  layoutState.splitView = targetView;
  if (inspectorPinned === true) {
    inspectorPinned = false;
    layoutState.inspectorPinned = false;
    syncInspectorVisibility();
  }
  syncSplitLayout();
  ensureViewLoaded(targetView);
  saveLayoutState();
}

/** Chat and Files have no head of their own, so the top bar names them. Every other screen names itself. */
function markScreen(view) {
  document.documentElement.dataset.screen = view === "session" || view === "files" ? "" : "named";
}

/** Each panel that opens over the page, with the button it belongs to. */
const PANEL_BUTTONS = {
  "models-modal": "models-trigger",
  "theme-popover": "theme-trigger",
  "perm-popover": "perm-trigger",
  "workspace-popover": "workspace-trigger",
  "changes-modal": "changes-trigger",
};

/**
 * Puts an open panel next to its button and inside the window: under a button in the upper half, above one in the lower
 * half, and beside the side bar when the button is there. A phone has sheets instead, placed by mobile.css.
 */
function placePanel(panel, button) {
  for (const side of ["top", "right", "bottom", "left", "maxHeight"]) panel.style[side] = "";
  const at = button?.getBoundingClientRect();
  // A panel can be asked for by a command while its button is out of sight. It stays where its style puts it.
  if (panel.hidden || !at?.width || innerWidth <= 780) return;
  const gap = 8;
  const edge = 12;
  const rail = button.closest(".rail")?.getBoundingClientRect();
  const fromRight = !rail && at.left + at.width / 2 > innerWidth / 2;
  const wished = rail ? rail.right + gap : fromRight ? at.right - panel.offsetWidth : at.left;
  panel.style.right = "auto";
  panel.style.left = `${Math.max(edge, Math.min(wished, innerWidth - panel.offsetWidth - edge))}px`;
  if (!rail && at.top < innerHeight / 2) {
    panel.style.top = `${at.bottom + gap}px`;
    panel.style.bottom = "auto";
    panel.style.maxHeight = `${innerHeight - at.bottom - gap - edge}px`;
  } else {
    const below = rail ? edge : innerHeight - at.top + gap;
    panel.style.top = "auto";
    panel.style.bottom = `${below}px`;
    panel.style.maxHeight = `${innerHeight - below - edge}px`;
  }
}

function placeOpenPanels() {
  for (const [panel, button] of Object.entries(PANEL_BUTTONS)) {
    if (ui[panel] && !ui[panel].hidden) placePanel(ui[panel], ui[button]);
  }
}

if (typeof MutationObserver === "function") {
  const opened = new MutationObserver(placeOpenPanels);
  for (const panel of Object.keys(PANEL_BUTTONS)) {
    if (ui[panel]) opened.observe(ui[panel], { attributes: true, attributeFilter: ["hidden"] });
  }
  globalThis.addEventListener?.("resize", placeOpenPanels);
}

function swapSplitPanes() {
  if (!layoutState.splitView || layoutState.splitView === currentView) return;
  const oldPrimary = currentView;
  const oldSecondary = layoutState.splitView;
  currentView = oldSecondary;
  markScreen(currentView);
  layoutState.splitView = oldPrimary;
  const map = getViewMap();
  if (ui["breadcrumb-view"] && map[currentView]) {
    ui["breadcrumb-view"].textContent = map[currentView].label;
  }
  syncInspectorVisibility();
  syncSplitLayout();
  saveLayoutState();
}

function switchView(view) {
  const previousView = currentView;
  if (view !== currentView) {
    inspectorPinned = layoutState.inspectorPinned;
  }
  if (layoutState.splitView === view && previousView !== view) {
    layoutState.splitView = previousView;
  }
  currentView = view;
  markScreen(view);
  if (appShell) appShell.classList.remove("mobile-rail-open");
  const map = getViewMap();
  if (ui["breadcrumb-view"] && map[view]) {
    ui["breadcrumb-view"].textContent =
      view === "session" && activeThreadTitle ? activeThreadTitle : map[view].label;
  }
  syncInspectorVisibility();
  syncSplitLayout();
  ensureViewLoaded(view);
  if (layoutState.splitView && layoutState.splitView !== view) {
    ensureViewLoaded(layoutState.splitView);
  }
  saveLayoutState();
}
