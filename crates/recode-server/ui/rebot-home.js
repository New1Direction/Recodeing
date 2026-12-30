"use strict";
// Home: where work starts and where it is picked up again. Its message box is the chat's, and what is typed there begins
// a chat of its own. A part that has nothing to say is not drawn. Also the Tools folder of the side bar.
(() => {
  const TOOLS_KEY = "recode.rail.tools.open";
  const HOME_POLL_MS = 5000;
  const TOOL_NAV_IDS = ["nav-walkaway", "nav-swarms", "nav-pressings", "nav-swarm", "nav-sandbox", "nav-field", "nav-cli", "nav-labs"];
  // Where a task from Home can run. `starts` says what the button does.
  const WAYS = {
    chat: { label: "Chat", starts: "Send, in a new chat", asks: "Describe a task or ask a question" },
    walkaway: { label: "Background", starts: "Set up the background run", asks: "Describe a task to do in the background, in a copy of this project" },
    swarm: { label: "Swarm", starts: "Start the swarm", asks: "Describe a goal for several agents, each in a copy of its own" },
    orb: { label: "Remote agent", starts: "Set up the remote agent", asks: "Describe a task for an agent on another computer. This one can be closed" },
  };
  // How a run, a swarm or a remote agent stands. A state that this page does not know is shown as it came.
  const STANDS = {
    running: "Working", resumed: "Working", working: "Working", provisioning: "Starting", queued: "Waiting to start",
    waiting: "Waiting for you", fuse_blown: "At its spending limit", idle: "Idle", done: "Finished", completed: "Finished",
    stopped: "Stopped", failed: "Failed",
  };
  function standing(status) {
    const word = String(status || "unknown").toLowerCase();
    return STANDS[word] || `${word.charAt(0).toUpperCase()}${word.slice(1).replaceAll("_", " ")}`;
  }
  /** A Walk Away run for the cards: its state, whether it is at work, and what it spent of its ceiling. */
  function describeRun(run) {
    const state = run.state || "unknown";
    const tone = { COMPLETED: "ok", FUSE_BLOWN: "wait" }[state] || "run";
    const { text } = globalThis.RecodeDollars;
    const spend = `${text(run.fuse?.spent_micro_usd)} / ${text(run.fuse?.cap_micro_usd, "exact")}`;
    return { state, tone, active: state === "RUNNING" || state === "RESUMED", spend };
  }
  globalThis.RecodeHomeRuns = { describe: describeRun };
  let homeOpen = false, pollTimer = null, sheetEl = null, cloudAvailable = null, runMode = "chat", draftText = "";

  function isCloudHost() {
    try {
      if (location.protocol === "https:") return true;
      const h = (location.hostname || "").toLowerCase();
      return Boolean(h && h !== "127.0.0.1" && h !== "localhost" && h !== "::1" && h !== "[::1]");
    } catch { return false; }
  }

  function openFolderChooser() {
    const bridge = globalThis.window?.webkit?.messageHandlers?.recodeWindow;
    if (bridge?.postMessage) { bridge.postMessage({ action: "chooseProject" }); return; }
    document.getElementById("workspace-trigger")?.click();
  }

  const token = () => { try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; } };
  const withToken = (url) => { const t = token(); return t ? `${url}${url.includes("?") ? "&" : "?"}token=${encodeURIComponent(t)}` : url; };

  async function api(method, path, body) {
    const headers = {};
    const tok = token();
    if (tok) headers.Authorization = `Bearer ${tok}`;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await fetch(path, { method, credentials: "same-origin", headers, body: body !== undefined ? JSON.stringify(body) : undefined });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw Object.assign(new Error(data.error || data.message || `Request failed (${res.status})`), { status: res.status });
    return data;
  }

  // Marks an element as part of a labs feature: hidden until the labs switch is on (labs.js).
  const labsOnly = (el) => { el.dataset.labs = ""; return el; };
  function make(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined && text !== null) node.textContent = String(text);
    return node;
  }

  function btn(label, cls, onClick, ariaLabel) {
    const node = make("button", cls || "button quiet", label);
    node.type = "button";
    if (ariaLabel) node.setAttribute("aria-label", ariaLabel);
    if (onClick) node.addEventListener("click", () => onClick(node));
    return node;
  }

  const pill = (text, tone) => make("span", `bots-pill${tone ? ` tone-${tone}` : ""}`, text);

  function extLink(label, href, cls, ariaLabel) {
    const a = Object.assign(make("a", cls || "button primary", label), { href, target: "_blank", rel: "noopener noreferrer" });
    if (ariaLabel) a.setAttribute("aria-label", ariaLabel);
    return a;
  }

  function field(placeholder, opts = {}) {
    const input = make(opts.textarea ? "textarea" : "input", "rebot-input");
    if (!opts.textarea) input.type = opts.type || "text";
    for (const k of ["rows", "min", "max", "required"]) if (opts[k]) input[k] = opts[k];
    input.placeholder = placeholder;
    input.setAttribute("aria-label", opts.label || placeholder);
    return input;
  }

  /** A model as the message box names it, without where it comes from. */
  function modelName(model) {
    const id = String(model || "").split("/").pop();
    return typeof friendlyModelName === "function" ? friendlyModelName(id) : id;
  }
  const age = (ms) => (typeof formatRelativeAge === "function" ? formatRelativeAge(ms) : "");

  function closeSheet() {
    if (sheetEl) { sheetEl.remove(); sheetEl = null; }
  }

  function openSheet(title, content) {
    closeSheet();
    const wrap = make("div", "rebot-sheet");
    const card = make("div", "rebot-sheet-card");
    const head = make("div", "rebot-sheet-head");
    head.append(make("h3", null, title), btn("✕", "button quiet", closeSheet, "Close"));
    card.append(head, content);
    wrap.append(card);
    wrap.addEventListener("click", (ev) => { if (ev.target === wrap) closeSheet(); });
    document.body.append(wrap);
    sheetEl = wrap;
    card.querySelector("input, textarea, button")?.focus?.();
  }

  async function ensureDefaultBot() {
    const res = await api("POST", "/api/bots/cloud/ensure-bot", {});
    return res?.bot?.id || null;
  }

  function jumpTo(navId) { setHomeActive(false); document.getElementById(navId)?.click(); }
  function putText(box, text) { box.value = text; box.dispatchEvent(new Event("input", { bubbles: true })); }

  /** Sends `text` in a new chat, so that nothing gets between a chat that is open and its agent. */
  function startInChat(text) {
    jumpTo("nav-session");
    if (typeof startNewChat === "function" && sessionMode === "live") startNewChat();
    const prompt = document.getElementById("prompt"), composer = document.getElementById("composer");
    if (!prompt || !composer) return;
    putText(prompt, text);
    if (document.getElementById("send")?.disabled) prompt.focus(); else composer.requestSubmit();
  }

  function startInBackground(text) {
    jumpTo("nav-walkaway");
    if (!text) return;
    const fill = (tries) => {
      const box = document.getElementById("wa-prompt");
      if (!box) { if (tries > 0) setTimeout(() => fill(tries - 1), 100); return; }
      putText(box, text);
      box.focus();
    };
    fill(20);
  }

  function dispatchTask(rawText) {
    const text = String(rawText || "").trim();
    if (!text) return false;
    draftText = "";
    if (runMode === "walkaway") startInBackground(text);
    else if (runMode === "orb") globalThis.RecodeOrbFleet?.open?.(text, "orbs");
    else if (runMode === "swarm") startInChat(/^\/swarm(?:\s|$)/.test(text) ? text : `/swarm ${text}`);
    else startInChat(text);
    return true;
  }

  function readOpenChangesCount() {
    const badge = document.querySelector("#changes-trigger .changes-badge");
    if (!badge || badge.hidden) return 0;
    const n = Number.parseInt(badge.textContent || "0", 10);
    return Number.isFinite(n) && n > 0 ? n : 0;
  }

  function setupToolsFolder() {
    const toggle = document.getElementById("rail-tools-toggle");
    const list = document.getElementById("rail-tools-list");
    if (!toggle || !list) return;
    const setExpanded = (expanded, persist = true) => {
      toggle.setAttribute("aria-expanded", expanded ? "true" : "false");
      list.hidden = !expanded;
      if (persist) { try { localStorage.setItem(TOOLS_KEY, expanded ? "1" : "0"); } catch {} }
    };
    let saved = false;
    try { saved = localStorage.getItem(TOOLS_KEY) === "1"; } catch {}
    setExpanded(saved, false);
    toggle.addEventListener("click", () => setExpanded(toggle.getAttribute("aria-expanded") !== "true", true));
    const obs = new MutationObserver(() => {
      if (TOOL_NAV_IDS.some((id) => document.getElementById(id)?.classList.contains("active"))) setExpanded(true, false);
    });
    obs.observe(list, { subtree: true, attributes: true, attributeFilter: ["class"] });
  }

  function stopPoll() {
    if (pollTimer) { clearInterval(pollTimer); pollTimer = null; }
  }

  function setHomeActive(active) {
    const navHome = document.getElementById("nav-home");
    const homeView = document.getElementById("home-view");
    const views = document.getElementById("workspace-views");
    if (!navHome || !homeView || !views) return;
    homeOpen = active;
    homeView.hidden = !active;
    views.classList.toggle("rebot-home-active", active);
    document.body.classList.toggle("rebot-home-open", active);
    navHome.classList.toggle("active", active);
    navHome.setAttribute("aria-selected", active ? "true" : "false");
    if (!active) { stopPoll(); return; }
    views.classList.remove("wa-active");
    document.body.classList.remove("wa-view-open");
    document.querySelectorAll(".rail-nav .rail-item:not(#nav-home)").forEach((item) => {
      item.classList.remove("active");
      item.setAttribute("aria-selected", "false");
    });
    const crumb = document.getElementById("breadcrumb-view");
    if (crumb) crumb.textContent = "Home";
    document.querySelector(".app-shell")?.classList.remove("mobile-rail-open");
    void refreshHome();
    stopPoll();
    pollTimer = setInterval(() => {
      if (!homeOpen || document.hidden) return;
      if (homeView.contains?.(document.activeElement) || homeView.querySelector?.("details[open]")) return;
      void refreshHome();
    }, HOME_POLL_MS);
  }

  function runSheetForm(form, submitBtn, errEl, work, successTitle) {
    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      errEl.hidden = true;
      submitBtn.disabled = true;
      submitBtn.setAttribute("aria-busy", "true");
      try {
        await work();
        closeSheet();
        if (successTitle) globalThis.RecodeAgentReady?.showOutcome?.(successTitle);
        await refreshHome();
      } catch (e) {
        errEl.textContent = e.message;
        errEl.hidden = false;
      } finally {
        submitBtn.disabled = false;
        submitBtn.removeAttribute("aria-busy");
      }
    });
  }

  function makeFormErr() {
    const err = make("div", "rebot-card-meta");
    err.style.color = "var(--coral)";
    err.hidden = true;
    return err;
  }

  function openNewPortalModal(ports) {
    const form = make("form", "rebot-form");
    const nameIn = field("Preview name (e.g. Checkout App)", { required: true });
    const portIn = field("Dev server port (e.g. 3000 or 5173)", { type: "number", min: "1024", max: "65535", required: true });
    const pills = make("div", "rebot-card-actions");
    for (const p of ports || []) {
      pills.append(btn(`:${p.port}`, "button quiet", () => {
        portIn.value = String(p.port);
        if (!nameIn.value.trim()) nameIn.value = `Dev :${p.port}`;
      }));
    }
    const err = makeFormErr();
    const submit = btn("Open preview link", "button primary");
    submit.type = "submit";
    runSheetForm(form, submit, err, async () => {
      const botId = await ensureDefaultBot();
      if (!botId) throw new Error("Could not set up the assistant.");
      await api("POST", `/api/bots/${encodeURIComponent(botId)}/portals`, { name: nameIn.value.trim(), target_port: Number(portIn.value) });
    }, "Preview link created");
    form.append(nameIn, portIn);
    if (pills.childNodes.length) form.append(make("div", "rebot-card-meta", "Detected listening ports:"), pills);
    form.append(err, submit);
    openSheet("New preview link", form);
  }

  function openNewBoxModal() {
    const form = make("form", "rebot-form");
    const nameIn = field("App name (e.g. Team Dashboard)", { required: true });
    const slugIn = field("URL slug (e.g. dashboard → /box/dashboard/)", { required: true });
    const cmdIn = field("Start command (uses $PORT, e.g. python3 -m http.server $PORT)", { required: true });
    const err = makeFormErr();
    const submit = btn("Create and start app", "button primary");
    submit.type = "submit";
    runSheetForm(form, submit, err, async () => {
      const botId = await ensureDefaultBot();
      if (!botId) throw new Error("Could not set up the assistant.");
      await api("POST", `/api/bots/${encodeURIComponent(botId)}/boxes`, {
        name: nameIn.value.trim(), slug: slugIn.value.trim(), command: cmdIn.value.trim(), auto_start: true,
      });
    }, "Always-on app started");
    form.append(nameIn, slugIn, cmdIn, err, submit);
    openSheet("New always-on app", form);
  }

  function openBoxEditModal(box) {
    const form = make("form", "rebot-form");
    const area = field(`Say how to change ${box.name}…`, { textarea: true, rows: 3, required: true });
    const err = makeFormErr();
    const submit = btn("Send", "button primary");
    submit.type = "submit";
    runSheetForm(form, submit, err, async () => {
      const instruction = area.value.trim();
      if (instruction) await api("POST", `/api/bots/cloud/boxes/${encodeURIComponent(box.slug)}/edit`, { instruction });
    }, `Change sent (${box.name})`);
    form.append(area, err, submit);
    openSheet(`Change ${box.name}`, form);
  }

  async function openEnrollMacModal() {
    try {
      const minted = await api("POST", "/api/bots/cloud/satellites/token", { name: "mac-mini", ttl_secs: 1800 });
      const body = make("div", "rebot-form");
      body.append(
        make("div", "rebot-card-meta", "Run this one-time command on your Mac to connect native macOS/iOS builds over Tailscale:"),
        make("pre", "rebot-code", minted.command || ""),
        btn("Copy command", "button primary", async (b) => {
          try {
            await navigator.clipboard.writeText(minted.command || "");
            b.textContent = "Copied";
            setTimeout(() => { b.textContent = "Copy command"; }, 1600);
          } catch {}
        }),
      );
      openSheet("Connect a Mac for builds", body);
    } catch (e) {
      openSheet("Connect a Mac for builds", make("div", "rebot-card-meta", e.message));
    }
  }

  function makePanel(id, title, headAction, full) {
    const sec = make("section", `rebot-panel${full ? " is-full" : ""}`);
    sec.id = id;
    const head = make("div", "rebot-panel-head");
    head.append(make("h2", null, title));
    if (headAction) head.append(headAction);
    const list = make("div", "rebot-list");
    sec.append(head, list);
    return { sec, list };
  }

  function makeCard(title, badgeText, tone, metaText, actions = []) {
    const card = make("article", "rebot-card");
    const top = make("div", "rebot-card-top");
    top.append(make("div", "rebot-card-title", title));
    if (badgeText) top.append(pill(badgeText, tone));
    card.append(top);
    if (metaText) card.append(make("div", "rebot-card-meta", metaText));
    if (actions.length) {
      const row = make("div", "rebot-card-actions");
      row.append(...actions);
      card.append(row);
    }
    return card;
  }

  /** One line of a list: what it is, what is known about it, and at its end how it stands or how old it is. */
  function row({ title, meta, side, tone, hint }, open) {
    const line = btn("", "home-row", open);
    const end = make("span", "home-row-side", side);
    if (tone) end.dataset.tone = tone;
    line.append(make("span", "home-row-title", title), make("span", "home-row-meta", meta), end);
    if (hint) line.title = hint;
    return line;
  }

  function section(title, rows, ...actions) {
    const sec = make("section", "home-sec");
    const head = make("div", "home-sec-head");
    head.append(make("h2", null, title), ...actions);
    sec.append(head);
    if (rows.length) {
      const list = make("div", "home-rows");
      list.append(...rows);
      sec.append(list);
    }
    return sec;
  }

  const quiet = (label, run, hint) => Object.assign(btn(label, "pill-btn", run), { title: hint || "" });

  function buildVoiceButton(area) {
    const Listener = window.SpeechRecognition || window.webkitSpeechRecognition;
    if (!Listener) return null;
    let hears = null;
    const b = btn("", "pill-btn mic-pill", () => {
      if (hears) { hears.stop(); return; }
      const before = area.value ? `${area.value.trimEnd()} ` : "";
      const now = new Listener();
      Object.assign(now, { lang: navigator.language || "en-US", interimResults: true, continuous: true });
      now.onresult = (ev) => putText(area, before + Array.from(ev.results, (part) => part[0]?.transcript || "").join(""));
      now.onend = now.onerror = () => { hears = null; b.classList.remove("is-recording"); };
      try { now.start(); hears = now; b.classList.add("is-recording"); } catch { hears = null; }
    }, "Voice dictation");
    b.title = "Voice dictation (click to start or stop)";
    const mic = globalThis.rcIcon?.("voice", 16);
    if (mic) b.append(mic);
    return b;
  }

  /** The first steps that an empty chat offers. Here they fill Home's box. */
  function firstSteps(area, openChanges) {
    const steps = make("div", "suggestions home-steps");
    if (openChanges > 0) {
      const what = `Review ${openChanges} ${openChanges === 1 ? "change" : "changes"}`;
      steps.append(btn(what, "suggestion", () => document.getElementById("changes-trigger")?.click()));
    }
    for (const step of document.querySelectorAll("#suggestions .suggestion")) {
      steps.append(btn(step.textContent.trim(), "suggestion", () => { putText(area, step.dataset.prompt || ""); area.focus(); }));
    }
    return steps;
  }

  const STEPS_ON_HOME = 6;
  const shortPath = (path) => String(path || "").replace(/^\/(?:Users|home)\/[^/]+/, "~");

  function chatRow(take) {
    const count = Number(take.message_count || 0);
    const works = take.open?.state === "working";
    return row({
      title: take.title || take.preview || "Saved conversation",
      meta: [modelName(take.model), `${count} ${count === 1 ? "message" : "messages"}`].filter(Boolean).join(", "),
      side: works ? "Working" : age(take.updated_ms || take.created_ms),
      tone: works ? "run" : "",
    }, () => {
      setHomeActive(false);
      if (typeof globalThis.recodeResumeTake === "function") globalThis.recodeResumeTake(take.id);
      else jumpTo("nav-session");
    });
  }

  function folderRow(item) {
    return row({ title: item.name || "Project", meta: shortPath(item.path), side: "", hint: item.path }, async () => {
      if (typeof globalThis.recodeSwitchWorkspace === "function") await globalThis.recodeSwitchWorkspace(item.path);
      else await api("POST", "/api/workspaces/switch", { path: item.path }).catch(() => {});
      await refreshHome();
    });
  }

  function renderLocalSections(shell, ws, takes) {
    if (takes.length) {
      shell.append(section("Recent chats", takes.slice(0, STEPS_ON_HOME).map(chatRow), quiet("All chats", () => jumpTo("nav-sessions"))));
    }
    const others = (ws?.recent || []).filter((item) => item && item.path && item.exists !== false && !item.current);
    shell.append(section("Folders", others.slice(0, STEPS_ON_HOME).map(folderRow),
      quiet("New app…", () => globalThis.RecodeAppCreator?.openNewApp?.(draftText), "Start an app in a folder of its own"),
      quiet("Open folder…", openFolderChooser, "Work in any folder on this computer")));
  }

  function renderCloudBento(shell, data, home, runs) {
    const bento = make("div", "rebot-bento");
    const alertsChip = globalThis.RecodeCloudOnboard?.buildAlertsChip?.(data.alerts, refreshHome);
    const projSec = globalThis.RecodeCloudOnboard?.buildProjectsPanel?.(data.projects, refreshHome);
    if (projSec) {
      if (alertsChip) projSec.querySelector(".rebot-panel-head")?.append(alertsChip);
      bento.append(projSec);
    }

    const work = makePanel("rebot-sec-work", "In progress", btn("New background run", "button quiet btn-xs", () => jumpTo("nav-walkaway")));
    for (const r of runs.slice(0, 4)) {
      const run = describeRun(r);
      work.list.append(makeCard(r.title || r.prompt || r.id, standing(run.state), run.tone, `${run.spend}, ${r.branch || "in a copy of the project"}`));
    }
    for (const t of (home.working || []).slice(0, 4)) {
      work.list.append(makeCard(t.title, standing(t.state || "working"), "run", t.bot_name));
    }
    if (!work.list.childNodes.length) work.list.append(make("div", "rebot-empty", "Nothing running. Describe a task above to start one."));
    bento.append(work.sec);

    const portals = makePanel("rebot-sec-portals", "Preview links", btn("New preview link", "button quiet btn-xs", () => openNewPortalModal(data.ports)));
    for (const p of home.portals || []) {
      portals.list.append(makeCard(`${p.name} (:${p.target_port})`, "Live", "ok", null, [
        extLink("Open and comment", withToken(p.url), "button primary btn-xs", `Open ${p.name}`),
        btn("Stop", "button quiet btn-xs", async (b) => {
          b.disabled = true;
          try {
            await api("POST", `/api/bots/${encodeURIComponent(p.bot_id)}/portals/${encodeURIComponent(p.id)}/stop`, {});
            await refreshHome();
          } finally { b.disabled = false; }
        }),
      ]));
    }
    if (!portals.list.childNodes.length) portals.list.append(make("div", "rebot-empty", "See a page from your dev server on your phone, and tap it to leave a comment."));
    bento.append(labsOnly(portals.sec));

    const boxes = makePanel("rebot-sec-boxes", "Always-on apps", btn("New app", "button quiet btn-xs", openNewBoxModal, "New always-on app"));
    for (const b of home.boxes || []) {
      const tone = b.state === "running" ? "ok" : b.state === "failed" ? "bad" : "wait";
      const acts = [];
      if (b.state === "running") acts.push(extLink("Open", withToken(b.url), "button primary btn-xs"));
      acts.push(
        btn("Change by chat", "button quiet btn-xs", () => openBoxEditModal(b)),
        btn(b.state === "running" ? "Restart" : "Start", "button quiet btn-xs", async (el) => {
          el.disabled = true;
          try {
            await api("POST", `/api/bots/cloud/boxes/${encodeURIComponent(b.slug)}/${b.state === "running" ? "restart" : "start"}`, {});
            await refreshHome();
          } finally { el.disabled = false; }
        }),
      );
      boxes.list.append(makeCard(b.name, standing(b.state), tone, `/box/${b.slug}/, port ${b.port}`, acts));
    }
    if (!boxes.list.childNodes.length) boxes.list.append(make("div", "rebot-empty", "Keep a dashboard or a small web app running on your server."));
    bento.append(boxes.sec);

    const sats = makePanel("rebot-sec-sats", "Macs for builds", btn("Connect a Mac", "button quiet btn-xs", openEnrollMacModal));
    for (const s of home.satellites || []) {
      sats.list.append(makeCard(s.name, s.online ? "Online" : "Offline", s.online ? "ok" : "wait", `${s.os || "macOS"} on ${s.arch || "arm64"}, ${s.busy || 0} at work`));
    }
    if (!sats.list.childNodes.length) sats.list.append(make("div", "rebot-empty", "Build for macOS and iOS on a Mac that is reached over Tailscale."));
    bento.append(sats.sec);
    shell.append(bento);
  }

  // Text for the person to finish, sent to the chat and not to a swarm.
  const compose = (text) => { runMode = "chat"; draftText = text; void refreshHome().then(() => document.querySelector(".rebot-prompt-area")?.focus()); };
  let refreshId = 0;
  const board = globalThis.RecodeProjectTools?.createBoard({
    api, refreshHome, isHomeOpen: () => homeOpen, jumpTo, make, makePanel, makeCard, btn, pill, extLink, row, section, standing,
  });

  function renderHome(data) {
    const view = document.getElementById("home-view");
    if (!view) return;
    const cloudMode = Boolean(data.isCloud && data.home);
    const home = data.home || { counts: {} };
    const counts = home.counts || {};
    const runs = Array.isArray(data.runs) ? data.runs : [];
    const takes = Array.isArray(data.takes) ? data.takes : [];
    const ws = data.workspaces || null;
    const trippedRuns = runs.filter((r) => r.state === "FUSE_BLOWN");
    const question = document.getElementById("question");
    const pending = Boolean(question && !question.hidden);
    const inbox = cloudMode ? [] : (data.inbox?.items || []).filter(entry => entry.due);
    const fieldRequest = document.getElementById("field-approval-banner");
    const fieldPending = Boolean(fieldRequest && !fieldRequest.hidden);
    const reviews = typeof threadsState === "undefined" ? [] :
      threadsState.filter(t => ["verified_ready","needs_review"].includes(t.status));
    const needsCount = reviews.length + Number(fieldPending) + inbox.length + Number(pending) + (counts.needs_you || 0) + (counts.staged_promote || 0) + trippedRuns.length;
    const badge = document.getElementById("rail-home-badge");
    if (badge) { badge.textContent = String(needsCount); badge.hidden = needsCount === 0; }

    const shell = make("div", `rebot-shell${cloudMode ? " is-cloud" : " is-local"}`);
    const header = make("header", "home-head");
    const orb = Object.assign(make("img", "hero-orb-img"), { src: "/orb.png", alt: "", width: 48, height: 48 });
    header.append(orb, make("h1", null, document.getElementById("empty-title")?.textContent || "What are we building?"));
    shell.append(header);

    const connected = (data.providers?.providers || []).filter((p) => p.connected);
    if (data.providers && connected.length === 0) {
      const card = make("section", "home-connect");
      card.append(
        make("strong", null, "Connect a model"),
        make("span", null, "Sign in with your Claude, ChatGPT or Gemini plan, or add an API key."),
        btn("Connect a model", "button primary btn-xs", () => document.getElementById("models-trigger")?.click()),
      );
      shell.append(card);
    }

    const form = make("form", "composer home-box");
    const area = make("textarea", "rebot-prompt-area");
    area.rows = 2;
    area.value = draftText;
    area.setAttribute("aria-label", "Describe a task");
    const sendBtn = btn("", "button primary composer-send-btn", null);
    sendBtn.type = "submit";
    const arrow = globalThis.rcIcon?.("send", 15);
    if (arrow) sendBtn.append(arrow);

    const take = (way) => {
      runMode = way;
      area.placeholder = WAYS[way].asks;
      sendBtn.title = WAYS[way].starts;
      sendBtn.setAttribute("aria-label", WAYS[way].starts);
      for (const [key, choice] of ways) {
        choice.classList.toggle("is-active", key === way);
        choice.setAttribute("aria-selected", key === way ? "true" : "false");
      }
    };
    const syncArea = () => {
      draftText = area.value;
      area.style.height = "auto";
      const tall = Number(area.scrollHeight || 0);
      if (tall > 0) area.style.height = `${Math.min(180, Math.max(54, tall))}px`;
      sendBtn.disabled = !area.value.trim();
    };
    area.addEventListener("input", syncArea);
    area.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter" && !ev.shiftKey && !ev.isComposing) {
        ev.preventDefault();
        form.requestSubmit();
      }
    });

    const reply = make("div", "rebot-reply");
    reply.setAttribute("role", "status");
    reply.setAttribute("aria-live", "polite");
    reply.hidden = true;

    const seg = make("div", "rebot-mode-seg");
    seg.setAttribute("role", "tablist");
    seg.setAttribute("aria-label", "Where it runs");
    const ways = Object.keys(WAYS).map((key) => {
      const choice = btn(WAYS[key].label, "rebot-mode-opt", () => { take(key); area.focus(); });
      choice.setAttribute("role", "tab");
      seg.append(choice);
      return [key, choice];
    });
    take(runMode);

    const bar = make("div", "compose-bottom");
    const left = make("div", "compose-controls");
    const right = make("div", "compose-actions");
    left.append(seg);
    if (cloudMode) {
      right.append(btn("Ask the assistant", "pill-btn", async () => {
        const text = area.value.trim();
        if (!text) { area.focus(); return; }
        sendBtn.disabled = true;
        try {
          const res = await api("POST", "/api/bots/cloud/rebot", { text });
          reply.textContent = res.reply || "On it.";
          reply.hidden = false;
          putText(area, "");
          void refreshHome();
        } catch (e) {
          reply.textContent = e.message;
          reply.hidden = false;
        } finally { sendBtn.disabled = !area.value.trim(); }
      }));
    }
    const voiceBtn = buildVoiceButton(area);
    if (voiceBtn) right.append(voiceBtn);
    right.append(sendBtn);
    bar.append(left, right);
    form.append(area, bar);
    form.addEventListener("submit", (ev) => {
      ev.preventDefault();
      if (!dispatchTask(area.value)) { area.focus(); return; }
      putText(area, "");
    });
    const steps = firstSteps(area, readOpenChangesCount());
    shell.append(form, reply, steps);

    const foot = make("footer", "home-foot");
    const panel = quiet("New panel…", () => globalThis.RecodePanels?.begin(compose), "A page of your own on Home, with live data");
    panel.classList.add("home-new-panel");
    foot.append(panel);
    globalThis.RecodeProjectTools?.mount(steps, foot, area);

    board?.render(shell, data, { cloudMode, home, needsCount, fieldPending, reviews, pending, inbox, trippedRuns });
    shell.append(make("div", "home-rest"));
    if (!cloudMode) renderLocalSections(shell, ws, takes);
    else renderCloudBento(shell, data, home, runs);
    board?.renderRest(shell, foot, data);
    if (foot.childNodes.length) shell.append(foot);
    const place = !cloudMode && globalThis.RecodeProjectTools?.placeHome;
    if (place) place(view, shell, { api, compose, isOpen: () => homeOpen }); else view.replaceChildren(shell);
    syncArea();
  }

  async function refreshHome() {
    const id = ++refreshId;
    const isCloud = isCloudHost();
    const cloudGet = async (path, fallback) => {
      if (!isCloud || cloudAvailable === false) return fallback;
      try { return await api("GET", path); } catch (e) {
        if (e.status === 404 && path === "/api/bots/cloud/home") cloudAvailable = false;
        return fallback;
      }
    };
    const [homeRes, portsRes, runsRes, providersRes, takesRes, workspacesRes, projectsRes, alertsRes, swarmRes, remoteRes, inbox] = await Promise.all([
      cloudGet("/api/bots/cloud/home", null),
      cloudGet("/api/bots/cloud/ports", { ports: [] }),
      api("GET", "/api/walkaway/runs?current_project=true").catch(() => null),
      api("GET", "/api/providers").catch(() => null),
      !isCloud ? api("GET", "/api/takes").catch(() => ({ takes: [] })) : Promise.resolve({ takes: [] }),
      !isCloud ? api("GET", "/api/workspaces").catch(() => null) : Promise.resolve(null),
      cloudGet("/api/bots/cloud/projects", null),
      cloudGet("/api/bots/cloud/alerts", null),
      api("GET", "/api/swarms?current_project=true").catch(() => null),
      api("GET", "/api/orbs?current_project=true").catch(() => null),
      // Bots that are switched off have no inbox. That is no failure.
      api("GET", "/api/bots/inbox").catch((e) => (e.status === 404 ? { items: [] } : null)),
    ]);
    if (id !== refreshId) return;
    if (homeRes) cloudAvailable = true;
    const runs = Array.isArray(runsRes) ? runsRes : runsRes?.runs || [];
    const takes = Array.isArray(takesRes?.takes) ? takesRes.takes : [];
    if (homeOpen) {
      renderHome({
        isCloud, home: homeRes, ports: portsRes?.ports || [], runs: runsRes ? runs : null, takes,
        teams: swarmRes?.swarms, remote: remoteRes?.orbs, inbox,
        workspaces: workspacesRes, providers: providersRes, projects: projectsRes, alerts: alertsRes,
      });
    }
  }

  function boot() {
    setupToolsFolder();

    document.getElementById("nav-home")?.addEventListener("click", () => setHomeActive(true));
    document.querySelectorAll(".rail-nav .rail-item:not(#nav-home)").forEach((item) => {
      item.addEventListener("click", () => { if (homeOpen) setHomeActive(false); });
    });
    document.getElementById("rail-new-chat-btn")?.addEventListener("click", () => { if (homeOpen) setHomeActive(false); });
    if (isCloudHost() && token()) setHomeActive(true);
    else if (typeof linkToken === "string" && !location.search) {
      document.addEventListener("recode-project-ready", () => setHomeActive(true), { once: true });
      if (document.body.dataset.projectReady === "true") setHomeActive(true);
    }

    globalThis.RecodeRebotHome = {
      open: () => setHomeActive(true),
      close: () => setHomeActive(false),
      isOpen: () => homeOpen,
      refresh: refreshHome,
      openFolder: openFolderChooser,
      openNewPortal: async () => {
        setHomeActive(true);
        const portsRes = await api("GET", "/api/bots/cloud/ports").catch(() => ({ ports: [] }));
        openNewPortalModal(portsRes?.ports || []);
      },
      openNewBox: () => { setHomeActive(true); openNewBoxModal(); },
      openEnrollMac: () => { setHomeActive(true); void openEnrollMacModal(); },
    };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();
