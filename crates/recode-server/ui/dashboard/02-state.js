
let socket;
let connected = false;
/** Whether the socket opened once: a later close is a dropped connection, not a missing link. */
let hadSessionConnection = false;
let ready = false;
let authChecked = false;
let sessionMode = "unknown";
let activeOrchestrator = "smart";
let activeFrontierPair = null;
let activeEffort = "default";
globalThis.__recodeSessionPrefs = { mode: activeOrchestrator, effort: activeEffort };
let pendingEditor = null;
let loadedThemes = [];
let loadedMods = { presets: [], riffs: [] };
let activeThemeId = "prism";
let activeFontOverride = null;
let showAsciiBanner = true;
let sandboxPresets = [];
let selectedSandboxPreset = "quick";
let activeSandboxInfo = null;
let sandboxRunning = false;
let sandboxBusy = false;
const DEFAULT_SUBTITLE = "Local";
const DEFAULT_EMPTY_TITLE = "What are we building?";
const DEFAULT_PLACEHOLDER = "Ask anything… (/ commands, @ files)";
const FONT_LABELS = {
  "clean-sans": "Clean sans",
  geometric: "Geometric",
  editorial: "Editorial",
  "studio-mono": "Studio mono",
};
const HEX_COLOR_RE = /^#[0-9a-fA-F]{6}$/;
let receiptTracker = new globalThis.WorkReceipt();
let firstSent = false;
let active = false;
/** Whether the key that sent the message already chose steer or queue. */
let deliveryChosenByKey = false;
let standaloneBrowserOs = false;
let finishing = false;
let ended = false;
let question = null;
let answerLine = null;
let linesSent = 0;
let entries = 0;
let trimmed = false;
/** Whether the server did not send the beginning of this conversation: it is long, and was opened again. */
let startMissing = false;
/** What the message of a row said, as it was written. The row shows it drawn, and only the start of a very long one. */
const writtenText = new WeakMap();
/** The messages that the page had no room for any more, oldest first. */
let olderMessages = [];
let availableModels = [];
let pendingAction = null;
let currentView = "session";
let inspectorPinned = null;
let providersState = null;
let orchConfigState = null;
let lastAutoRoute = null;
let workspacesState = null;
let changesState = null;
let onboardingDismissed = false;
let autoMainChatCheckedOnce = false;
let latestMainTakeId = null;
let liveFeedInitialized = false;
let themeFilter = "all";
let backdropEnabled = true;
/** Live wallpaper controller, set once the page has its API headers. */
let wallpaper = null;
let sceneTimeOverride = "auto";
let latestMeterSnapshot = { pct: "--", tokens: "0", cost: "$0.00" };
let currentPermissionMode = "workspace";
let selectedCliTool = "claude";
let selectedCliMode = "turn";
let cliRunning = false;
let cliPollTimer = null;
let activeThreadTitle = "";
let toolRowMap = new Map();

/* A turn's steps (thinking, tool calls and info notices) gather into one activity group: a
   live line while the turn works, a closed "View activity" row once the reply starts. The
   wording and the group live in chat-activity.js; this file decides when each happens. */
const chatActivity = window.RecodeChatActivity;
let openActivity = null;
/** Most messages and steps kept in the thread; older ones are dropped from the page. */
const MAX_TIMELINE_ENTRIES = 400;

/** The turn's open activity group, started if there is none. */
function openActivityGroup() {
  if (openActivity?.isConnected && chatActivity.isOpenGroup(openActivity)) return openActivity;
  openActivity = chatActivity.createGroup(document);
  ui.timeline.insertBefore(openActivity, globalThis.endOfThread?.() ?? typingIndicatorEl());
  return openActivity;
}

/** Ends the open group's live line. Its steps stay one click away. */
function settleActivity() {
  if (openActivity?.isConnected) chatActivity.settle(openActivity);
  openActivity = null;
}

function writeToolStep(row, name, input, phase) {
  chatActivity.writeStep(row, { kind: "tool", ...chatActivity.describeStep(name, input, phase) });
}

function writeThinkingStep(row, thought, running) {
  chatActivity.writeStep(row, {
    kind: "thinking",
    phase: running ? "running" : "done",
    verb: running ? "Thinking" : "Thought",
    target: chatActivity.thoughtHeadline(thought),
    detail: "",
    mono: false,
  });
}

