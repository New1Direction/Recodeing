"use strict";
// Flagship Rebot Home front door, collapsible Tools sidebar folder, and friendly
// 1-click Action Cards replacing raw CLI errors in Chat. Pure DOM nodes only.
(() => {
  const TOOLS_KEY = "recode.rail.tools.open";
  const HOME_POLL_MS = 4000;
  const TOOL_NAV_IDS = [
    "nav-swarms", "nav-pressings", "nav-swarm",
    "nav-sandbox", "nav-field", "nav-cli", "nav-labs", "nav-rl",
  ];

  let homeOpen = false;
  let pollTimer = null;
  let sheetEl = null;
  // Whether the cloud service answers on this server: null until the first answer. A local
  // dashboard has no cloud routes (404), so Home stops asking and hides the cloud-only parts.
  let cloudAvailable = null;

  const token = () => {
    try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
  };

  const withToken = (url) => {
    const tok = token();
    return tok ? `${url}${url.includes("?") ? "&" : "?"}token=${encodeURIComponent(tok)}` : url;
  };

  async function api(method, path, body) {
    const headers = {};
    const tok = token();
    if (tok) headers.Authorization = `Bearer ${tok}`;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await fetch(path, {
      method,
      credentials: "same-origin",
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      const err = new Error(data.error || data.message || `Request failed (${res.status})`);
      err.status = res.status;
      throw err;
    }
    return data;
  }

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
    const a = make("a", cls || "button primary", label);
    a.href = href;
    a.target = "_blank";
    a.rel = "noopener noreferrer";
    if (ariaLabel) a.setAttribute("aria-label", ariaLabel);
    return a;
  }

  function field(placeholder, opts = {}) {
    const input = make(opts.textarea ? "textarea" : "input", "rebot-input");
    if (!opts.textarea) input.type = opts.type || "text";
    if (opts.rows) input.rows = opts.rows;
    if (opts.min) input.min = opts.min;
    if (opts.max) input.max = opts.max;
    if (opts.required) input.required = true;
    input.placeholder = placeholder;
    input.setAttribute("aria-label", opts.label || placeholder);
    return input;
  }

  function speak(text) {
    if (!("speechSynthesis" in window) || !text) return;
    try {
      window.speechSynthesis.cancel();
      const u = new SpeechSynthesisUtterance(text);
      u.rate = 1.05;
      window.speechSynthesis.speak(u);
    } catch {}
  }

  function closeSheet() {
    if (!sheetEl) return;
    sheetEl.remove();
    sheetEl = null;
  }

  function openSheet(title, content) {
    closeSheet();
    const wrap = make("div", "rebot-sheet");
    const card = make("div", "rebot-sheet-card");
    const head = make("div", "rebot-sheet-head");
    const closeBtn = btn("✕", "button quiet", closeSheet);
    closeBtn.setAttribute("aria-label", "Close");
    head.append(make("h3", null, title), closeBtn);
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

  function jumpTo(navId) {
    setHomeActive(false);
    document.getElementById(navId)?.click();
  }

  // Home's box is the front door: a task starts in the chat. If the agent is already working
  // there, the text waits in the chat box so the person chooses to steer now or send later.
  function startInChat(text) {
    jumpTo("nav-session");
    const prompt = document.getElementById("prompt");
    const composer = document.getElementById("composer");
    if (!prompt || !composer) return;
    prompt.value = text;
    prompt.dispatchEvent(new Event("input", { bubbles: true }));
    const busy = !document.getElementById("send-later")?.hidden;
    if (busy || document.getElementById("send")?.disabled) {
      prompt.focus();
      return;
    }
    composer.requestSubmit();
  }

  // Background tasks need a spend cap and a model chosen on their own page, so this only
  // carries the text there; nothing starts until the person presses Launch.
  function startInBackground(input) {
    const text = input.value.trim();
    jumpTo("nav-walkaway");
    if (!text) return;
    const fill = (tries) => {
      const box = document.getElementById("wa-prompt");
      if (box) {
        box.value = text;
        box.dispatchEvent(new Event("input", { bubbles: true }));
        box.focus();
        input.value = "";
      } else if (tries > 0) {
        setTimeout(() => fill(tries - 1), 100);
      }
    };
    fill(20);
  }

  // ---- Collapsible Tools Folder in Sidebar ----
  function setupToolsFolder() {
    const toggle = document.getElementById("rail-tools-toggle");
    const list = document.getElementById("rail-tools-list");
    if (!toggle || !list) return;
    const setExpanded = (expanded, persist = true) => {
      toggle.setAttribute("aria-expanded", expanded ? "true" : "false");
      list.hidden = !expanded;
      if (persist) {
        try { localStorage.setItem(TOOLS_KEY, expanded ? "1" : "0"); } catch {}
      }
    };
    let saved = false;
    try { saved = localStorage.getItem(TOOLS_KEY) === "1"; } catch {}
    setExpanded(saved, false);
    toggle.addEventListener("click", () => setExpanded(toggle.getAttribute("aria-expanded") !== "true", true));
    const obs = new MutationObserver(() => {
      if (TOOL_NAV_IDS.some((id) => document.getElementById(id)?.classList.contains("active"))) {
        setExpanded(true, false);
      }
    });
    obs.observe(list, { subtree: true, attributes: true, attributeFilter: ["class"] });
  }

  // ---- Flagship Rebot Home View Toggle ----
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
    if (active) {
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
      pollTimer = setInterval(() => { if (homeOpen && !document.hidden) void refreshHome(); }, HOME_POLL_MS);
    } else {
      stopPoll();
    }
  }

  // ---- Zero-Friction Modals (Auto-Creates Default Rebot Invisibly) ----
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
    const err = make("div", "rebot-card-meta");
    err.style.color = "var(--coral)";
    err.hidden = true;
    const submit = btn("Open preview link", "button primary");
    submit.type = "submit";
    runSheetForm(form, submit, err, async () => {
      const botId = await ensureDefaultBot();
      if (!botId) throw new Error("Could not set up the assistant.");
      await api("POST", `/api/bots/${encodeURIComponent(botId)}/portals`, {
        name: nameIn.value.trim(),
        target_port: Number(portIn.value),
      });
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
    const err = make("div", "rebot-card-meta");
    err.style.color = "var(--coral)";
    err.hidden = true;
    const submit = btn("Create and start app", "button primary");
    submit.type = "submit";
    runSheetForm(form, submit, err, async () => {
      const botId = await ensureDefaultBot();
      if (!botId) throw new Error("Could not set up the assistant.");
      await api("POST", `/api/bots/${encodeURIComponent(botId)}/boxes`, {
        name: nameIn.value.trim(),
        slug: slugIn.value.trim(),
        command: cmdIn.value.trim(),
        auto_start: true,
      });
    }, "Always-on app started");
    form.append(nameIn, slugIn, cmdIn, err, submit);
    openSheet("New always-on app", form);
  }

  function openBoxEditModal(box) {
    const form = make("form", "rebot-form");
    const area = field(`Say how to change ${box.name}…`, { textarea: true, rows: 3, required: true });
    const err = make("div", "rebot-card-meta");
    err.style.color = "var(--coral)";
    err.hidden = true;
    const submit = btn("Send", "button primary");
    submit.type = "submit";
    runSheetForm(form, submit, err, async () => {
      const instruction = area.value.trim();
      if (!instruction) return;
      await api("POST", `/api/bots/cloud/boxes/${encodeURIComponent(box.slug)}/edit`, { instruction });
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

  // ---- Panel Helpers & Render ----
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

  function buildVoiceButton(input, form) {
    const SpeechRec = window.SpeechRecognition || window.webkitSpeechRecognition;
    if (!SpeechRec) return null;
    let activeRec = null;
    return btn("Voice", "rebot-chip-btn is-voice", (b) => {
      if (activeRec) {
        try { activeRec.stop(); } catch {}
        activeRec = null;
        b.classList.remove("is-listening");
        b.textContent = "Voice";
        return;
      }
      const rec = new SpeechRec();
      rec.lang = navigator.language || "en-US";
      rec.interimResults = true;
      activeRec = rec;
      b.classList.add("is-listening");
      b.textContent = "Listening…";
      rec.onresult = (ev) => {
        let txt = "";
        for (let i = ev.resultIndex; i < ev.results.length; i += 1) txt += ev.results[i][0]?.transcript || "";
        input.value = txt.trim();
        if (ev.results[ev.results.length - 1]?.isFinal && input.value) form.requestSubmit();
      };
      const stop = () => { activeRec = null; b.classList.remove("is-listening"); b.textContent = "Voice"; };
      rec.onend = stop;
      rec.onerror = stop;
      try { rec.start(); } catch { stop(); }
    });
  }

  function renderHome(data) {
    const view = document.getElementById("home-view");
    if (!view) return;
    const home = data.home || { summary: "All quiet — ready when you are.", counts: {} };
    const counts = home.counts || {};
    const runs = Array.isArray(data.runs) ? data.runs : [];
    const runningRuns = runs.filter((r) => r.status === "RUNNING" || r.status === "RESUMED");
    const trippedRuns = runs.filter((r) => r.status === "FUSE_BLOWN");
    const needsCount = (counts.needs_you || 0) + (counts.staged_promote || 0) + trippedRuns.length;
    const activeWorkCount = (counts.working || 0) + runningRuns.length;

    const badge = document.getElementById("rail-home-badge");
    if (badge) { badge.textContent = String(needsCount); badge.hidden = needsCount === 0; }

    const shell = make("div", "rebot-shell");

    // 1. Hero Rebot Command Deck
    const hero = make("section", "rebot-hero");
    const heroTop = make("div", "rebot-hero-top");
    const brandRow = make("div", "rebot-brand-row");
    const orb = make("div", "rebot-orb");
    const orbImg = make("img");
    orbImg.src = "/orb.png";
    orbImg.alt = "";
    orb.append(orbImg);
    const titleWrap = make("div", "rebot-title-wrap");
    const proj = home.project_name || document.getElementById("workspace-name")?.textContent || "Workspace";
    // The cloud assistant only exists when the cloud service answers; on a plain local
    // dashboard this box starts work in the chat instead of sending it nowhere.
    const assistantOn = Boolean(data.home);
    titleWrap.append(
      make("h1", null, "What should we work on?"),
      make("p", null, `${proj} · ${home.summary || "All quiet — ready when you are."}`),
    );
    brandRow.append(orb, titleWrap);
    const statusText = needsCount > 0 ? `${needsCount} need you` : activeWorkCount > 0 ? `${activeWorkCount} working` : "All quiet";
    heroTop.append(brandRow, make("span", `rebot-status-pill${needsCount > 0 ? " is-alert" : ""}`, statusText));

    const form = make("form", "rebot-prompt-form");
    const input = make("input", "rebot-prompt-input");
    input.type = "text";
    input.setAttribute("aria-label", "Describe a task");
    input.placeholder = assistantOn
      ? 'Describe a task, or ask "what needs me?"…'
      : "Describe a task: build, fix, explain…";
    const reply = make("div", "rebot-reply");
    reply.setAttribute("role", "status");
    reply.setAttribute("aria-live", "polite");
    reply.hidden = true;
    const bar = make("div", "rebot-prompt-bar");
    const left = make("div", "rebot-prompt-left");
    const voiceBtn = buildVoiceButton(input, form);
    if (voiceBtn) left.append(voiceBtn);
    const clearOn = Boolean(globalThis.RecodeAgentReady?.isClearLabelsOn?.());
    const clearBtn = btn(
      clearOn ? "Labels: On" : "Clear Labels",
      `rebot-chip-btn rebot-prompt-shortcut${clearOn ? " is-clear-on" : ""}`,
      () => globalThis.RecodeAgentReady?.setClearLabels?.(!globalThis.RecodeAgentReady.isClearLabelsOn(), true),
      "Toggle Clear Labels Mode",
    );
    clearBtn.dataset.clearLabelsToggle = "1";
    clearBtn.setAttribute("aria-pressed", clearOn ? "true" : "false");
    // The spoken briefing and label switch only make sense next to the cloud assistant.
    if (assistantOn) {
      left.append(
        btn("Brief me", "rebot-chip-btn", () => {
          speak(home.summary || "All quiet.");
          globalThis.RecodeAgentReady?.showOutcome?.("Briefing", home.summary || "All quiet.");
        }, "Read the status briefing aloud"),
        clearBtn,
      );
    }
    const alertsChip = assistantOn ? globalThis.RecodeCloudOnboard?.buildAlertsChip?.(data.alerts, refreshHome) : null;
    if (alertsChip) left.append(alertsChip);
    left.append(
      btn("Run in background", "rebot-chip-btn rebot-route-btn", () => startInBackground(input),
        "Open background tasks with this text, to run on its own copy of the project"),
    );
    if (assistantOn) {
      left.append(btn("Ask the assistant", "rebot-chip-btn rebot-route-btn", () => askAssistant(),
        "Ask the cloud assistant about your work instead of starting a task"));
    }
    const sendBtn = btn("Start", "rebot-send-btn", null, "Start this task in the chat");
    sendBtn.type = "submit";
    const right = make("div", "rebot-prompt-right");
    right.append(sendBtn);
    bar.append(left, right);
    form.append(input, bar);
    form.addEventListener("submit", (ev) => {
      ev.preventDefault();
      const text = input.value.trim();
      if (!text) {
        input.focus();
        return;
      }
      startInChat(text);
      input.value = "";
    });
    async function askAssistant() {
      const text = input.value.trim();
      if (!text) {
        input.focus();
        return;
      }
      sendBtn.disabled = true;
      sendBtn.setAttribute("aria-busy", "true");
      try {
        const res = await api("POST", "/api/bots/cloud/rebot", { text });
        reply.textContent = res.reply || "On it.";
        reply.hidden = false;
        globalThis.RecodeAgentReady?.showOutcome?.("Sent to the assistant", res.reply || text);
        input.value = "";
        void refreshHome();
      } catch (e) {
        reply.textContent = e.message;
        reply.hidden = false;
        globalThis.RecodeAgentReady?.showOutcome?.("The assistant could not answer", e.message, "error");
      } finally {
        sendBtn.disabled = false;
        sendBtn.removeAttribute("aria-busy");
      }
    }

    const stats = make("div", "rebot-stats");
    const tiles = [
      ["Needs you", needsCount, needsCount > 0 ? "is-alert" : "", "rebot-sec-needs"],
      ["Active work", activeWorkCount, activeWorkCount > 0 ? "is-live" : "", "rebot-sec-work"],
    ];
    if (assistantOn) {
      tiles.push(
        ["Preview links", counts.portals || 0, (counts.portals || 0) > 0 ? "is-live" : "", "rebot-sec-portals"],
        ["Apps running", counts.boxes_running || 0, (counts.boxes_running || 0) > 0 ? "is-live" : "", "rebot-sec-boxes"],
      );
    }
    for (const [label, value, cls, target] of tiles) {
      const tile = make("button", `rebot-stat${cls ? ` ${cls}` : ""}`);
      tile.type = "button";
      tile.append(make("strong", null, String(value)), make("span", null, label));
      tile.addEventListener("click", () => document.getElementById(target)?.scrollIntoView({ behavior: "smooth", block: "nearest" }));
      stats.append(tile);
    }
    hero.append(heroTop, form, reply, stats);
    shell.append(hero);

    // 2. Connect Model Banner (only when 0 providers are connected)
    const connected = (data.providers?.providers || []).filter((p) => p.connected);
    if (data.providers && connected.length === 0) {
      const banner = make("section", "rebot-connect-banner");
      const info = make("div");
      info.append(
        make("strong", null, "Connect an AI model to start building"),
        make("span", null, "Sign in with your ChatGPT plan, Claude plan, or paste a DeepSeek / API key."),
      );
      banner.append(info, btn("Connect a Model", "button primary", () => document.getElementById("models-trigger")?.click()));
      shell.append(banner);
    }

    // 3. Bento Workspace Grid
    const bento = make("div", "rebot-bento");
    if (needsCount > 0) {
      const { sec, list } = makePanel("rebot-sec-needs", "Needs your decision", pill(`${needsCount} waiting`, "wait"), true);
      for (const r of trippedRuns) {
        list.append(makeCard(
          r.title || r.prompt || r.id, "Spend fuse tripped", "wait",
          "Walk Away paused cleanly at your hard spend cap.",
          [btn("Inspect & Bump Cap", "button primary", () => jumpTo("nav-walkaway"))],
        ));
      }
      for (const rel of (home.releases || []).filter((r) => r.state === "awaiting_promote")) {
        const acts = [];
        if (rel.staged_url) acts.push(extLink("Open Preview", rel.staged_url, "button quiet"));
        acts.push(btn("Promote to Prod", "button primary", async (b) => {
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
          [btn("Review & Answer", "button primary", () => jumpTo("nav-bots"))],
        ));
      }
      bento.append(sec);
    }

    const projSec = assistantOn ? globalThis.RecodeCloudOnboard?.buildProjectsPanel?.(data.projects, refreshHome) : null;
    if (projSec) bento.append(projSec);

    const work = makePanel("rebot-sec-work", "Active Work", btn("+ Walk Away", "button quiet", () => jumpTo("nav-walkaway")));
    for (const r of runs.slice(0, 4)) {
      const tone = r.status === "COMPLETED" ? "ok" : r.status === "FUSE_BLOWN" ? "wait" : "run";
      const spent = ((r.spend_cents || 0) / 100).toFixed(2);
      const cap = ((r.cap_cents || 0) / 100).toFixed(2);
      work.list.append(makeCard(r.title || r.prompt || r.id, r.status || "active", tone, `Spend $${spent} / $${cap} · ${r.branch || "isolated worktree"}`));
    }
    for (const t of (home.working || []).slice(0, 4)) {
      work.list.append(makeCard(`${t.bot_name} · ${t.title}`, t.state || "working", "run"));
    }
    if (!work.list.childNodes.length) {
      work.list.append(make("div", "rebot-empty", "Nothing running. Describe a task above to start one."));
    }
    bento.append(work.sec);

    // Preview links, always-on apps and build Macs live on the cloud server only.
    if (!assistantOn) {
      shell.append(bento);
      view.replaceChildren(shell);
      return;
    }

    const portals = makePanel("rebot-sec-portals", "Preview links", btn("+ New preview link", "button quiet", () => openNewPortalModal(data.ports), "Create a new preview link"));
    for (const p of home.portals || []) {
      portals.list.append(makeCard(`${p.name} (:${p.target_port})`, "Live", "ok", null, [
        extLink("Open & Comment", withToken(p.url), "button primary", `Open and comment on the ${p.name} preview`),
        btn("Stop", "button quiet", async (b) => {
          b.disabled = true;
          b.setAttribute("aria-busy", "true");
          try {
            await api("POST", `/api/bots/${encodeURIComponent(p.bot_id)}/portals/${encodeURIComponent(p.id)}/stop`, {});
            globalThis.RecodeAgentReady?.showOutcome?.("Preview link stopped", p.name);
            await refreshHome();
          } finally { b.disabled = false; b.removeAttribute("aria-busy"); }
        }, `Stop the ${p.name} preview link`),
      ]));
    }
    if (!portals.list.childNodes.length) {
      portals.list.append(make("div", "rebot-empty", "Expose any dev server port with a private HTTPS preview link and Tap-to-Comment overlay."));
    }
    bento.append(portals.sec);

    const boxes = makePanel("rebot-sec-boxes", "Always-on apps", btn("+ New app", "button quiet", openNewBoxModal, "Create a new always-on app"));
    for (const b of home.boxes || []) {
      const tone = b.state === "running" ? "ok" : b.state === "failed" ? "bad" : "wait";
      const acts = [];
      if (b.state === "running") acts.push(extLink("Open", withToken(b.url), "button primary", `Open ${b.name} box`));
      const opLabel = b.state === "running" ? "Restart" : "Start";
      acts.push(
        btn("Change by chat", "button quiet", () => openBoxEditModal(b), `Change the ${b.name} app by chat`),
        btn(opLabel, "button quiet", async (el) => {
          el.disabled = true;
          el.setAttribute("aria-busy", "true");
          try {
            await api("POST", `/api/bots/cloud/boxes/${encodeURIComponent(b.slug)}/${b.state === "running" ? "restart" : "start"}`, {});
            globalThis.RecodeAgentReady?.showOutcome?.(`App ${b.state === "running" ? "restarted" : "started"}`, b.name);
            await refreshHome();
          } finally { el.disabled = false; el.removeAttribute("aria-busy"); }
        }, `${opLabel} ${b.name} box`),
      );
      boxes.list.append(makeCard(b.name, b.state, tone, `/box/${b.slug}/ · :${b.port}`, acts));
    }
    if (!boxes.list.childNodes.length) {
      boxes.list.append(make("div", "rebot-empty", "Keep internal dashboards, wikis, or mini web apps running 24/7 on your server, and change them by chat."));
    }
    bento.append(boxes.sec);

    const sats = makePanel("rebot-sec-sats", "Macs for builds", btn("+ Connect Mac", "button quiet", openEnrollMacModal));
    for (const s of home.satellites || []) {
      sats.list.append(makeCard(s.name, s.online ? "Online" : "Offline", s.online ? "ok" : "wait", `${s.os || "macOS"}/${s.arch || "arm64"} · busy: ${s.busy || 0}`));
    }
    if (!sats.list.childNodes.length) {
      sats.list.append(make("div", "rebot-empty", "Connect your Mac Mini over Tailscale to build & test native macOS and iOS apps remotely."));
    }
    bento.append(sats.sec);

    shell.append(bento);
    view.replaceChildren(shell);
  }

  async function refreshHome() {
    // Ask the cloud service first, once; with no cloud routes the rest of its calls are skipped.
    const cloudGet = async (path, fallback) => {
      if (cloudAvailable === false) return fallback;
      try {
        return await api("GET", path);
      } catch (e) {
        if (e.status === 404 && path === "/api/bots/cloud/home") cloudAvailable = false;
        return fallback;
      }
    };
    const homeRes = await cloudGet("/api/bots/cloud/home", null);
    if (homeRes) cloudAvailable = true;
    const [portsRes, runsRes, providersRes, projectsRes, alertsRes] = await Promise.all([
      cloudGet("/api/bots/cloud/ports", { ports: [] }),
      api("GET", "/api/walkaway/runs").catch(() => []),
      api("GET", "/api/providers").catch(() => null),
      cloudGet("/api/bots/cloud/projects", null),
      cloudGet("/api/bots/cloud/alerts", null),
    ]);
    const runs = Array.isArray(runsRes) ? runsRes : runsRes?.runs || [];
    if (homeOpen) {
      renderHome({
        home: homeRes,
        ports: portsRes?.ports || [],
        runs,
        providers: providersRes,
        projects: projectsRes,
        alerts: alertsRes,
      });
    }
  }

  // ---- Replace Raw CLI Errors in Chat Timeline with Friendly 1-Click Action Cards ----
  function classifyRawError(rawText) {
    const t = String(rawText || "");
    if (/ANTHROPIC_API_KEY|OPENAI_API_KEY|DEEPSEEK_API_KEY|GEMINI_API_KEY|connect Claude|no API key|--mock|not signed in/i.test(t)) {
      return {
        kind: "is-model",
        title: "Connect an AI model to start",
        body: "Pick your ChatGPT plan, Claude plan, or add a DeepSeek / API key in Models — takes 5 seconds.",
        primary: { label: "Connect a Model", action: () => document.getElementById("models-trigger")?.click() },
        secondary: { label: "Open Home", action: () => setHomeActive(true) },
      };
    }
    if (/permission mode is ask|cannot ask|--gate workspace|needs approval/i.test(t)) {
      return {
        kind: "is-perm",
        title: "Permission needed to make changes",
        body: "This session is in Ask mode. Switch to Workspace Auto so agents can edit files and run checks cleanly.",
        primary: { label: "Change Permissions", action: () => document.getElementById("perm-trigger")?.click() },
      };
    }
    if (/The agent stopped:|agent process exited|did not finish safely/i.test(t)) {
      return {
        kind: "",
        title: "Session paused",
        body: "Start a fresh conversation or check your connected model to continue.",
        primary: { label: "New Conversation", action: () => document.getElementById("rail-new-chat-btn")?.click() },
        secondary: { label: "Models", action: () => document.getElementById("models-trigger")?.click() },
      };
    }
    return null;
  }

  function upgradeTimelineErrorRow(row) {
    if (!row || row.dataset?.rebotUpgraded === "1" || !row.classList?.contains("entry")) return;
    const bodyEl = row.querySelector(".entry-body");
    if (!bodyEl) return;
    const raw = (bodyEl.textContent || "").trim();
    const spec = classifyRawError(raw);
    if (!spec) return;
    row.dataset.rebotUpgraded = "1";
    const card = make("div", `rebot-friendly-card${spec.kind ? ` ${spec.kind}` : ""}`);
    card.append(make("h3", "rebot-friendly-title", spec.title), make("p", "rebot-friendly-body", spec.body));
    const actions = make("div", "rebot-friendly-actions");
    if (spec.primary) actions.append(btn(spec.primary.label, "button primary", spec.primary.action));
    if (spec.secondary) actions.append(btn(spec.secondary.label, "button quiet", spec.secondary.action));
    card.append(actions);
    const details = make("details", "rebot-friendly-details");
    details.append(make("summary", null, "Technical details"), make("pre", null, raw));
    card.append(details);
    bodyEl.replaceChildren(card);
  }

  function setupFriendlyErrors() {
    const timeline = document.getElementById("timeline");
    if (!timeline) return;
    timeline.querySelectorAll(".entry").forEach(upgradeTimelineErrorRow);
    const obs = new MutationObserver((mutations) => {
      for (const m of mutations) {
        for (const node of m.addedNodes) {
          if (node.nodeType === 1) upgradeTimelineErrorRow(node);
        }
      }
    });
    obs.observe(timeline, { childList: true });
  }

  function boot() {
    setupToolsFolder();
    setupFriendlyErrors();
    document.getElementById("nav-home")?.addEventListener("click", () => setHomeActive(true));
    document.querySelectorAll(".rail-nav .rail-item:not(#nav-home)").forEach((item) => {
      item.addEventListener("click", () => { if (homeOpen) setHomeActive(false); });
    });
    document.getElementById("rail-new-chat-btn")?.addEventListener("click", () => { if (homeOpen) setHomeActive(false); });

    // On remote HTTPS Cloud Box (Mac app & iPhone), open straight into Rebot Home as the front door.
    let isRemoteCloud = false;
    try { isRemoteCloud = location.protocol === "https:"; } catch {}
    if (isRemoteCloud && token()) setHomeActive(true);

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
      openNewBox: () => {
        setHomeActive(true);
        openNewBoxModal();
      },
      openEnrollMac: () => {
        setHomeActive(true);
        void openEnrollMacModal();
      },
      classifyRawError,
    };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();
