"use strict";
// Everyday Consumer / Business "Builder" Mode vs Pro "Dev" Mode Switcher + 3 Vertical Business
// App Starters (`?mode=builder&template=quotes|inventory|booking`).
// In Builder mode, Git hunks, terminal panes, swarms, and raw repo chrome step out of the way,
// leaving a calm 4-action surface: Chat, Preview App, Phone QR, and Publish. Pure DOM APIs only.
(() => {
  const MODE_KEY = "recode.experience_mode";

  const BUSINESS_TEMPLATES = {
    quotes: {
      id: "quotes",
      icon: "list",
      name: "Client Quotes & Invoices",
      summary: "Create itemized quotes, track Paid/Pending status, and print clean client PDFs.",
      idea: "Build a polished Client Quote & Invoice Manager for a small business: add client name/email, itemized line items (qty, rate, tax %), status pills (Draft, Sent, Paid), revenue summary cards, search/filter, and a clean Print Invoice view, persisted with RecodeDB.",
    },
    inventory: {
      id: "inventory",
      icon: "layers",
      name: "Inventory & Order Tracker",
      summary: "Track SKUs, stock counts, low-stock alerts, and quick restock orders.",
      idea: "Build a modern Inventory & Stock Order Tracker for a business: SKU table with category tags, instant +1/-1 stock buttons, automatic Low-Stock alert banner when quantity drops below reorder threshold, and CSV export, persisted with RecodeDB.",
    },
    booking: {
      id: "booking",
      icon: "phone",
      name: "Booking & Lead Portal",
      summary: "Accept client appointments, service requests, and manage your daily schedule.",
      idea: "Build a mobile-friendly Client Booking & Lead Capture App: service & duration picker, date/time slot selector, customer contact form, and an Owner Schedule dashboard tab to confirm or complete bookings, persisted with RecodeDB.",
    },
  };

  const token = () => {
    try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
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
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function icoBtn(iconName, label, cls, onClick, title) {
    const b = make("button", cls || "button quiet theme-trigger", label);
    b.type = "button";
    if (title) b.title = title;
    if (typeof globalThis.rcSetIconText === "function") {
      globalThis.rcSetIconText(b, iconName, label, 13);
    }
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  let currentMode = "developer";
  let builderBtn = null;
  let devBtn = null;

  function detectInitialMode() {
    try {
      const params = new URLSearchParams(globalThis.location?.search || "");
      const qMode = (params.get("mode") || "").toLowerCase();
      if (qMode === "builder" || qMode === "simple") return "builder";
      if (qMode === "dev" || qMode === "developer") return "developer";
      if (params.get("template")) return "builder";
      const saved = globalThis.localStorage?.getItem(MODE_KEY);
      if (saved === "builder" || saved === "developer") return saved;
      const wsName = (document.getElementById("workspace-name")?.textContent || "").trim().toLowerCase();
      if (wsName === "welcome") return "builder";
    } catch {}
    return "developer";
  }

  function setMode(nextMode, persist = true) {
    currentMode = nextMode === "builder" ? "builder" : "developer";
    document.body?.classList.toggle("rc-mode-builder", currentMode === "builder");
    document.body?.classList.toggle("rc-mode-developer", currentMode !== "builder");
    if (builderBtn && devBtn) {
      builderBtn.classList.toggle("is-active", currentMode === "builder");
      builderBtn.setAttribute("aria-pressed", currentMode === "builder" ? "true" : "false");
      devBtn.classList.toggle("is-active", currentMode !== "builder");
      devBtn.setAttribute("aria-pressed", currentMode !== "builder" ? "true" : "false");
    }
    if (persist) {
      try { globalThis.localStorage?.setItem(MODE_KEY, currentMode); } catch {}
    }
    renderBuilderHomeTemplates();
  }

  async function launchBusinessTemplate(tplId) {
    const tpl = BUSINESS_TEMPLATES[tplId];
    if (!tpl) return;
    setMode("builder");
    const starter = globalThis.RecodeBusinessStarters?.getStarterBundle?.(tplId) || null;
    const customPrompt = starter?.customizePrompt || tpl.idea;
    const standalone = Boolean(globalThis.RecodeBrowserOS?.isStandalone?.());

    if (!standalone) {
      try {
        const res = await api("POST", "/api/apps/create", {
          name: tpl.name,
          idea: tpl.idea,
          template: tpl.id,
        });
        if (starter) globalThis.RecodeBusinessStarters?.setCurrentBundle?.({ ...starter, slug: res.slug || starter.slug });
        const wsLabel = document.getElementById("workspace-name");
        if (wsLabel && res.project_name) wsLabel.textContent = res.project_name;
        globalThis.RecodeRebotHome?.close?.();
        document.getElementById("nav-session")?.click();
        globalThis.RecodeAppCreator?.openPreview?.(res.preview_url || "/app-preview/");
        const promptEl = document.getElementById("prompt");
        if (promptEl) {
          promptEl.value = customPrompt;
          promptEl.dispatchEvent(new Event("input", { bubbles: true }));
          promptEl.focus();
        }
        return;
      } catch {}
    }

    globalThis.RecodeRebotHome?.close?.();
    document.getElementById("nav-session")?.click();
    globalThis.RecodeBusinessStarters?.openInstantBrowserPreview?.(tpl.id);
    const promptEl = document.getElementById("prompt");
    if (promptEl) {
      promptEl.value = customPrompt;
      promptEl.dispatchEvent(new Event("input", { bubbles: true }));
      promptEl.focus();
    }
  }

  function mountTopbarModeControls() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("rc-exp-mode-toggle")) return;

    const builderQuickBar = make("div", "rc-builder-top-actions");
    builderQuickBar.id = "rc-builder-top-actions";
    const previewB = icoBtn(
      "desktop",
      "Preview App",
      "button secondary btn-xs",
      () => globalThis.RecodeAppCreator?.openPreview?.("/app-preview/"),
      "Open live split preview of your app",
    );
    const phoneB = icoBtn(
      "phone",
      "Phone QR",
      "button quiet btn-xs",
      () => globalThis.RecodePhonePair?.openModal?.(),
      "Scan a QR code to test your app live on your phone",
    );
    if (globalThis.RecodeBrowserOS?.isStandalone?.()) phoneB.hidden = true;
    const publishB = icoBtn(
      "ship",
      "Publish",
      "button primary btn-xs",
      () => globalThis.RecodeShip?.openModal?.("app"),
      "Publish your app to a shareable link",
    );
    builderQuickBar.append(previewB, phoneB, publishB);

    const seg = make("div", "rc-exp-seg");
    seg.id = "rc-exp-mode-toggle";
    seg.setAttribute("role", "group");
    seg.setAttribute("aria-label", "Interface mode");

    builderBtn = make("button", "rc-exp-btn", "Builder");
    builderBtn.type = "button";
    builderBtn.title = "Simple Builder mode: Chat, Live App Preview, Phone QR & Publish (hides Git/CLI complexity)";
    builderBtn.addEventListener("click", () => setMode("builder"));

    devBtn = make("button", "rc-exp-btn", "Dev");
    devBtn.type = "button";
    devBtn.title = "Pro Developer mode: full Files, Git Changes, Split Terminal, Cloud Orbs & MCP";
    devBtn.addEventListener("click", () => setMode("developer"));

    seg.append(builderBtn, devBtn);
    actions.insertBefore(builderQuickBar, actions.firstChild);
    actions.insertBefore(seg, actions.firstChild);
  }

  function renderBuilderHomeTemplates() {
    const shell = document.querySelector("#home-view .rebot-shell");
    if (!shell) return;
    const existing = shell.querySelector(".rc-biz-templates");
    if (currentMode !== "builder") {
      existing?.remove();
      return;
    }
    if (existing) return;

    const sec = make("section", "rc-biz-templates");
    sec.setAttribute("aria-label", "Business app templates");
    const heading = make("div", "rc-biz-heading", "1-Click Business App Templates");
    const grid = make("div", "rc-home-blueprints");
    for (const tpl of Object.values(BUSINESS_TEMPLATES)) {
      const card = make("button", "rc-blueprint-card");
      card.type = "button";
      const top = make("div", "rc-blueprint-top");
      if (typeof globalThis.rcIcon === "function") top.append(globalThis.rcIcon(tpl.icon, 14));
      top.append(make("strong", null, tpl.name));
      card.append(top, make("span", "rc-blueprint-meta", tpl.summary));
      card.addEventListener("click", () => void launchBusinessTemplate(tpl.id));
      grid.append(card);
    }
    sec.append(heading, grid);
    const composer = shell.querySelector(".rebot-composer-card");
    if (composer) composer.after(sec);
    else shell.prepend(sec);
  }

  function boot() {
    mountTopbarModeControls();
    setMode(detectInitialMode(), false);

    const homeView = document.getElementById("home-view");
    if (homeView && typeof MutationObserver !== "undefined") {
      const obs = new MutationObserver(() => renderBuilderHomeTemplates());
      obs.observe(homeView, { childList: true });
    }

    try {
      const params = new URLSearchParams(globalThis.location?.search || "");
      const tpl = params.get("template");
      if (tpl && BUSINESS_TEMPLATES[tpl]) {
        setTimeout(() => void launchBusinessTemplate(tpl), 120);
      }
    } catch {}
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", boot, { once: true });
  } else {
    boot();
  }

  globalThis.RecodeExperienceMode = {
    BUSINESS_TEMPLATES,
    getMode: () => currentMode,
    setMode,
    launchBusinessTemplate,
  };
})();