/** A tool step's details: what it was asked to do, then what came back. */
function fillToolDetail(detailWrap, input, result, diffObj) {
  detailWrap.replaceChildren();
  const command = typeof input?.command === "string" ? input.command : "";
  const asked =
    command || (input && Object.keys(input).length ? JSON.stringify(input, null, 2) : "");
  if (asked) {
    const pre = document.createElement("pre");
    pre.className = command ? "activity-pre activity-input activity-command" : "activity-pre activity-input";
    pre.textContent = displayText(asked);
    detailWrap.append(pre);
  }
  if (diffObj && diffObj.kind === "diff" && typeof diffObj.unified === "string") {
    const diffEl = document.createElement("div");
    diffEl.className = "entry-body";
    diffEl.append(renderDiff(diffObj));
    detailWrap.append(diffEl);
  }
  if (result) {
    const pre = document.createElement("pre");
    pre.className = "activity-pre";
    pre.textContent = displayText(result);
    detailWrap.append(pre);
  }
}

/* Images in messages: see chat-images.js. A sent message carries each image's path; the page
   shows the picture, from its own upload when it has one, else read back from the server. */
const chatImages = window.RecodeChatImages;
/** Images kept in memory for showing again, newest last. */
const MAX_SHOWN_IMAGES = 40;
/** Most images attached to one message: the agent passes at most 4 to the model. */
const MAX_PENDING_IMAGES = 4;
const shownImages = new Map();

function rememberImage(name, dataUrl) {
  shownImages.delete(name);
  shownImages.set(name, dataUrl);
  if (shownImages.size > MAX_SHOWN_IMAGES) shownImages.delete(shownImages.keys().next().value);
}

function blobToDataUrl(blob) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result || ""));
    reader.onerror = () => reject(reader.error || new Error("The image could not be read."));
    reader.readAsDataURL(blob);
  });
}

/** Sets `img` to the attachment `name`. When it cannot be shown, says so in its place. */
async function showAttachmentImage(img, name) {
  const known = shownImages.get(name);
  if (known) {
    img.src = known;
    return;
  }
  try {
    const res = await fetch(`/api/attachments/${encodeURIComponent(name)}`, {
      credentials: "same-origin",
      headers: apiHeaders(),
    });
    if (!res.ok) throw new Error(res.status === 404 ? "it is no longer in the project" : `HTTP ${res.status}`);
    const dataUrl = await blobToDataUrl(await res.blob());
    rememberImage(name, dataUrl);
    img.src = dataUrl;
  } catch (error) {
    const button = img.closest(".entry-att");
    if (!button) return;
    button.classList.add("is-missing");
    button.disabled = true;
    button.replaceChildren(document.createTextNode(`Image not shown: ${error.message || "unreadable"}`));
  }
}

function openImageViewer(src, name) {
  chatImages.openViewer(document, src, name, (imageSrc, imageName) => {
    chatImages.copyImage(imageSrc).then(
      () => showMagicToast("Copied image", safe(imageName), "ok"),
      (error) => showMagicToast("Could not copy the image", safe(error.message), ""),
    );
  });
}

function insertTimelineCard(card) {
  if (!card) return;
  settleActivity();
  ui.timeline.insertBefore(card, globalThis.endOfThread?.() ?? typingIndicatorEl());
  if (++entries > MAX_TIMELINE_ENTRIES) trimOldestEntry();
  scrollIfFollowing(timelineFollowing);
}

const newMediaTracker = () => globalThis.RecodeChatMedia?.createSessionTracker({
  resolveTicket: (path) =>
    fetch("/api/media/ticket", { method: "POST", credentials: "same-origin", headers: { ...apiHeaders(), "Content-Type": "application/json" }, body: JSON.stringify({ path }) })
      .then((r) => r.json())
      .then((d) => { if (!d?.ok) throw new Error(d?.error || "unavailable"); return d; }),
  fetchRecent: (sinceMs) =>
    fetch("/api/media/recent", { method: "POST", credentials: "same-origin", headers: { ...apiHeaders(), "Content-Type": "application/json" }, body: JSON.stringify({ since_ms: sinceMs }) })
      .then((r) => (r.ok ? r.json() : { items: [] }))
      .then((d) => d.items || []),
  onOpenImage: (src, name) => openImageViewer(src, name),
  onPathClick: (path) => { navigator.clipboard?.writeText(path).then(() => showMagicToast("Copied path", safe(path), "ok")).catch(() => {}); },
  onAttachFrame: (file, info) => {
    attachImageFile(file);
    if (info?.formattedTime && ui.prompt && !ui.prompt.value.trim()) { ui.prompt.value = `Inspect frame ${info.formattedTime} of ${info.path}: `; controls(); }
    ui.prompt?.focus();
  },
  onNotify: (title, detail) => showMagicToast(safe(title), safe(detail), ""),
});
let chatMediaTracker = (globalThis.recodeChatMediaTracker = newMediaTracker());

