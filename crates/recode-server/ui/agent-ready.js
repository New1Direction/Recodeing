"use strict";
// Agent-Ready UX & Accessibility Layer:
//  1) Plain-English ⌘K Command Palette items + tokenized ranking + live state context
//  2) Single-layer Escape stack guard (eliminates double-Escape / multi-modal collisions)
//  3) Clear Labels Mode ("Make Actions Visually Recognizable") + zero-shift Action Outcome HUD
//  4) Continuous DOM/macOS Accessibility (AX) hardening + WebMCP Rebot/Walk Away tool registration
//  5) Friendly cards with one-click fixes in place of raw errors in the chat
// Pure DOM nodes only.
(() => {
  const CLEAR_LABELS_KEY = "recode.ux.clear_labels";
  const OUTCOME_TTL_MS = 6000;

  let outcomeTimer = null;
  let lastOutcome = { title: "", detail: "", tone: "ok", at: 0 };
  let outcomeHud = null;

  function make(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined && text !== null) node.textContent = String(text);
    return node;
  }

  // ---- 1. Clear Labels Mode ("Make Actions Visually Recognizable") ----
  function isClearLabelsOn() {
    return document.documentElement?.dataset?.clearLabels === "on";
  }

  function setClearLabels(enabled, announce = true) {
    const on = Boolean(enabled);
    if (document.documentElement) {
      document.documentElement.dataset.clearLabels = on ? "on" : "off";
    }
    try {
      localStorage.setItem(CLEAR_LABELS_KEY, on ? "1" : "0");
    } catch {}
    document.querySelectorAll("[data-clear-labels-toggle]").forEach((btn) => {
      btn.setAttribute("aria-pressed", on ? "true" : "false");
      btn.classList.toggle("is-clear-on", on);
      btn.textContent = on ? "Labels: On" : "Clear Labels";
    });
    if (announce) {
      showOutcome(
        on ? "Clear Labels Mode enabled" : "Clear Labels Mode off",
        on ? "Text labels and persistent controls are now visible on screen." : "Returned to compact icon layout.",
        "ok",
      );
    }
    return on;
  }

  function restoreClearLabels() {
    let saved = false;
    try {
      saved = localStorage.getItem(CLEAR_LABELS_KEY) === "1";
    } catch {}
    setClearLabels(saved, false);
  }

  // ---- 2. Zero-Layout-Shift Persistent Action Outcome HUD ----
  function ensureOutcomeHud() {
    if (outcomeHud && outcomeHud.isConnected) return outcomeHud;
    const hud = make("div", "ar-outcome-hud");
    hud.id = "rebot-outcome-hud";
    hud.setAttribute("role", "status");
    hud.setAttribute("aria-live", "polite");
    hud.setAttribute("aria-atomic", "true");
    hud.hidden = true;

    const dot = make("span", "ar-outcome-dot");
    dot.setAttribute("aria-hidden", "true");
    const textWrap = make("div", "ar-outcome-text");
    const titleEl = make("span", "ar-outcome-title");
    const detailEl = make("span", "ar-outcome-detail");
    textWrap.append(titleEl, detailEl);
    const closeBtn = make("button", "ar-outcome-close", "Dismiss");
    closeBtn.type = "button";
    closeBtn.setAttribute("aria-label", "Dismiss status message");
    closeBtn.addEventListener("click", () => {
      hud.hidden = true;
      if (outcomeTimer) { clearTimeout(outcomeTimer); outcomeTimer = null; }
    });
    hud.append(dot, textWrap, closeBtn);
    (document.body || document.documentElement)?.append(hud);
    outcomeHud = hud;
    return hud;
  }

  function showOutcome(title, detail = "", tone = "ok") {
    lastOutcome = { title: String(title || ""), detail: String(detail || ""), tone, at: Date.now() };
    if (typeof document === "undefined" || !document.body) return lastOutcome;
    const hud = ensureOutcomeHud();
    hud.classList.remove("is-warn", "is-error");
    if (tone === "warn") hud.classList.add("is-warn");
    if (tone === "error") hud.classList.add("is-error");
    const titleEl = hud.querySelector(".ar-outcome-title");
    const detailEl = hud.querySelector(".ar-outcome-detail");
    if (titleEl) titleEl.textContent = lastOutcome.title;
    if (detailEl) {
      detailEl.textContent = lastOutcome.detail;
      detailEl.hidden = !lastOutcome.detail;
    }
    hud.hidden = false;
    if (outcomeTimer) clearTimeout(outcomeTimer);
    outcomeTimer = setTimeout(() => {
      hud.hidden = true;
      outcomeTimer = null;
    }, OUTCOME_TTL_MS);
    return lastOutcome;
  }

  // ---- 3. Plain-English ⌘K Command Palette Items + Tokenized Ranking ----
  function currentViewLabel() {
    return (document.getElementById("breadcrumb-view")?.textContent || "Chat").trim();
  }

  function extraCmdkItems() {
    const view = currentViewLabel();
    const clearOn = isClearLabelsOn();
    const toolsOpen = document.getElementById("rail-tools-toggle")?.getAttribute("aria-expanded") === "true";
    const isRemoteHttps = (() => {
      try { return location.protocol === "https:"; } catch { return false; }
    })();

    const items = [
      {
        title: view === "Home" ? "Home (current)" : "Open Home",
        desc: "See what needs you, running work, preview links, always-on apps and build Macs",
        cat: "Rebot",
        keywords: "home rebot dashboard overview status what needs me cloud",
        run: () => {
          globalThis.RecodeRebotHome?.open?.();
          showOutcome("Opened Home", "Showing what needs you, running work, preview links and always-on apps.");
        },
      },
      {
        title: "What needs me?",
        desc: "A spoken summary of decisions waiting for you, previews ready to promote, preview links and always-on apps",
        cat: "Rebot",
        keywords: "rebot what needs me status briefing summary voice check",
        run: async () => {
          globalThis.RecodeRebotHome?.open?.();
          try {
            const tok = sessionStorage.getItem("recode-session-token") || "";
            const headers = { "Content-Type": "application/json" };
            if (tok) headers.Authorization = `Bearer ${tok}`;
            const res = await fetch("/api/bots/cloud/rebot", {
              method: "POST",
              credentials: "same-origin",
              headers,
              body: JSON.stringify({ text: "What needs me?" }),
            });
            const data = await res.json().catch(() => ({}));
            showOutcome("Briefing", data.reply || "All quiet — nothing is waiting on you.");
          } catch {
            showOutcome("Briefing", "Opened Home.");
          }
        },
      },
      {
        title: view === "Background Runs" ? "Background Runs (Current)" : "Open Background Runs — Parallel Worktrees",
        desc: "Launch 1–10 isolated Git worktrees with hard spend cap, orbd firewall & Proof Cards",
        cat: "Background Runs",
        keywords: "background runs walk away parallel worktree spend fuse cap race proof card launch",
        run: () => {
          document.getElementById("nav-walkaway")?.click();
          showOutcome("Opened Background Runs", "Ready to launch bounded parallel worktree runs.");
        },
      },
      {
        title: "Add Project or Clone GitHub Repo",
        desc: "Clone a GitHub repository (owner/repo) onto this host and set it up as a project in one tap",
        cat: "Projects",
        keywords: "add project clone github repo repository workspace switch",
        run: () => {
          globalThis.RecodeRebotHome?.open?.();
          void globalThis.RecodeCloudOnboard?.openAddProject?.();
        },
      },
      {
        title: "Configure Phone Push Alerts (ntfy / Discord / Slack)",
        desc: "Buzz your iPhone or Android when the assistant finishes a job, opens a preview link, or needs an answer",
        cat: "Alerts",
        keywords: "phone push alerts notifications ntfy discord slack ping iphone buzz",
        run: () => {
          globalThis.RecodeRebotHome?.open?.();
          void globalThis.RecodeCloudOnboard?.openPhoneAlerts?.();
        },
      },
      {
        title: "Send Test Phone Push Ping",
        desc: "Deliver an immediate test alert to your configured ntfy, Discord, or Slack channel",
        cat: "Alerts",
        keywords: "test ping push alert notification phone verify",
        run: async () => {
          try {
            await globalThis.RecodeCloudOnboard?.sendTestPing?.();
          } catch (e) {
            showOutcome("Alert not configured yet", e.message, "warn");
            void globalThis.RecodeCloudOnboard?.openPhoneAlerts?.();
          }
        },
      },
      {
        title: "Create a preview link (tap to comment)",
        desc: "Expose a dev server port over HTTPS where you can tap to comment",
        cat: "Preview links",
        keywords: "new portal create live preview url dev port tap comment share",
        run: () => {
          globalThis.RecodeRebotHome?.openNewPortal?.();
        },
      },
      {
        title: "Create an always-on app",
        desc: "Host a persistent web app, dashboard, or wiki on your cloud server",
        cat: "Always-on apps",
        keywords: "new box create always on host service app dashboard wiki",
        run: () => {
          globalThis.RecodeRebotHome?.openNewBox?.();
        },
      },
      {
        title: "Connect a Mac for builds",
        desc: "Mint a one-time enrollment command to link your Mac Mini for native macOS/iOS builds",
        cat: "Build Macs",
        keywords: "connect mac mini satellite enroll ios xcode runner tailscale",
        run: () => {
          globalThis.RecodeRebotHome?.openEnrollMac?.();
        },
      },
      {
        title: clearOn ? "Turn Off Clear Labels Mode (Currently On)" : "Turn On Clear Labels Mode (Make Actions Visually Recognizable)",
        desc: "Show explicit text labels on icon buttons and keep hover controls permanently visible",
        cat: "Accessibility",
        keywords: "clear labels accessible vision agent skydive readable text buttons hover",
        run: () => setClearLabels(!isClearLabelsOn(), true),
      },
      {
        title: "Connect or Switch AI Model (ChatGPT, Claude, DeepSeek)",
        desc: "Open Models sheet to manage ChatGPT plan, Claude plan, DeepSeek V4.1 Flash, or API keys",
        cat: "Models",
        keywords: "models connect chatgpt claude deepseek openai gemini api key provider switch",
        run: () => {
          document.getElementById("models-trigger")?.click();
          showOutcome("Opened Models", "Connect or switch your active AI provider.");
        },
      },
      {
        title: "Start New Conversation in Chat",
        desc: "Open Chat and begin a fresh coding conversation",
        cat: "Chat",
        keywords: "new chat conversation fresh thread prompt message",
        run: () => {
          document.getElementById("rail-new-chat-btn")?.click();
          showOutcome("Started new conversation", "Chat composer is ready.");
        },
      },
      {
        title: "Change Permission Mode (Ask / Dev Allowlist / Workspace Auto / Full)",
        desc: "Open permission settings for file edits and shell commands",
        cat: "Safety",
        keywords: "permissions gate safety ask auto workspace full access allowlist",
        run: () => {
          document.getElementById("perm-trigger")?.click();
          showOutcome("Opened Permissions", "Select how agents ask before editing or running commands.");
        },
      },
      {
        title: toolsOpen ? "Collapse Tools Folder in Sidebar" : "Expand Tools Folder in Sidebar",
        desc: "Toggle visibility of Bots, Swarms, Pressings, Sandbox, Browser, CLI & Labs",
        cat: "Layout",
        keywords: "tools folder sidebar bots swarms pressings sandbox cli labs expand collapse",
        run: () => {
          document.getElementById("rail-tools-toggle")?.click();
          showOutcome(toolsOpen ? "Collapsed Tools folder" : "Expanded Tools folder");
        },
      },
    ];

    if (isRemoteHttps) {
      items.push({
        title: "Copy Private Cloud Link",
        desc: "Copy your private Tailscale HTTPS link (with token) for iPhone or Mac app sign-in",
        cat: "Cloud",
        keywords: "copy cloud link token iphone qr tailscale url",
        run: async () => {
          const tok = sessionStorage.getItem("recode-session-token") || "";
          if (!tok) {
            showOutcome("No cloud token loaded", "Sign in using your private link first.", "warn");
            return;
          }
          try {
            await navigator.clipboard.writeText(`${location.origin}/#${tok}`);
            showOutcome("Copied private cloud link", "Paste into iPhone Safari or Mac app (⌘⇧K).");
          } catch {
            showOutcome("Clipboard blocked", "Open More → Copy Private Cloud Link.", "warn");
          }
        },
      });
    }
    return items;
  }

  function filterCmdk(catalog, rawQuery) {
    const q = String(rawQuery || "").trim().toLowerCase();
    if (!q) return catalog;
    const tokens = q.split(/\s+/).filter(Boolean);
    const scored = [];
    for (const item of catalog) {
      const title = String(item.title || "").toLowerCase();
      const desc = String(item.desc || "").toLowerCase();
      const cat = String(item.cat || "").toLowerCase();
      const kw = String(item.keywords || "").toLowerCase();
      const haystack = `${title} ${desc} ${cat} ${kw}`;
      if (!tokens.every((tok) => haystack.includes(tok))) continue;
      let score = 0;
      if (title === q) score += 100;
      else if (title.startsWith(q)) score += 60;
      else if (title.includes(q)) score += 40;
      for (const tok of tokens) {
        if (title.includes(tok)) score += 15;
        if (cat.includes(tok)) score += 8;
        if (kw.includes(tok)) score += 5;
      }
      scored.push({ item, score });
    }
    scored.sort((a, b) => b.score - a.score);
    return scored.map((entry) => entry.item);
  }

  // ---- 4. Single-Layer Escape Stack Guard (No Double-Escape Collisions) ----
  function handleEscape(event) {
    const isVisible = (el) => Boolean(el && !el.hidden && el.offsetParent !== null);

    // 1) Topmost Rebot sheet
    const rebotSheet = document.querySelector(".rebot-sheet");
    if (rebotSheet) {
      event?.preventDefault?.();
      rebotSheet.querySelector(".rebot-sheet-head button")?.click();
      return true;
    }
    // 2) Bots sheet
    const botsSheet = document.querySelector(".bots-sheet");
    if (botsSheet) {
      event?.preventDefault?.();
      botsSheet.querySelector(".bots-sheet-close, button[aria-label='Close']")?.click();
      return true;
    }
    // 3) ⌘K Command Palette
    const cmdk = document.getElementById("cmdk-modal");
    if (cmdk && !cmdk.hidden) {
      event?.preventDefault?.();
      cmdk.hidden = true;
      document.getElementById("rail-cmdk-btn")?.focus();
      return true;
    }
    // 4) Specific open modal/popover (close ONLY the single topmost one)
    const closers = [
      ["shortcuts-modal", "shortcuts-close-btn"],
      ["models-modal", "models-close"],
      ["changes-modal", "changes-close"],
      ["handoff-modal", "handoff-close"],
      ["workspace-popover", "workspace-close"],
      ["theme-popover", "theme-close"],
      ["perm-popover", "perm-close"],
      ["vault-popover", "vault-close"],
      ["memory-popover", "memory-close"],
    ];
    for (const [modalId, closeBtnId] of closers) {
      const m = document.getElementById(modalId);
      if (isVisible(m)) {
        event?.preventDefault?.();
        document.getElementById(closeBtnId)?.click();
        return true;
      }
    }
    // 5) Dropdown menus / mobile drawer
    const shell = document.querySelector(".app-shell");
    if (shell?.classList.contains("mobile-rail-open")) {
      event?.preventDefault?.();
      shell.classList.remove("mobile-rail-open");
      return true;
    }
    return false;
  }

  // ---- 5. Accessibility (macOS AX / ARIA) Hardening + Live Audit ----
  function readableFallbackName(el) {
    const existing =
      el.getAttribute("aria-label") ||
      el.getAttribute("aria-labelledby") ||
      (el.id && document.querySelector(`label[for="${CSS.escape(el.id)}"]`)?.textContent?.trim());
    if (existing) return null;
    if (el.closest("label")?.textContent?.trim()) return null;

    const title = (el.getAttribute("title") || "").trim();
    const ph = (el.getAttribute("placeholder") || "").trim();
    if (title) return title;
    if (ph) return ph.replace(/…+$/, "").slice(0, 80);

    const id = (el.id || "").replace(/[-_]+/g, " ").trim();
    if (id) return id.charAt(0).toUpperCase() + id.slice(1);
    return null;
  }

  function hardenAccessibility(root = document) {
    if (!root?.querySelectorAll) return 0;
    let fixed = 0;
    for (const el of root.querySelectorAll("input:not([type='hidden']), textarea, select")) {
      const name = readableFallbackName(el);
      if (name) {
        el.setAttribute("aria-label", name);
        fixed += 1;
      }
    }
    for (const el of root.querySelectorAll("button")) {
      const txt = (el.textContent || "").trim();
      if (txt.length >= 2) continue;
      const name = readableFallbackName(el);
      if (name) {
        el.setAttribute("aria-label", name);
        fixed += 1;
      }
    }
    return fixed;
  }

  function auditAccessibility() {
    const unlabeled = [];
    for (const el of document.querySelectorAll("input:not([type='hidden']), textarea, select, button")) {
      if (el.hidden || el.closest("[hidden]")) continue;
      const tag = el.tagName.toLowerCase();
      const hasAria = Boolean(el.getAttribute("aria-label") || el.getAttribute("aria-labelledby"));
      const hasForLabel = Boolean(el.id && document.querySelector(`label[for="${CSS.escape(el.id)}"]`));
      const hasWrapLabel = Boolean(el.closest("label")?.textContent?.trim());
      const txt = tag === "button" ? (el.textContent || "").trim() : "";
      const hasName = hasAria || hasForLabel || hasWrapLabel || txt.length >= 2;
      if (!hasName) unlabeled.push({ tag, id: el.id || null, text: txt });
    }
    return { unlabeledCount: unlabeled.length, unlabeled };
  }

  // ---- 6. Extended WebMCP Registration (Rebot + Walk Away + Portals + Boxes) ----
  function registerAgentTools() {
    const tools = [
      {
        name: "recode.open_rebot_home",
        description: "Open Home, showing what needs you, running work, preview links and always-on apps.",
        readOnlyHint: true,
        inputSchema: { type: "object", properties: {} },
        execute: async () => { globalThis.RecodeRebotHome?.open?.(); showOutcome("Opened Home"); return { ok: true, view: "Home" }; },
      },
      {
        name: "recode.rebot_ask",
        description: "Send a question or coding task to the assistant (sets up the project assistant if needed).",
        readOnlyHint: false,
        inputSchema: { type: "object", properties: { text: { type: "string", description: "Prompt or status query such as 'What needs me?'" } }, required: ["text"] },
        execute: async (args) => {
          const text = String(args?.text || "").trim();
          if (!text) throw new Error("text is required");
          const tok = sessionStorage.getItem("recode-session-token") || "";
          const headers = { "Content-Type": "application/json", ...(tok ? { Authorization: `Bearer ${tok}` } : {}) };
          const res = await fetch("/api/bots/cloud/rebot", { method: "POST", credentials: "same-origin", headers, body: JSON.stringify({ text }) });
          const data = await res.json().catch(() => ({}));
          if (!res.ok) throw new Error(data.error || `HTTP ${res.status}`);
          showOutcome("Rebot", data.reply || "On it.");
          return data;
        },
      },
      {
        name: "recode.open_walkaway",
        description: "Open Walk Away to launch or inspect parallel isolated Git worktrees with hard spend caps and orbd egress firewall.",
        readOnlyHint: true,
        inputSchema: { type: "object", properties: {} },
        execute: async () => { document.getElementById("nav-walkaway")?.click(); showOutcome("Opened Walk Away"); return { ok: true, view: "Walk Away" }; },
      },
      {
        name: "recode.set_clear_labels",
        description: "Enable or disable Clear Labels Mode (adds text labels to icon buttons and keeps hover controls visible).",
        readOnlyHint: false,
        inputSchema: { type: "object", properties: { enabled: { type: "boolean" } }, required: ["enabled"] },
        execute: async (args) => ({ ok: true, clear_labels: setClearLabels(Boolean(args?.enabled), true) }),
      },
      {
        name: "recode.open_add_project",
        description: "Open the 1-click Add Project sheet to clone a GitHub repo or attach a folder.",
        readOnlyHint: false,
        inputSchema: { type: "object", properties: {} },
        execute: async () => { globalThis.RecodeRebotHome?.open?.(); await globalThis.RecodeCloudOnboard?.openAddProject?.(); return { ok: true, sheet: "Add Project" }; },
      },
      {
        name: "recode.open_phone_alerts",
        description: "Open the Phone Push Alerts configuration sheet (ntfy, Discord, Slack, Test Ping).",
        readOnlyHint: false,
        inputSchema: { type: "object", properties: {} },
        execute: async () => { globalThis.RecodeRebotHome?.open?.(); await globalThis.RecodeCloudOnboard?.openPhoneAlerts?.(); return { ok: true, sheet: "Phone Push Alerts" }; },
      },
      {
        name: "recode.get_ui_state",
        description: "Inspect current Recodeing UI view, Clear Labels state, last action outcome, and accessibility health.",
        readOnlyHint: true,
        inputSchema: { type: "object", properties: {} },
        execute: async () => ({
          view: currentViewLabel(),
          clear_labels: isClearLabelsOn(),
          last_outcome: lastOutcome,
          ax: auditAccessibility(),
        }),
      },
    ];

    const map = new Map();
    for (const tool of tools) {
      map.set(tool.name, tool);
      if (navigator?.modelContext && typeof navigator.modelContext.registerTool === "function") {
        try {
          navigator.modelContext.registerTool({
            name: tool.name,
            description: tool.description,
            inputSchema: tool.inputSchema,
            annotations: { readOnlyHint: tool.readOnlyHint },
            execute: tool.execute,
          });
        } catch {}
      }
    }
    globalThis.RecodeAgentTools = {
      list: () => tools.map(({ name, description, readOnlyHint, inputSchema }) => ({ name, description, readOnlyHint, inputSchema })),
      invoke: async (name, args = {}) => {
        const t = map.get(name);
        if (!t) throw new Error(`Unknown tool: ${name}`);
        return await t.execute(args);
      },
    };
  }

  function btn(label, cls, onClick) {
    const node = make("button", cls || "button quiet", label);
    node.type = "button";
    if (onClick) node.addEventListener("click", () => onClick(node));
    return node;
  }

  // First run: with no account connected a turn can only fail, so the page asks for one first.
  function connectedAccounts(state) {
    return (state?.providers || []).filter((p) => p.connected).map((p) => p.id);
  }
  // ---- Friendly cards in place of raw errors in the chat (model, permission, stopped agent) ----
  function classifyRawError(rawText) {
    const t = String(rawText || "");
    if (/ANTHROPIC_API_KEY|OPENAI_API_KEY|DEEPSEEK_API_KEY|GEMINI_API_KEY|connect Claude|no API key|--mock|not signed in/i.test(t)) {
      return {
        kind: "is-model",
        title: "Connect an AI model to start",
        body: "Pick your ChatGPT plan, Claude plan, or add a DeepSeek / API key in Models — takes 5 seconds.",
        primary: { label: "Connect a Model", action: () => document.getElementById("models-trigger")?.click() },
        secondary: { label: "Open Home", action: () => globalThis.RecodeRebotHome?.open?.() },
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
    document.addEventListener("recode-thread", ({ detail }) => obs.observe(detail, { childList: true }));
  }

  async function pickNativeWorkspace() {
    const tok = (() => {
      try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
    })();
    const headers = { "Content-Type": "application/json" };
    if (tok) headers.Authorization = `Bearer ${tok}`;
    const btnEl = document.getElementById("workspace-choose-folder-btn");
    if (btnEl) btnEl.disabled = true;
    try {
      const res = await fetch("/api/workspaces/pick", {
        method: "POST",
        credentials: "same-origin",
        headers,
        body: "{}",
      });
      const data = await res.json().catch(() => ({}));
      if (res.ok && !data.cancelled && data.path) {
        document.getElementById("workspace-close")?.click();
        globalThis.recodeSwitchWorkspace?.(data.path);
      }
    } catch {} finally {
      if (btnEl) btnEl.disabled = false;
    }
  }

  function decorateQuestionButtons(container) {
    if (!container) return;
    const buttons = Array.from(container.querySelectorAll?.("button") || []);
    let choiceIdx = 0;
    for (const b of buttons) {
      if (b.dataset?.rcKeycap === "1") continue;
      const label = (b.textContent || "").trim();
      let hint = "";
      if (label === "Allow once") hint = "⌘↵";
      else if (label === "Deny") hint = "N";
      else if (label === "Dismiss") hint = "Esc";
      else if (choiceIdx < 5) {
        choiceIdx += 1;
        hint = String(choiceIdx);
      }
      if (!hint) continue;
      b.dataset.rcKeycap = "1";
      b.dataset.rcOptionLabel = label;
      b.append(make("kbd", "rc-q-kbd", hint));
    }
  }

  function isEditableFocused(activeEl) {
    if (!activeEl) return false;
    const tag = String(activeEl.tagName || "").toUpperCase();
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return true;
    return Boolean(activeEl.isContentEditable);
  }

  function handleQuestionShortcut(ev) {
    const qCard = document.getElementById("question");
    if (!qCard || qCard.hidden) return false;
    const opts = document.getElementById("question-options");
    if (!opts) return false;
    const buttons = Array.from(opts.querySelectorAll("button")).filter((b) => !b.disabled);
    if (buttons.length === 0) return false;

    const findByLabel = (lbl) =>
      buttons.find((b) => (b.dataset?.rcOptionLabel || (b.textContent || "").trim()) === lbl);

    // ⌘Enter / Ctrl+Enter approves "Allow once" (or option 1) even if #prompt is focused, provided #prompt is empty.
    if ((ev.metaKey || ev.ctrlKey) && !ev.shiftKey && !ev.altKey && ev.key === "Enter") {
      const active = document.activeElement;
      const promptEl = document.getElementById("prompt");
      const otherEl = document.getElementById("other-value");
      if (active === otherEl) return false;
      if (active === promptEl && String(promptEl?.value || "").trim() !== "") return false;
      const target = findByLabel("Allow once") || buttons[0];
      if (target && (target.dataset?.rcOptionLabel || "") !== "Dismiss") {
        ev.preventDefault();
        target.click();
        return true;
      }
    }

    if (isEditableFocused(document.activeElement)) return false;

    if (!ev.metaKey && !ev.ctrlKey && !ev.altKey) {
      const key = String(ev.key || "");
      if (key === "Escape") {
        for (const id of ["cmdk-modal", "models-modal", "theme-popover", "workspace-popover", "changes-modal"]) {
          const m = document.getElementById(id);
          if (m && !m.hidden) return false;
        }
        const dismissBtn = findByLabel("Dismiss");
        if (dismissBtn) {
          ev.preventDefault();
          dismissBtn.click();
          return true;
        }
      } else if (key.toLowerCase() === "y") {
        const allowBtn = findByLabel("Allow once");
        if (allowBtn) {
          ev.preventDefault();
          allowBtn.click();
          return true;
        }
      } else if (key.toLowerCase() === "n") {
        const denyBtn = findByLabel("Deny");
        if (denyBtn) {
          ev.preventDefault();
          denyBtn.click();
          return true;
        }
      } else if (/^[1-5]$/.test(key)) {
        const choiceButtons = buttons.filter(
          (b) => (b.dataset?.rcOptionLabel || (b.textContent || "").trim()) !== "Dismiss",
        );
        const pick = choiceButtons[Number(key) - 1];
        if (pick) {
          ev.preventDefault();
          pick.click();
          return true;
        }
      }
    }
    return false;
  }

  function setupQuestionShortcuts() {
    const opts = document.getElementById("question-options");
    if (opts && typeof MutationObserver !== "undefined") {
      decorateQuestionButtons(opts);
      const obs = new MutationObserver(() => decorateQuestionButtons(opts));
      obs.observe(opts, { childList: true });
    }
  }

  function boot() {
    restoreClearLabels();
    hardenAccessibility(document);
    registerAgentTools();
    setupFriendlyErrors();
    setupQuestionShortcuts();

    // Debounced AX pass when dynamic views (Walk Away, Rebot Home, Bots, Modals) render
    let axTimer = null;
    if (typeof MutationObserver !== "undefined" && document.body) {
      const obs = new MutationObserver(() => {
        if (axTimer) return;
        axTimer = setTimeout(() => {
          axTimer = null;
          hardenAccessibility(document);
        }, 180);
      });
      obs.observe(document.body, { childList: true, subtree: true });
    }

    // Native shortcut ⌘⇧L to toggle Clear Labels Mode, plus keyboard-first approval & question decisions
    document.addEventListener("keydown", (ev) => {
      if ((ev.metaKey || ev.ctrlKey) && ev.shiftKey && ev.key.toLowerCase() === "l") {
        ev.preventDefault();
        setClearLabels(!isClearLabelsOn(), true);
        return;
      }
      handleQuestionShortcut(ev);
    });
  }

  globalThis.RecodeAgentReady = {
    classifyRawError,
    connectedAccounts,
    isClearLabelsOn,
    setClearLabels,
    showOutcome,
    extraCmdkItems,
    filterCmdk,
    handleEscape,
    hardenAccessibility,
    auditAccessibility,
    pickNativeWorkspace,
    decorateQuestionButtons,
    handleQuestionShortcut,
  };

  if (typeof document !== "undefined") {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
    else boot();
  }
})();
