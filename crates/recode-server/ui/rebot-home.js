"use strict";
// Flagship open-canvas Home front door (consumer + pro developer), collapsible Tools
// sidebar folder, and friendly 1-click Action Cards (pure DOM nodes only).
(() => {
  const TOOLS_KEY = "recode.rail.tools.open";
  const HOME_POLL_MS = 5000;
  const SVG_NS = "http://www.w3.org/2000/svg";
  const TOOL_NAV_IDS = ["nav-walkaway", "nav-swarms", "nav-pressings", "nav-swarm", "nav-sandbox", "nav-field", "nav-cli", "nav-labs"];
  const ICONS = {
    mic: ["M12 2a3 3 0 0 0-3 3v6a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z", "M19 10v1a7 7 0 0 1-14 0v-1", "M12 18v4", "M8 22h8"],
    folder: ["M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7Z"],
    plus: ["M12 5v14", "M5 12h14"],
    diff: ["M12 3v18", "M5 8h5", "M7.5 5.5v5", "M14 16h5"],
    compass: ["M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20Z", "m16.2 7.8-2.4 6-6 2.4 2.4-6 6-2.4Z"],
    check: ["m9 12 2 2 4-4", "M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20Z"],
    branch: ["M6 3v12", "M18 9a3 3 0 1 0 0-6 3 3 0 0 0 0 6Z", "M6 21a3 3 0 1 0 0-6 3 3 0 0 0 0 6Z", "M18 9a9 9 0 0 1-9 9"],
    chat: ["M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"],
    chev: ["m6 9 6 6 6-6"],
  };
  const MODE_META = {
    chat: { label: "Chat", cta: "Start →", placeholder: "Describe what to build, fix a bug, or ask anything about this project…" },
    walkaway: { label: "Background", cta: "Configure run →", placeholder: "Describe a self-contained background task for an isolated git worktree…" },
    swarm: { label: "Coordinator", cta: "Plan & delegate →", placeholder: "Describe a multi-part goal for parallel agents working in isolated branches…" },
    orb: { label: "Remote agent", cta: "Launch remote agent →", placeholder: "Describe a task for a remote agent on an isolated VM (safe to close your laptop)…" },
  };
  let homeOpen = false, pollTimer = null, sheetEl = null, cloudAvailable = null, runMode = "swarm", draftText = "";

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

  function icon(name, size = 15) {
    const paths = ICONS[name] || ICONS.chat;
    if (typeof document.createElementNS !== "function") return make("span", "rebot-ico");
    const svg = document.createElementNS(SVG_NS, "svg");
    const attrs = {
      width: String(size), height: String(size), viewBox: "0 0 24 24", fill: "none",
      stroke: "currentColor", "stroke-width": "1.8", "stroke-linecap": "round",
      "stroke-linejoin": "round", "aria-hidden": "true",
    };
    for (const [k, v] of Object.entries(attrs)) svg.setAttribute(k, v);
    for (const d of paths) {
      const p = document.createElementNS(SVG_NS, "path");
      p.setAttribute("d", d);
      svg.append(p);
    }
    return svg;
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

  function formatRelativeTime(ms) {
    if (typeof ms !== "number" || !Number.isFinite(ms) || ms <= 0) return "";
    const sec = Math.max(0, Math.floor((Date.now() - ms) / 1000));
    if (sec < 60) return "Just now";
    if (sec < 3600) return `${Math.floor(sec / 60)}m ago`;
    if (sec < 86400) return `${Math.floor(sec / 3600)}h ago`;
    const days = Math.floor(sec / 86400);
    return days === 1 ? "Yesterday" : days < 14 ? `${days}d ago` : "";
  }

  function shortModelName(model) {
    if (typeof model !== "string" || !model.trim()) return "";
    return model.trim().replace(/^claude-/, "").replace(/^gemini-/, "gemini ").slice(0, 22);
  }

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

  function startInChat(text, submitNow = true) {
    jumpTo("nav-session");
    const prompt = document.getElementById("prompt"), composer = document.getElementById("composer");
    if (!prompt || !composer) return;
    putText(prompt, text);
    const busy = !document.getElementById("send-later")?.hidden || document.getElementById("send")?.disabled;
    if (!submitNow || busy) prompt.focus(); else composer.requestSubmit();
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
    else if (runMode === "swarm") startInChat(/^\/swarm(?:\s|$)/.test(text) ? text : `/swarm ${text}`, true);
    else startInChat(text, true);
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

  function buildVoiceButton(area, form) {
    const SpeechRec = window.SpeechRecognition || window.webkitSpeechRecognition;
    if (!SpeechRec) return null;
    let activeRec = null;
    const b = make("button", "rebot-icon-btn is-voice");
    b.type = "button";
    b.title = "Dictate with voice";
    b.setAttribute("aria-label", "Dictate with voice");
    b.append(icon("mic", 15));
    b.addEventListener("click", () => {
      if (activeRec) {
        try { activeRec.stop(); } catch {}
        activeRec = null;
        b.classList.remove("is-listening");
        return;
      }
      const rec = new SpeechRec();
      rec.lang = navigator.language || "en-US";
      rec.interimResults = true;
      activeRec = rec;
      b.classList.add("is-listening");
      rec.onresult = (ev) => {
        let txt = "";
        for (let i = ev.resultIndex; i < ev.results.length; i += 1) txt += ev.results[i][0]?.transcript || "";
        area.value = txt.trim();
        draftText = area.value;
        if (ev.results[ev.results.length - 1]?.isFinal && area.value) form.requestSubmit();
      };
      const stop = () => { activeRec = null; b.classList.remove("is-listening"); };
      rec.onend = stop;
      rec.onerror = stop;
      try { rec.start(); } catch { stop(); }
    });
    return b;
  }

  function buildStarterTile(icoName, title, sub, onClick) {
    const tile = make("button", "rebot-starter-tile");
    tile.type = "button";
    const icoWrap = make("span", "rebot-starter-ico");
    icoWrap.append(icon(icoName, 15));
    const body = make("span", "rebot-starter-body");
    body.append(make("strong", "rebot-starter-title", title), make("span", "rebot-starter-sub", sub));
    tile.append(icoWrap, body);
    tile.addEventListener("click", onClick);
    return tile;
  }

  function renderLocalSections(shell, ws, runs, takes, openChanges) {
    const starters = make("div", "rebot-starters");
    starters.append(
      openChanges > 0
        ? buildStarterTile("diff", `Review ${openChanges} ${openChanges === 1 ? "change" : "changes"}`, "Inspect uncommitted diffs & checks", () => document.getElementById("changes-trigger")?.click())
        : buildStarterTile("compass", "Explore codebase", "Map architecture & key files", () => startInChat("Explain how this project is structured and where the key logic lives.", true)),
      buildStarterTile("check", "Run & fix tests", "Verify checks or record E2E proof", () => startInChat("Run the project's tests, diagnose any failures, and suggest or fix what is broken.", false)),
      buildStarterTile("branch", "Background branch", "Parallel worktree with spend cap", () => jumpTo("nav-walkaway")),
    );
    shell.append(starters);

    const recentWorkspaces = (ws?.recent || []).filter((item) => item && item.exists !== false);
    if (recentWorkspaces.length > 0 || ws) {
      const projSec = make("section", "rebot-flat-sec"), projHead = make("div", "rebot-flat-head"), projActs = make("div", "rebot-head-pills");
      const newAppBtn = Object.assign(make("button", "rebot-flat-action"), { type: "button" });
      newAppBtn.append(icon("plus", 12), make("span", null, "New app…"));
      newAppBtn.addEventListener("click", () => globalThis.RecodeAppCreator?.openNewApp?.(draftText));
      const openBtn = Object.assign(make("button", "rebot-flat-action"), { type: "button" });
      openBtn.append(icon("plus", 12), make("span", null, "Open folder…"));
      openBtn.addEventListener("click", openFolderChooser);
      projActs.append(newAppBtn, openBtn);
      projHead.append(make("span", "rebot-flat-label", "Projects"), projActs);
      const chips = make("div", "rebot-proj-chips");
      for (const item of recentWorkspaces.slice(0, 6)) {
        const chip = Object.assign(make("button", `rebot-proj-chip${item.current ? " is-current" : ""}`), { type: "button", title: item.path || item.name });
        chip.append(icon("folder", 13), make("span", null, item.name || "Project"));
        chip.addEventListener("click", async () => {
          if (item.current || !item.path) return;
          if (typeof globalThis.recodeSwitchWorkspace === "function") await globalThis.recodeSwitchWorkspace(item.path);
          else await api("POST", "/api/workspaces/switch", { path: item.path }).catch(() => {});
          await refreshHome();
        });
        chips.append(chip);
      }
      projSec.append(projHead, chips);
      shell.append(projSec);
    }

    if (runs.length === 0 && takes.length === 0) return;
    const feedSec = make("section", "rebot-flat-sec"), feedHead = make("div", "rebot-flat-head"), list = make("div", "rebot-activity-list");
    feedHead.append(make("span", "rebot-flat-label", "Recent sessions"), btn("All history →", "rebot-flat-action", () => jumpTo("nav-sessions")));

    for (const r of runs.slice(0, 2)) {
      const row = Object.assign(make("button", "rebot-activity-row is-run"), { type: "button" });
      const ico = make("span", "rebot-activity-ico is-mint");
      ico.append(icon("branch", 14));
      const spent = ((r.spend_cents || 0) / 100).toFixed(2), cap = ((r.cap_cents || 0) / 100).toFixed(2);
      row.append(ico, make("span", "rebot-activity-title", r.title || r.prompt || r.id), make("span", "rebot-activity-meta", `${r.status || "WALK AWAY"} · $${spent}/$${cap}`), make("span", "rebot-activity-cta", "Inspect →"));
      row.addEventListener("click", () => jumpTo("nav-walkaway"));
      list.append(row);
    }
    for (const t of takes.slice(0, 5)) {
      const row = Object.assign(make("button", "rebot-activity-row"), { type: "button" });
      const ico = make("span", `rebot-activity-ico${t.verified_pass ? " is-mint" : ""}`);
      ico.append(icon(t.verified_pass ? "check" : "chat", 14));
      const count = Number(t.message_count || 0);
      const parts = [shortModelName(t.model), `${count} ${count === 1 ? "msg" : "msgs"}`, formatRelativeTime(t.updated_ms || t.created_ms)].filter(Boolean);
      row.append(ico, make("span", "rebot-activity-title", t.title || t.preview || "Untitled conversation"), make("span", "rebot-activity-meta", parts.join(" · ")), make("span", "rebot-activity-cta", "Resume →"));
      row.addEventListener("click", () => {
        setHomeActive(false);
        if (typeof globalThis.recodeResumeTake === "function") globalThis.recodeResumeTake(t.id);
        else jumpTo("nav-session");
      });
      list.append(row);
    }
    feedSec.append(feedHead, list);
    shell.append(feedSec);
  }

  function renderCloudBento(shell, data, home, runs) {
    const bento = make("div", "rebot-bento");
    const alertsChip = globalThis.RecodeCloudOnboard?.buildAlertsChip?.(data.alerts, refreshHome);
    const projSec = globalThis.RecodeCloudOnboard?.buildProjectsPanel?.(data.projects, refreshHome);
    if (projSec) {
      if (alertsChip) projSec.querySelector(".rebot-panel-head")?.append(alertsChip);
      bento.append(projSec);
    }

    const work = makePanel("rebot-sec-work", "Active Work", btn("+ Walk Away", "button quiet btn-xs", () => jumpTo("nav-walkaway")));
    for (const r of runs.slice(0, 4)) {
      const tone = r.status === "COMPLETED" ? "ok" : (r.state || r.status) === "FUSE_BLOWN" ? "wait" : "run";
      const spent = ((r.spend_cents || 0) / 100).toFixed(2);
      const cap = ((r.cap_cents || 0) / 100).toFixed(2);
      work.list.append(makeCard(r.title || r.prompt || r.id, r.status || "active", tone, `Spend $${spent} / $${cap} · ${r.branch || "isolated worktree"}`));
    }
    for (const t of (home.working || []).slice(0, 4)) {
      work.list.append(makeCard(`${t.bot_name} · ${t.title}`, t.state || "working", "run"));
    }
    if (!work.list.childNodes.length) work.list.append(make("div", "rebot-empty", "Nothing running. Describe a task above to start one."));
    bento.append(work.sec);

    const portals = makePanel("rebot-sec-portals", "Preview links", btn("+ New preview link", "button quiet btn-xs", () => openNewPortalModal(data.ports), "Create a new preview link"));
    for (const p of home.portals || []) {
      portals.list.append(makeCard(`${p.name} (:${p.target_port})`, "Live", "ok", null, [
        extLink("Open & Comment", withToken(p.url), "button primary btn-xs", `Open ${p.name}`),
        btn("Stop", "button quiet btn-xs", async (b) => {
          b.disabled = true;
          try {
            await api("POST", `/api/bots/${encodeURIComponent(p.bot_id)}/portals/${encodeURIComponent(p.id)}/stop`, {});
            await refreshHome();
          } finally { b.disabled = false; }
        }),
      ]));
    }
    if (!portals.list.childNodes.length) portals.list.append(make("div", "rebot-empty", "Expose a dev server port over private HTTPS with Tap-to-Comment."));
    bento.append(labsOnly(portals.sec));

    const boxes = makePanel("rebot-sec-boxes", "Always-on apps", btn("+ New app", "button quiet btn-xs", openNewBoxModal, "Create a new always-on app"));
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
      boxes.list.append(makeCard(b.name, b.state, tone, `/box/${b.slug}/ · :${b.port}`, acts));
    }
    if (!boxes.list.childNodes.length) boxes.list.append(make("div", "rebot-empty", "Keep internal dashboards or mini web apps running on your server."));
    bento.append(boxes.sec);

    const sats = makePanel("rebot-sec-sats", "Macs for builds", btn("+ Connect Mac", "button quiet btn-xs", openEnrollMacModal));
    for (const s of home.satellites || []) {
      sats.list.append(makeCard(s.name, s.online ? "Online" : "Offline", s.online ? "ok" : "wait", `${s.os || "macOS"}/${s.arch || "arm64"} · busy: ${s.busy || 0}`));
    }
    if (!sats.list.childNodes.length) sats.list.append(make("div", "rebot-empty", "Connect a Mac over Tailscale for remote macOS and iOS builds."));
    bento.append(sats.sec);
    shell.append(bento);
  }

  let refreshId = 0;
  let watching = false, prStatus = null, nextCheck = 0, watchId = 0;
  async function checkBranch() {
    if (!watching || Date.now() < nextCheck) return;
    const id = ++watchId;
    nextCheck = Date.now() + 60000;
    const result = await api("GET", "/api/changes/pr-status").catch(() => null);
    if (id !== watchId) return;
    const failures = failedChecks(result?.pr);
    if (failures.length && JSON.stringify(failures) !== JSON.stringify(failedChecks(prStatus?.pr))) {
      if (typeof showMagicToast === "function") showMagicToast("CI failed", failures.map(c => c.name).join(", "), "error");
    }
    prStatus = result || { error: true };
    if (homeOpen && !document.activeElement?.classList?.contains("rebot-prompt-area")) void refreshHome();
  }

  function showBotTab(tab) {
    globalThis.RecodeBots?.requestTab?.(tab);
    jumpTo("nav-bots");
  }

  function failedChecks(pr) {
    return (pr?.checks || []).filter(c => /^(FAILURE|ERROR|TIMED_OUT|CANCELLED|ACTION_REQUIRED)$/i.test(c.conclusion || c.state));
  }

  function openRun(item) {
    jumpTo("nav-walkaway");
    void globalThis.RecodeWalkAway?.ensureLoaded().then(() => globalThis.RecodeWalkAwayApp?.selectRun(item.id, true));
  }

  function projectBoard(shell, data) {
    const { sec, list } = makePanel("project-board", "Project board",
      btn("Schedules", "button quiet btn-xs", () => showBotTab("settings")), true);
    const rows = [];
    for (const [label, items, open] of [
      ["Swarm", data.teams, (item) => {
        jumpTo("nav-swarms");
        void ensureSwarmsLoaded().then(api => api.selectSwarm(item.id));
      }],
      ["Remote", data.remote, () => globalThis.RecodeOrbFleet?.open?.("", "orbs")],
      ["Walk Away", data.runs, openRun],
    ]) {
      if (!Array.isArray(items)) {
        list.append(make("div", "rebot-card-meta", label + " status unavailable"));
        continue;
      }
      for (const item of items) {
        const status = String(item.state || item.status || "unknown").toLowerCase();
        const active = ["running","provisioning","resumed","queued","fuse_blown","waiting"].includes(status) || item.working_count > 0;
        rows.push({ active, card: makeCard(item.title || item.prompt || item.id, status,
          active ? "run" : "", label + (item.branch ? " · " + item.branch : ""),
          [btn("Open " + label, "button quiet btn-xs", () => open(item))]) });
      }
    }
    rows.sort((a,b) => Number(b.active) - Number(a.active));
    const more = make("details");
    for (const [i,row] of rows.entries()) {
      if (i < 5 || row.active) list.append(row.card);
      else more.append(row.card);
    }
    if (more.childElementCount) {
      more.prepend(make("summary", null, "Earlier work"));
      list.append(more);
    }
    if (!rows.length) list.append(make("div","rebot-card-meta","Give the coordinator a goal to start a team."));
    const pr = prStatus?.pr;
    const checks = pr?.checks || [];
    const failed = failedChecks(pr);
    const summary = pr ? [pr.state, pr.review, ...checks.map(c => c.name + " · " + (c.conclusion || c.state || "unknown"))].filter(Boolean).join(" / ")
      : !watching ? "Poll this branch through GitHub CLI every minute while this tab is open."
      : !prStatus ? "Checking…" : !prStatus.gh_available ? "Check GitHub CLI and repository access." : "No pull request found or lookup failed.";
    list.append(makeCard(pr ? "#" + pr.number + " " + pr.title : "Pull requests & CI",
      failed.length ? failed.length + " failed" : watching ? "Watching" : "Off", failed.length ? "wait" : "", summary,
      [btn(watching ? "Stop watching" : "Watch branch", "button quiet btn-xs", () => {
        watching = !watching;
        watchId++;
        prStatus = null;
        nextCheck = 0;
        void checkBranch();
        void refreshHome();
      })]));
    shell.append(sec);
  }

  function renderHome(data) {
    const view = document.getElementById("home-view");
    if (!view) return;
    const cloudMode = Boolean(data.isCloud && data.home);
    const home = data.home || { counts: {} };
    const counts = home.counts || {};
    const runs = Array.isArray(data.runs) ? data.runs : [];
    const takes = Array.isArray(data.takes) ? data.takes : [];
    const ws = data.workspaces || null;
    const runningRuns = runs.filter((r) => ["RUNNING", "RESUMED"].includes(r.state || r.status));
    const trippedRuns = runs.filter((r) => (r.state || r.status) === "FUSE_BLOWN");
    const question = document.getElementById("question");
    const pending = Boolean(question && !question.hidden);
    const inbox = cloudMode ? [] : (data.inbox?.items || []).filter(entry => entry.due);
    const fieldRequest = document.getElementById("field-approval-banner");
    const fieldPending = Boolean(fieldRequest && !fieldRequest.hidden);
    const reviews = typeof threadsState === "undefined" ? [] :
      threadsState.filter(t => ["verified_ready","needs_review"].includes(t.status));
    const needsCount = reviews.length + Number(fieldPending) + inbox.length + Number(pending) + (counts.needs_you || 0) + (counts.staged_promote || 0) + trippedRuns.length;
    const activeWorkCount = (counts.working || 0) + runningRuns.length;

    const badge = document.getElementById("rail-home-badge");
    if (badge) { badge.textContent = String(needsCount); badge.hidden = needsCount === 0; }

    const shell = make("div", `rebot-shell${cloudMode ? " is-cloud" : " is-local"}`);
    const header = make("header", "rebot-canvas-head");
    const orb = make("div", "rebot-canvas-orb");
    const orbImg = make("img", "hero-orb-img");
    orbImg.src = "/orb.png";
    orbImg.alt = "";
    orb.append(orbImg);

    const proj = ws?.current_name || home.project_name || document.getElementById("workspace-name")?.textContent || "Workspace";
    const projPill = make("button", "rebot-project-pill");
    projPill.type = "button";
    projPill.title = ws?.current || "Switch project folder";
    projPill.append(icon("folder", 13), make("span", null, proj), icon("chev", 12));
    projPill.addEventListener("click", openFolderChooser);

    const headPills = make("div", "rebot-head-pills");
    headPills.append(projPill);
    if (needsCount > 0 || activeWorkCount > 0) {
      const statusText = needsCount > 0 ? `${needsCount} need you` : `${activeWorkCount} running`;
      headPills.append(make("span", `rebot-status-pill${needsCount > 0 ? " is-alert" : ""}`, statusText));
    }
    header.append(orb, make("h1", "rebot-canvas-title", "What should we build?"), headPills);
    shell.append(header);

    const form = make("form", "rebot-composer-card");
    const area = make("textarea", "rebot-prompt-area");
    area.rows = 2;
    area.value = draftText;
    area.setAttribute("aria-label", "Describe a task");
    area.placeholder = (MODE_META[runMode] || MODE_META.chat).placeholder;

    const sendBtn = btn((MODE_META[runMode] || MODE_META.chat).cta, "rebot-send-btn", null, "Start task");
    sendBtn.type = "submit";

    const syncAreaHeight = () => {
      draftText = area.value;
      area.style.height = "auto";
      const sh = Number(area.scrollHeight || 0);
      if (sh > 0) area.style.height = `${Math.min(168, Math.max(52, sh))}px`;
      sendBtn.classList.toggle("is-ready", Boolean(area.value.trim()));
    };
    area.addEventListener("input", syncAreaHeight);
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

    const bar = make("div", "rebot-prompt-bar");
    const left = make("div", "rebot-prompt-left");
    const voiceBtn = buildVoiceButton(area, form);
    if (voiceBtn) left.append(voiceBtn);

    const seg = make("div", "rebot-mode-seg");
    seg.setAttribute("role", "tablist");
    seg.setAttribute("aria-label", "Execution mode");
    const modeBtns = [];
    for (const key of ["swarm", "chat", "walkaway", "orb"]) {
      const m = MODE_META[key];
      const mode = btn(m.label, `rebot-mode-opt${runMode === key ? " is-active" : ""}`, () => {
        runMode = key;
        area.placeholder = m.placeholder;
        sendBtn.textContent = m.cta;
        for (const [k, el] of modeBtns) {
          el.classList.toggle("is-active", k === key);
          el.setAttribute("aria-selected", k === key ? "true" : "false");
        }
        area.focus();
      });
      mode.setAttribute("role", "tab");
      mode.setAttribute("aria-selected", runMode === key ? "true" : "false");
      modeBtns.push([key, mode]);
      seg.append(mode);
    }
    left.append(seg);

    const right = make("div", "rebot-prompt-right");
    if (cloudMode) {
      right.append(btn("Ask assistant", "rebot-chip-btn", async () => {
        const text = area.value.trim();
        if (!text) { area.focus(); return; }
        sendBtn.disabled = true;
        try {
          const res = await api("POST", "/api/bots/cloud/rebot", { text });
          reply.textContent = res.reply || "On it.";
          reply.hidden = false;
          area.value = "";
          draftText = "";
          void refreshHome();
        } catch (e) {
          reply.textContent = e.message;
          reply.hidden = false;
        } finally { sendBtn.disabled = false; }
      }, "Ask the cloud assistant"));
    }
    right.append(sendBtn);
    bar.append(left, right);
    form.append(area, bar);
    form.addEventListener("submit", (ev) => {
      ev.preventDefault();
      if (!dispatchTask(area.value)) { area.focus(); return; }
      area.value = "";
      syncAreaHeight();
    });
    shell.append(form, reply);
    globalThis.RecodeProjectTools?.mount(shell, area);

    const connected = (data.providers?.providers || []).filter((p) => p.connected);
    if (data.providers && connected.length === 0) {
      const banner = make("section", "rebot-connect-banner");
      const info = make("div");
      info.append(
        make("strong", null, "Connect a model to start building"),
        make("span", null, "Sign in with your Claude, Gemini, or ChatGPT plan, or add an API key."),
      );
      banner.append(info, btn("Models", "button primary btn-xs", () => document.getElementById("models-trigger")?.click()));
      shell.append(banner);
    }

    if (!cloudMode && !data.inbox) shell.append(make("div", "rebot-card-meta", "Bot inbox unavailable"));
    if (needsCount > 0) {
      const { sec, list } = makePanel("rebot-sec-needs", "Needs your decision", pill(`${needsCount} waiting`, "wait"), true);
      if (fieldPending) list.append(makeCard("Browser tool approval", "Field", "wait", null,
        [btn("Review tool", "button primary btn-xs", () => jumpTo("nav-field"))]));
      for (const thread of reviews) list.append(makeCard(thread.title || thread.id, "Worktree", "wait",
        thread.status === "verified_ready" ? "Ready to merge" : "Review findings",
        [btn("Review thread", "button primary btn-xs", () => jumpTo("nav-sessions"))]));
      if (pending) list.append(makeCard(document.getElementById("question-title")?.textContent || "Agent question",
        "Chat", "wait", null, [btn("Review", "button primary btn-xs", () => jumpTo("nav-session"))]));
      for (const entry of inbox) list.append(makeCard(entry.item.title, entry.bot_name, "wait", entry.item.kind,
        [btn("Review & Answer", "button primary btn-xs", () => showBotTab("inbox"))]));
      for (const r of trippedRuns) {
        list.append(makeCard(
          r.title || r.prompt || r.id, "Spend fuse tripped", "wait",
          "Walk Away paused cleanly at your hard spend cap.",
          [btn("Inspect & Bump Cap", "button primary btn-xs", () => openRun(r))],
        ));
      }
      for (const rel of (home.releases || []).filter((r) => r.state === "awaiting_promote")) {
        const acts = [];
        if (rel.staged_url) acts.push(extLink("Open Preview", rel.staged_url, "button quiet btn-xs"));
        acts.push(btn("Promote to Prod", "button primary btn-xs", async (b) => {
          b.disabled = true;
          try {
            await api("POST", `/api/bots/${encodeURIComponent(rel.bot_id)}/releases/${encodeURIComponent(rel.id)}/promote`, {});
            await refreshHome();
          } finally { b.disabled = false; }
        }));
        list.append(makeCard(`${rel.bot_name} · Staged Preview`, "Ready to ship", "wait", null, acts));
      }
      for (const item of home.needs_you || []) {
        list.append(makeCard(
          `${item.bot_name} · ${item.title}`, item.kind || "question", "wait",
          item.body ? String(item.body).slice(0, 220) : null,
          [btn("Review & Answer", "button primary btn-xs", () => showBotTab("inbox"))],
        ));
      }
      shell.append(sec);
    }

    projectBoard(shell, data);
    if (!cloudMode) renderLocalSections(shell, ws, [], takes, readOpenChangesCount());
    else renderCloudBento(shell, data, home, runs);
    view.replaceChildren(shell);
    syncAreaHeight();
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
      api("GET", "/api/bots/inbox").catch(() => null),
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
    setInterval(checkBranch, 10000);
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