/** Unplugged mode's meter line after a step, as the model reads it: `[meter] step 3 · …`. */
const METER_PREFIX = /^\[meter\]\s*/;

/** Info notices, such as a retry, are steps. A warning or an error stays in plain sight. A meter
    line is a step too, and the latest one also shows above the message box. */
function showNotice(level, text) {
  if (METER_PREFIX.test(text)) {
    const meter = text.replace(METER_PREFIX, "");
    // The latest line stays in view above the composer; every line stays in the activity.
    if (ui["unplugged-meter"]) {
      ui["unplugged-meter"].textContent = `meter · ${meter}`;
      ui["unplugged-meter"].hidden = false;
    }
    const row = entry("tool", "Meter", "unplugged", meter);
    chatActivity.writeStep(row, { kind: "note", ...chatActivity.describeNote(meter, "info") });
    return;
  }
  if (level === "warn" || level === "error") {
    entry("warning", "Session", level === "error" ? "error" : "warning", text);
    if (/\bThe agent waits\b/.test(text)) streaming.waits = true;
    syncTypingIndicator();
    return;
  }
  if (/^The model answers again after\b/.test(text)) endWait();
  const row = entry("tool", "Session", level || "info", text);
  chatActivity.writeStep(row, { kind: "note", ...chatActivity.describeNote(text, level) });
}

function setActiveThreadTitle(rawText) {
  const clean = safe(rawText || "").replace(/\s+/g, " ").trim();
  if (!clean || activeThreadTitle) return;
  activeThreadTitle = clean.length > 52 ? `${clean.slice(0, 49)}…` : clean;
  if (currentView === "session" && ui["breadcrumb-view"]) {
    ui["breadcrumb-view"].textContent = activeThreadTitle;
  }
  globalThis.drawOpenChats?.();
}

