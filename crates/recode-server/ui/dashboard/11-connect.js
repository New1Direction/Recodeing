
/* The lines to the server: one for each open chat. When one drops, the page connects again by itself and gets what it
   missed. It never sends a message again: one that did not arrive goes back into the box (11-waiting.js). What is needed
   to open the chats again after the page is loaded again is kept in the tab.

   # Limits

   - A line that is dead without being closed is noticed only when the browser closes it.
   - After a restart the dashboard has a new link. The page then says so, and keeps what is in the boxes.
   - Images in a box are not kept when the page is loaded again. */

/** Who this page is to the server. All chats of the page have the same link. */
let role = "owner";
const RETRY_FIRST_MS = 250;
const RETRY_MOST_MS = 5_000;
let retryDelay = RETRY_FIRST_MS;
let retryTimer = 0;

/** What the page says of a chat that it does not connect again by itself. */
const COMES_BACK = ["Disconnected", "Your next message connects this chat again"];

/** What the server accepts from a page that has been here before, while it serves chats. */
const lineProtocols = () => [`recode-v1r.${authToken}`];

/** Whether the page connects the chat at hand again by itself. */
function joinsAgain() {
  return sessionMode === "live" && rejoins && !ended && chatId !== null && hadSessionConnection;
}

/** Connects the chat at hand. A page that knows its name joins that chat, else the one the server has open. It ends when
    all that was said is there, or the line is closed. */
function connectSocket(protocols) {
  const has = chatId ? { chat: chatId, ...(seen !== null && { seen }), ...(lineId && { line: lineId }) } : {};
  // It connects anew when another project is opened. What it sends before that was written for the one before.
  const asks = new URLSearchParams({ ...has, rejoins: true });
  const line = new WebSocket(`${location.protocol === "https:" ? "wss:" : "ws:"}//${location.host}/session?${asks}`, protocols);
  socket = line;
  let settle;
  const settled = new Promise((done) => { settle = done; });
  // It speaks for its chat until another line takes its place.
  const on = (run) => inThisChat((event) => { if (socket === line) run(event); });
  const before = statusWords;
  drawConnection();
  socket.addEventListener("open", on(() => {
    ready = false;
    connected = true;
    hadSessionConnection = true;
    drawConnection();
    controls();
  }));
  socket.addEventListener("message", on((event) => {
    let said;
    try {
      said = JSON.parse(event.data);
      if (Number.isSafeInteger(said?.n)) seen = said.n;
      onEvent(said);
    } catch {
      rejoins = false;
      entry(
        "warning",
        "Invalid session event",
        "inspect before retrying",
        "The dashboard could not read an event.",
      );
      setStatus(...COMES_BACK);
      line.close();
    }
    if (ready && !catchingUp) settle();
  }));
  line.addEventListener("close", settle);
  socket.addEventListener("error", on(() => {
    authChecked = true;
    controls();
  }));
  socket.addEventListener("close", on(() => {
    connected = false;
    authChecked = true;
    forgetAsked();
    settle();
    drawConnection();
    if (joinsAgain()) {
      rejoinLater();
    } else if (!ended && chatId === null && sessionMode !== "live") {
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
    } else if (!ended && statusWords === before) {
      setStatus(...COMES_BACK);
    }
    controls();
  }));
  return settled;
}

/** A stop, an answer and the end of the session may be lost with the line. The person can ask for them again. */
function forgetAsked() {
  if (sessionMode !== "live") return;
  if (stopping === "asked") stopping = false;
  finishing = false;
  answerLine = null;
  if (!question?.isAnswered) return;
  question.isAnswered = false;
  drawQuestion();
}

/** The server did not pass on what the person asked for: a stop, an answer or the end of the session. */
function askAgain() {
  const wasAsked = stopping === "asked" || finishing;
  forgetAsked();
  if (wasAsked) setStatus(active ? "Working" : "Ready", active ? "The agent goes on" : "Waiting for your next instruction");
}

/** What the page says about the line of the chat on the screen. */
function drawConnection() {
  if (isAway()) return;
  ui.connection.classList.toggle("online", connected);
  ui.connection.classList.toggle("offline", !connected && (hadSessionConnection || authChecked));
  ui["connection-text"].textContent = connected
    ? "Connected"
    : hadSessionConnection || (authChecked && !chatId) ? "Disconnected" : "Connecting";
  drawStatus();
}

/** Connects the chats whose line dropped again, after a while. */
function rejoinLater() {
  if (retryTimer) return;
  retryTimer = window.setTimeout(rejoinNow, retryDelay);
  retryDelay = Math.min(retryDelay * 2, RETRY_MOST_MS);
}