function formatRelativeAge(tsMs) {
  const n = Number(tsMs || 0);
  if (!Number.isFinite(n) || n <= 0) return "";
  const secs = Math.max(1, Math.floor((Date.now() - n) / 1000));
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h`;
  return `${Math.floor(hrs / 24)}d`;
}

const LAYOUT_STORAGE_KEY = "recode.layout.v1";
const LAYOUT_DEFAULTS = {
  railWidth: 224,
  railCollapsed: false,
  inspectorWidth: 256,
  inspectorPinned: null,
  splitView: null,
  splitRatio: 52,
  fieldRatio: 60,
};
let layoutState = loadLayoutState();
inspectorPinned = layoutState.inspectorPinned;
let cmdkItems = [];
let cmdkActiveIndex = 0;

function clampNumber(val, min, max, fallback) {
  const n = Number(val);
  if (!Number.isFinite(n)) return fallback;
  return Math.min(max, Math.max(min, Math.round(n)));
}

function loadLayoutState() {
  try {
    const raw = window.localStorage?.getItem(LAYOUT_STORAGE_KEY);
    if (!raw) return { ...LAYOUT_DEFAULTS };
    const parsed = JSON.parse(raw);
    const validViews = new Set(["session", "sessions", "swarm", "sandbox", "cli", "field", "files", "pressings"]);
    // Field was called Aside: layouts saved then name its view "aside" and its width asideRatio.
    const splitView = parsed.splitView === "aside" ? "field" : parsed.splitView;
    return {
      railWidth: clampNumber(parsed.railWidth, 176, 360, LAYOUT_DEFAULTS.railWidth),
      railCollapsed: Boolean(parsed.railCollapsed),
      inspectorWidth: clampNumber(parsed.inspectorWidth, 220, 440, LAYOUT_DEFAULTS.inspectorWidth),
      inspectorPinned: typeof parsed.inspectorPinned === "boolean" ? parsed.inspectorPinned : null,
      splitView: validViews.has(splitView) ? splitView : null,
      splitRatio: clampNumber(parsed.splitRatio, 28, 72, LAYOUT_DEFAULTS.splitRatio),
      fieldRatio: clampNumber(parsed.fieldRatio ?? parsed.asideRatio, 35, 75, LAYOUT_DEFAULTS.fieldRatio),
    };
  } catch {
    return { ...LAYOUT_DEFAULTS };
  }
}

function saveLayoutState() {
  try {
    window.localStorage?.setItem(
      LAYOUT_STORAGE_KEY,
      JSON.stringify({
        ...layoutState,
        inspectorPinned,
      }),
    );
  } catch {
    // Ignore storage quota/private mode errors.
  }
}
let cliLastOutputText = "";
let slashSuggestions = [];
let slashActiveIndex = 0;

const PROMPT_HISTORY_KEY = "recode.promptHistory.v1";
let promptHistory = loadPromptHistory();
let promptHistoryCursor = -1;
let promptHistoryDraft = "";

function loadPromptHistory() {
  try {
    const raw = window.localStorage?.getItem(PROMPT_HISTORY_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed)
      ? parsed.filter((item) => typeof item === "string" && item.trim()).slice(-50)
      : [];
  } catch {
    return [];
  }
}

function recordPromptHistory(text) {
  const clean = String(text || "").trim();
  if (!clean) return;
  if (promptHistory[promptHistory.length - 1] !== clean) {
    promptHistory.push(clean);
    if (promptHistory.length > 50) {
      promptHistory = promptHistory.slice(-50);
    }
    try {
      window.localStorage?.setItem(PROMPT_HISTORY_KEY, JSON.stringify(promptHistory));
    } catch {
      // Ignore storage quota/private mode errors.
    }
  }
  promptHistoryCursor = -1;
  promptHistoryDraft = "";
}

function stepPromptHistory(direction) {
  const ta = ui.prompt;
  if (!ta || promptHistory.length === 0) return false;
  if (direction < 0) {
    if (promptHistoryCursor === -1) {
      promptHistoryDraft = ta.value;
      promptHistoryCursor = promptHistory.length - 1;
    } else if (promptHistoryCursor > 0) {
      promptHistoryCursor -= 1;
    }
    ta.value = promptHistory[promptHistoryCursor] || "";
  } else {
    if (promptHistoryCursor === -1) return false;
    if (promptHistoryCursor + 1 < promptHistory.length) {
      promptHistoryCursor += 1;
      ta.value = promptHistory[promptHistoryCursor] || "";
    } else {
      promptHistoryCursor = -1;
      ta.value = promptHistoryDraft;
    }
  }
  const endPos = ta.value.length;
  ta.setSelectionRange(endPos, endPos);
  syncPromptRows();
  controls();
  syncBangShellState();
  return true;
}
let fieldState = null;
let fieldPendingWebMcpCall = null;
let timelineFollowing = true;

/* Typing indicator: one row kept at the end of the thread while the agent works. Its label
   says what the agent is doing (thinking, then writing) so a busy turn never looks idle. */
const TYPING_LABELS = { thinking: "Thinking", writing: "Writing", waiting: "Waiting" };
let typingIndicator = null;

/** @returns {HTMLElement | null} the indicator row when it is in the thread */
function typingIndicatorEl() {
  return typingIndicator && typingIndicator.parentNode === ui.timeline ? typingIndicator : null;
}

function buildTypingIndicator() {
  const row = document.createElement("div");
  row.className = "typing-indicator";
  row.setAttribute("role", "status");
  row.setAttribute("aria-live", "polite");
  const dots = document.createElement("span");
  dots.className = "typing-dots";
  dots.setAttribute("aria-hidden", "true");
  dots.append(...[0, 1, 2].map(() => document.createElement("i")));
  const label = document.createElement("span");
  label.className = "typing-label";
  row.append(dots, label);
  return row;
}

/** The agent does not wait for the model any more: it answers, or what it asked for runs. */
function endWait() {
  if (!streaming.waits) return;
  streaming.waits = false;
  syncTypingIndicator();
}

/** Show the indicator while a turn runs, labelled by what is streaming right now. While the line is down it says that:
    what the agent does meanwhile is not known. */
function syncTypingIndicator() {
  const busy = active && (connected || joinsAgain()) && !ended;
  if (!busy) {
    typingIndicatorEl()?.remove();
    settleActivity();
    return;
  }
  if (!typingIndicator) typingIndicator = buildTypingIndicator();
  const writing = Boolean(streaming.textEl);
  const label = !connected
    ? "Connecting again"
    : stopping
      ? "Stopping"
      : TYPING_LABELS[streaming.waits ? "waiting" : writing ? "writing" : "thinking"];
  const labelEl = typingIndicator.querySelector(".typing-label");
  if (labelEl.textContent !== label) labelEl.textContent = label;
  typingIndicator.classList.toggle("is-writing", writing && connected && !stopping);
  if (!typingIndicatorEl()) {
    const follow = timelineFollowing;
    ui["empty-state"].hidden = true;
    ui.timeline.insertBefore(typingIndicator, globalThis.firstWaitingRow?.() ?? null);
    scrollIfFollowing(follow);
  }
}

/* Keep the newest message in view as it grows, unless the reader scrolled up to read. */
/* Rows can also change size without any DOM change (a reply re-rendered as Markdown, the frame
   shrinking when a status bar appears above it), so sizes are watched as well as nodes. */
let followFrame = 0;
const prefersReducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");

function followToBottom() {
  if (!timelineFollowing || followFrame) return;
  followFrame = window.requestAnimationFrame(() => {
    followFrame = 0;
    if (!timelineFollowing) return;
    ui.timeline.scrollTo({
      top: ui.timeline.scrollHeight,
      behavior: prefersReducedMotion.matches ? "auto" : "smooth",
    });
  });
}

/** Each open chat has a thread of its own. Only the one on the screen has an end to follow. Gives what ends that. */
function followThread(thread) {
  readThread(thread);
  const follow = () => { if (thread === ui.timeline) followToBottom(); };
  const sizes = new ResizeObserver((drawn) => {
    // The browser knows its height now, and need not lay it out while it is out of sight. A guess would put the reader
    // in another place when the chat comes back.
    for (const { target, contentRect } of drawn) {
      const isWhole = target !== thread && contentRect.height > 0 && !target.classList.contains("streaming");
      if (isWhole) target.classList.add("is-measured");
    }
    follow();
  });
  sizes.observe(thread);
  const changes = new MutationObserver((records) => {
    for (const record of records) {
      for (const node of record.addedNodes) {
        if (node instanceof Element && node.parentNode === thread) sizes.observe(node);
      }
      for (const node of record.removedNodes) {
        if (node instanceof Element) sizes.unobserve(node);
      }
    }
    follow();
  });
  changes.observe(thread, { childList: true, subtree: true, characterData: true });
  return () => {
    sizes.disconnect();
    changes.disconnect();
  };
}

/** `waits`: the agent said that it waits for the model, which has not answered since. */
const nothingStreaming = () => ({
  waits: false, thinkingEl: null, thinkingBody: null, thinkingText: "", dirtyThinking: false,
  textEl: null, textBody: null, textContent: "", dirtyText: false, rafId: 0,
});
let streaming = nothingStreaming();

function scheduleIdle(fn) {
  if (typeof window.requestIdleCallback === "function") {
    window.requestIdleCallback(fn, { timeout: 400 });
  } else {
    window.setTimeout(fn, 120);
  }
}

const UNSAFE_CHAR_RE = /[\u0000-\u0008\u000B-\u001F\u007F-\u009F\u2028\u2029\p{Cf}\p{Cs}]/gu;
function safe(value) {
  const raw = String(value ?? "");
  UNSAFE_CHAR_RE.lastIndex = 0;
  if (!UNSAFE_CHAR_RE.test(raw)) return raw;
  UNSAFE_CHAR_RE.lastIndex = 0;
  return raw.replace(UNSAFE_CHAR_RE, (ch) => `\\u{${ch.codePointAt(0).toString(16).padStart(4, "0")}}`);
}

function displayText(value, limit = 32000) {
  const raw = String(value ?? "");
  const text = safe(raw.length > limit ? raw.slice(0, limit + 1) : raw);
  return text.length > limit
    ? `${text.slice(0, limit)}\n\n[Display shortened; this is not a complete result.]`
    : text;
}

/** What the server knows the chat at hand by. One that is not open there has a name that no chat has: a request that
    names none is about the chat that was opened last. */
function chatName() {
  return chatId ?? (sessionMode === "live" ? "none" : "");
}

function apiHeaders(isJson = false) {
  const headers = {};
  if (authToken) headers.Authorization = `Bearer ${authToken}`;
  // Which of the open chats a request is about.
  if (chatName()) headers["x-recode-chat"] = chatName();
  if (isJson) headers["Content-Type"] = "application/json";
  return headers;
}

function createEntryIconSvg(kind) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("width", "14");
  svg.setAttribute("height", "14");
  svg.setAttribute("viewBox", "0 0 20 20");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.8");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");

  const add = (tag, attrs) => {
    const el = document.createElementNS(ns, tag);
    for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
    svg.append(el);
  };

  if (kind === "user") {
    add("circle", { cx: "10", cy: "7", r: "3.2", fill: "currentColor", "fill-opacity": "0.14" });
    add("path", { d: "M4.5 16.5c1.1-2.5 3.1-3.8 5.5-3.8s4.4 1.3 5.5 3.8" });
  } else if (kind === "assistant") {
    add("polygon", {
      points: "10,2.6 16.2,6.2 16.2,13.8 10,17.4 3.8,13.8 3.8,6.2",
      fill: "currentColor",
      "fill-opacity": "0.14",
    });
    add("path", { d: "M7.5 13V7h3a2 2 0 0 1 0 4h-3M10.2 11l2.4 2" });
  } else if (kind === "thinking") {
    add("circle", { cx: "10", cy: "10", r: "6.5", fill: "currentColor", "fill-opacity": "0.12" });
    add("path", { d: "M10 6.5v3.8l2.5 1.5" });
  } else if (kind === "warning") {
    add("path", {
      d: "M10 3L17 16H3L10 3z",
      fill: "currentColor",
      "fill-opacity": "0.15",
    });
    add("path", { d: "M10 8.5v3.4M10 14h.01" });
  } else {
    add("rect", {
      x: "3.2",
      y: "4",
      width: "13.6",
      height: "12",
      rx: "2.4",
      fill: "currentColor",
      "fill-opacity": "0.12",
    });
    add("path", { d: "M6.5 8.5L9 10.3l-2.5 1.7M10.5 12h3" });
  }
  return svg;
}

function flushStreamingNow() {
  if (streaming.rafId) {
    window.cancelAnimationFrame(streaming.rafId);
    streaming.rafId = 0;
  }
  const follow = timelineFollowing;
  let mutated = false;
  if (streaming.dirtyThinking && streaming.thinkingText) {
    streaming.dirtyThinking = false;
    if (!streaming.thinkingEl) {
      streaming.thinkingEl = entry(
        "thinking",
        "Thought",
        "reasoning",
        streaming.thinkingText,
      );
      streaming.thinkingEl.classList.add("streaming");
      streaming.thinkingBody = streaming.thinkingEl.querySelector(".entry-body");
      writeThinkingStep(streaming.thinkingEl, streaming.thinkingText, true);
    } else if (streaming.thinkingBody) {
      writeOver(streaming.thinkingBody.firstChild, displayText(streaming.thinkingText));
      const headline = chatActivity.thoughtHeadline(streaming.thinkingText);
      if (streaming.thinkingEl.dataset.stepTarget !== headline) {
        writeThinkingStep(streaming.thinkingEl, streaming.thinkingText, true);
      }
      mutated = true;
    }
  }
  if (streaming.dirtyText && streaming.textContent) {
    streaming.dirtyText = false;
    if (!streaming.textEl) {
      streaming.textEl = entry(
        "assistant",
        "Recode",
        "agent",
        streaming.textContent,
        "",
        { markdown: true },
      );
      streaming.textEl.classList.add("streaming");
      streaming.textBody = streaming.textEl.querySelector(".entry-body");
      syncTypingIndicator();
    } else if (streaming.textBody) {
      writeReply(streaming.textEl, streaming.textContent);
      mutated = true;
    }
  }
  if (mutated) {
    scrollIfFollowing(follow);
  }
}

/** The answer starts over: what is shown of it so far is not part of it. */
function takeBackStreaming() {
  for (const row of [streaming.thinkingEl, streaming.textEl].filter((one) => one?.isConnected)) {
    const group = row.closest(".activity-group");
    row.remove();
    entries -= 1;
    if (group?.querySelector(".activity-group-steps > .entry")) chatActivity.render(group);
    else group?.remove();
  }
  streaming = nothingStreaming();
  syncTypingIndicator();
}

function resetStreaming() {
  flushStreamingNow();
  if (streaming.thinkingEl) {
    streaming.thinkingEl.classList.remove("streaming");
    writeThinkingStep(streaming.thinkingEl, streaming.thinkingText, false);
  }
  if (streaming.textEl) streaming.textEl.classList.remove("streaming");
  streaming = {
    waits: false, thinkingEl: null, thinkingBody: null, thinkingText: "", dirtyThinking: false,
    textEl: null, textBody: null, textContent: "", dirtyText: false, rafId: 0,
  };
}