async function rejoinNow() {
  window.clearTimeout(retryTimer);
  retryTimer = 0;
  const isDown = (chat) => inChat(chat, () => joinsAgain() && !connected && !(socket?.readyState < WebSocket.CLOSING));
  if (!openChats.some(isDown)) return;
  const answer = await fetch("/api/auth", { credentials: "same-origin", headers: apiHeaders(false) })
    .then((res) => (res.ok ? res.json() : null))
    .catch(() => null);
  // Only the link of the owner is known here. Another one that is not valid any more is refused when it is used.
  const isRefused = answer?.authenticated === false && role === "owner";
  for (const chat of openChats.filter(isDown)) {
    inChat(chat, () => {
      if (isRefused) loseLink();
      else if (answer) void joinBy(connectSocket(lineProtocols()));
    });
  }
  if (!isRefused && !answer) rejoinLater();
}

/** The page cannot get back to the chat at hand, and is not told what became of the messages on their way. */
function loseChat() {
  giveBack(waiting.filter(isOnItsWay), "Message not confirmed", CANNOT_TELL);
  endOfAgent();
}

/** The dashboard was started again, and this page's link is not valid any more. */
function loseLink() {
  rejoins = false;
  loseChat();
  entry("warning", "This page's link is no longer valid", "dashboard restarted", "Open the new link from the terminal. Your saved chats are there, and what is in the box is still here.");
  setStatus("Link unavailable", "Open the private link from the launching terminal");
  controls();
}

const KEPT_CHATS = "recode.chats.v1";
/** Tells one start of the dashboard from another. */
const linkName = () => authToken.slice(0, 16);

/** Keeps in the tab what it takes to open the chats again after the page is loaded again. */
function keepChats() {
  if (sessionMode !== "live" && sessionMode !== "unknown") return;
  const chats = openChats.map((chat) => {
    const its = stateOf(chat);
    const { value, selectionStart, selectionEnd } = chat.places.prompt;
    const traces = (chat === shown ? globalThis.RecodeComposerContext?.getPastedTraces() : chat.traces) ?? [];
    const pasted = traces.map(({ raw }) => `\`\`\`text\n${raw}\n\`\`\``);
    const onTheirWay = its.waiting.filter((message) => message.isMine).map(({ images, shown: _, row, ...message }) => message);
    const typed = its.question && { id: its.question.id, other: chat === shown ? ui["other-value"].value : its.question.other };
    return {
      chatId: its.chatId, takeId: its.takeId, lineId: its.lineId, title: its.activeThreadTitle, typed,
      isShown: chat === shown, wasLeft: chat.wasLeft,
      draft: [value, ...pasted].filter(Boolean).join("\n\n"), cursor: [selectionStart, selectionEnd], waiting: onTheirWay,
    };
  });
  try {
    sessionStorage.setItem(KEPT_CHATS, JSON.stringify({ link: linkName(), chats }));
  } catch {
    // The tab keeps nothing. After a reload the page has the chat that the server opened last, and its box is empty.
  }
}

let keepTimer = 0;
/** Soon, and not for every letter. */
function keepChatsSoon() {
  keepTimer ||= window.setTimeout(() => {
    keepTimer = 0;
    keepChats();
  }, 250);
}
thePlaces.prompt?.addEventListener("input", keepChatsSoon);
window.addEventListener("pagehide", keepChats);

/** Opens the chats again that this tab had before the page was loaded again. False when the page is still to be connected
    as a new one is: the tab had none with this link, or none that can be asked for. */
function takeUpChats() {
  let kept;
  try {
    kept = JSON.parse(sessionStorage.getItem(KEPT_CHATS));
  } catch {
    return false;
  }
  if (kept?.link !== linkName()) return false;
  const isNew = !kept.chats.some((one) => one.chatId || one.takeId);
  // The page was made with one chat, which is on the screen.
  const first = at;
  const known = kept.chats.map((one) => [one.isShown ? first : newChat(), one]);
  openChats = known.map(([chat]) => chat);
  if (!isNew) sessionMode = "live";
  for (const [chat, one] of known) {
    Object.assign(chat, { wasLeft: one.wasLeft, typed: one.typed });
    inChat(chat, () => {
      ({ chatId, takeId, lineId } = one);
      activeThreadTitle = one.title;
      waiting = one.waiting.map((message) => ({ ...message, ...UNKNOWN, images: [], row: null, isMine: true }));
      ui.prompt.value = one.draft;
      ui.prompt.setSelectionRange(...one.cursor);
      giveBack(waiting.filter(({ out }) => out === undefined), "Message not sent", "The page was loaded again before it went out. It is back in the box.");
      if (!isNew || chat !== first) joinHere();
    });
  }
  drawChat();
  return !isNew;
}

const rejoinSoon = () => { if (retryTimer) void rejoinNow(); };
window.addEventListener("online", rejoinSoon);
document.addEventListener("visibilitychange", () => { if (document.visibilityState === "visible") rejoinSoon(); });

/** What the server says about a chat itself, which nothing the agent says tells. */
function onChatEvent(event) {
  switch (event.subtype) {
    case "sent":
      noteSent(event);
      break;
    case "stopping":
      stopping = true;
      noteStop();
      setStatus("Stopping", "Waiting for the agent to stop");
      controls();
      break;
    case "changed_elsewhere":
      noteChangedElsewhere(event);
      break;
    case "replaced":
      void takeOther(event.take_id ?? null);
      break;
    case "restarted":
      endOfAgent();
      entry("warning", "The agent started again with the new settings", "turn stopped", "What it was still doing was stopped. It knows the conversation so far.");
      setStatus("Ready", "Waiting for your next instruction");
      controls();
      break;
    case "error":
      // An agent that does not start would not start the next time either. The next message tries again.
      if (!ready) rejoins = false;
      // This page began with the chat, and is not told anything else about it.
      if (event.chat) [chatId, sessionMode] = [event.chat, "live"];
      if (ready) endOfAgent();
      else loseChat();
      entry("warning", "Session interrupted", "inspect before retrying", event.message);
      setStatus("Interrupted", "Your next message starts the agent again");
      controls();
      break;
    case "closed":
      // The person ended it, or the link of this page did not last longer.
      ended = finishing || event.link_ended === true;
      endOfAgent();
      if (ended) setStatus("Session ended", safe(event.message));
      else setStatus(restingLabel(), "Your next message starts the agent again");
      controls();
      break;
    case "not_open":
      // Closed on the server, as chats are that rest. What was said in it is saved.
      chatId = seen = null;
      if (takeId) joinHere();
      else {
        loseChat();
        setStatus("Not started", "Your next message starts the agent");
      }
      controls();
      break;
    case "caught_up":
      catchUp(event);
      break;
  }
}

/** The agent of the chat ended, or was stopped at once: nothing of its turn goes on. */
function endOfAgent() {
  resetStreaming();
  finalizeActiveToolRows();
  settleActivity();
  active = stopping = finishing = false;
  question = answerLine = null;
  drawQuestion();
  giveUp((message) => message.isSent);
}

/** The page has everything that was said until now. */
function catchUp({ working, seen: newest, taken }) {
  const isWorking = working === true;
  catchingUp = false;
  // A chat that nothing was said in has a number too.
  seen = newest ?? seen ?? 0;
  retryDelay = RETRY_FIRST_MS;
  const wasStopping = stopping;
  active = isWorking;
  // What was said first may not be told any more.
  if (startMissing) firstSent = true;
  if (!isWorking) {
    resetStreaming();
    finalizeActiveToolRows();
    settleActivity();
    stopping = false;
  }
  findLost(taken);
  // An agent that has nothing to do has no message either: it ended before it took them.
  if (!isWorking) giveUp((message) => message.isSent);
  if (question) setStatus(...waitingWords());
  else if (wasStopping && isWorking) setStatus("Stopping", "Waiting for the agent to stop");
  else setStatus(isWorking ? "Working" : restingLabel(), isWorking ? "The agent is processing your task" : "Waiting for your next instruction");
  controls();
  loadAfterTurn();
}

/** What the page says of an agent that does nothing: that its last turn failed or broke off, if it did. */
const restingLabel = () => (/^(Turn failed|Interrupted)$/.test(statusWords[0]) ? statusWords[0] : "Ready");

/** What the page shows of the project changed with a turn. While the page catches up it is loaded once, at the end. */
function loadAfterTurn() {
  if (catchingUp) return;
  void loadSavedTakes();
  void loadChanges(false);
}

/** Another chat changed files, which the agent here may have read. */
function noteChangedElsewhere({ chat, files, more }) {
  const last = (endOfThread() ?? null)?.previousElementSibling ?? ui.timeline.lastElementChild;
  const before = last?.dataset.changedBy === chat ? JSON.parse(last.dataset.changedFiles) : [];
  if (before.length) {
    last.remove();
    entries -= 1;
  }
  const all = [...new Set([...before, ...files])];
  const other = openChats.find((one) => stateOf(one).chatId === chat);
  const where = other ? `In "${titleOf(other)}"` : "In another chat";
  const rest = all.length > 1 || more ? ` and ${all.length > 1 ? `${all.length - 1} more` : "others"}` : "";
  const row = entry(
    "warning",
    `Another chat changed ${safe(all[0])}${rest}`,
    "changed elsewhere",
    `${where}: ${all.map(safe).join(", ")}${more ? ", and more" : ""}. An edit by the agent here keeps that change, or is refused until it has read the file again.`,
  );
  Object.assign(row.dataset, { changedBy: chat, changedFiles: JSON.stringify(all) });
}

async function bootStandaloneBrowserOs() {
  standaloneBrowserOs = true;
  sessionMode = "browser_os";
  await window.RecodeBrowserOS?.installStandaloneFetch();
  connected = true;
  ready = true;
  if (ui["connection"]) ui["connection"].className = "connection ready";
  if (ui["connection-text"]) ui["connection-text"].textContent = "Browser OS";
  if (ui["brand-subtitle"]) {
    ui["brand-subtitle"].textContent = "Web";
    ui["brand-subtitle"].hidden = false;
  }
  if (ui["workspace-name"]) ui["workspace-name"].textContent = "Workspace";
  if (ui.project) {
    ui.project.textContent = shortProjectLabel("browser-opfs://workspace");
    ui.project.title = "browser-opfs://workspace";
  }
  if (ui.model) ui.model.textContent = "WebGPU + recode-wasm";
  if (ui["perm-label"]) ui["perm-label"].textContent = "This project";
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
    // The rest of this script runs first.
    await null;
    if (takeUpChats()) return;
    // A fresh link opens the session; a reload offers the resume protocol, which the server
    // accepts only for a live session.
    void joinBy(connectSocket([linkToken ? `recode-v1.${authToken}` : `recode-v1r.${authToken}`]));
    return;
  }

  try {
    const res = await fetch("/api/auth", { credentials: "same-origin" });
    const ct = res.headers.get("content-type") || "";
    if (res.ok && ct.includes("application/json")) {
      const data = await res.json();
      if (data && data.authenticated === true) {
        void joinBy(connectSocket(["recode-v1"]));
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
  noneOpt.textContent = "The same model";
  sel.append(noneOpt);

  const seen = new Set();
  const addOpt = (provider, model, suffix) => {
    if (!provider || !model) return;
    const key = `${provider}::${model}`;
    if (seen.has(key)) return;
    seen.add(key);
    const opt = document.createElement("option");
    opt.value = key;
    opt.textContent = safe(suffix ? `${provider} / ${model}, ${suffix}` : `${provider} / ${model}`);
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
  if (!route || !route.chosen_mode) return "Nothing was sent in Auto yet.";
  const chosen = { rush: "Fast", deep: "Plan", smart: "Standard" }[route.chosen_mode] || route.chosen_mode.replace(/^./, (first) => first.toUpperCase());
  const by = { "strands-decider": "by the router", "strands-decider-low-confidence": "by simple rules, as the router was not sure" }[route.source] || "by simple rules";
  return `The last message went to ${chosen}, chosen ${by}.`;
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
    pill.textContent = reachable ? "Your router" : "Simple rules";
    pill.className = reachable ? "provider-badge connected" : "provider-badge";
  }
  if (ui["decider-url-input"]) {
    // Nobody set the usual address, so without an answer from there it is only an example.
    const { url = "", reachable } = data.decider || {};
    ui["decider-url-input"].value = !reachable && url === ui["decider-url-input"].placeholder ? "" : url;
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

  const programs = ui["cli-worker-select"];
  for (const { id, name, installed } of Array.isArray(data.cli_workers) ? data.cli_workers : []) {
    const choice = Array.from(programs?.options || []).find((one) => one.value === id);
    if (!choice) continue;
    choice.disabled = !installed;
    choice.textContent = safe(installed ? name : `${name}, not on this computer`);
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
    setOrchConfigFeedback("Saving…");
    const res = await fetch("/api/orchestrator/config", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(payload),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setOrchConfigFeedback(data.message || `Not saved: the dashboard answered ${res.status}.`, "error");
      return;
    }
    renderOrchestratorConfig(data);
    setOrchConfigFeedback("Saved.", "ok");
  } catch {
    setOrchConfigFeedback("Not saved: the dashboard did not answer.", "error");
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
