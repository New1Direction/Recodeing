"use strict";
// Everyday Consumer / Business "Builder" Mode vs Pro "Dev" Mode Switcher + 3 Vertical Business
// App Starters (`?mode=builder&template=quotes|inventory|booking`).
// Keeps the topbar and Home completely uncluttered: in Builder mode, updates the existing 3-tile
// `.rebot-starters` row in-place rather than stacking duplicate grids or topbar buttons.
(() => {
  const MODE_KEY = "recode.experience_mode";

  const BUSINESS_TEMPLATES = {
    quotes: {
      id: "quotes",
      icon: "list",
      name: "Client Quotes & Invoices",
      shortSub: "Itemized quotes, status pills & print PDFs",
      summary: "Create itemized quotes, track Paid/Pending status, and print clean client PDFs.",
      idea: "Build a polished Client Quote & Invoice Manager for a small business: add client name/email, itemized line items (qty, rate, tax %), status pills (Draft, Sent, Paid), revenue summary cards, search/filter, and a clean Print Invoice view, persisted with RecodeDB.",
    },
    inventory: {
      id: "inventory",
      icon: "layers",
      name: "Inventory & Order Tracker",
      shortSub: "SKUs, +/- stock counts, low-stock alerts & CSV",
      summary: "Track SKUs, stock counts, low-stock alerts, and quick restock orders.",
      idea: "Build a modern Inventory & Stock Order Tracker for a business: SKU table with category tags, instant +1/-1 stock buttons, automatic Low-Stock alert banner when quantity drops below reorder threshold, and CSV export, persisted with RecodeDB.",
    },
    booking: {
      id: "booking",
      icon: "phone",
      name: "Booking & Lead Portal",
      shortSub: "Service picker, client slots & owner schedule",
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

  let currentMode = "developer";
  let devStarterBackup = null;
  let syncedStartersNode = null;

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

  function buildNativeStarterTile(tpl) {
    const tile = make("button", "rebot-starter-tile");
    tile.type = "button";
    const icoWrap = make("span", "rebot-starter-ico");
    if (typeof globalThis.rcIcon === "function") {
      icoWrap.append(globalThis.rcIcon(tpl.icon, 15));
    }
    const body = make("span", "rebot-starter-body");
    body.append(
      make("strong", "rebot-starter-title", tpl.name),
      make("span", "rebot-starter-sub", tpl.shortSub || tpl.summary),
    );
    tile.append(icoWrap, body);
    tile.addEventListener("click", () => void launchBusinessTemplate(tpl.id));
    return tile;
  }

  function syncHomeStarters() {
    const starters = document.querySelector("#home-view .rebot-shell.is-local .rebot-starters");
    if (!starters) return;
    if (starters !== syncedStartersNode) {
      syncedStartersNode = starters;
      devStarterBackup = Array.from(starters.childNodes);
    }
    if (currentMode === "builder") {
      if (starters.dataset.rcMode === "builder") return;
      starters.dataset.rcMode = "builder";
      starters.replaceChildren(...Object.values(BUSINESS_TEMPLATES).map(buildNativeStarterTile));
    } else if (starters.dataset.rcMode === "builder") {
      delete starters.dataset.rcMode;
      if (devStarterBackup && devStarterBackup.length) {
        starters.replaceChildren(...devStarterBackup);
      }
    }
  }

  function buildModeSwitch() {
    const row = make("div", "rc-studio-mode-bar");
    const label = make("span", "rc-studio-mode-label", "What you see");
    const seg = make("div", "rc-exp-seg");
    seg.setAttribute("role", "group");
    seg.setAttribute("aria-label", "Interface mode");

    const bBtn = make("button", `rc-exp-btn${currentMode === "builder" ? " is-active" : ""}`, "Simple");
    bBtn.type = "button";
    bBtn.setAttribute("aria-pressed", currentMode === "builder" ? "true" : "false");
    bBtn.title = "Chat, the app preview and Publish. Files, tools and settings for developers are out of the way";

    const dBtn = make("button", `rc-exp-btn${currentMode !== "builder" ? " is-active" : ""}`, "Everything");
    dBtn.type = "button";
    dBtn.setAttribute("aria-pressed", currentMode !== "builder" ? "true" : "false");
    dBtn.title = "Files, changes, split screens, tools and all settings";

    const syncBtns = () => {
      const isB = currentMode === "builder";
      bBtn.classList.toggle("is-active", isB);
      bBtn.setAttribute("aria-pressed", isB ? "true" : "false");
      dBtn.classList.toggle("is-active", !isB);
      dBtn.setAttribute("aria-pressed", !isB ? "true" : "false");
    };
    bBtn.addEventListener("click", () => { setMode("builder"); syncBtns(); });
    dBtn.addEventListener("click", () => { setMode("developer"); syncBtns(); });

    seg.append(bBtn, dBtn);
    row.append(label, seg);
    return row;
  }

  function setMode(nextMode, persist = true) {
    currentMode = nextMode === "builder" ? "builder" : "developer";
    document.body?.classList.toggle("rc-mode-builder", currentMode === "builder");
    document.body?.classList.toggle("rc-mode-developer", currentMode !== "builder");
    if (persist) {
      try { globalThis.localStorage?.setItem(MODE_KEY, currentMode); } catch {}
    }
    syncHomeStarters();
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
        globalThis.recodeProjectSwitched?.();
        if (starter) globalThis.RecodeBusinessStarters?.setCurrentBundle?.({ ...starter, slug: res.slug || starter.slug });
        const wsLabel = document.getElementById("workspace-name");
        if (wsLabel && res.project_name) wsLabel.textContent = res.project_name;
        globalThis.RecodeRebotHome?.close?.();
        document.getElementById("nav-session")?.click();
        globalThis.RecodeAppCreator?.openPreview?.(res.preview_url || "/app-preview/");
        const promptEl = document.getElementById("prompt");
        if (promptEl) {
          promptEl.value = [customPrompt, promptEl.value].filter(Boolean).join("\n\n");
          promptEl.dispatchEvent(new Event("input", { bubbles: true }));
          promptEl.focus();
        }
      } catch (error) {
        // The page made in the browser is no way out here: the dashboard's policy forbids a blob: frame.
        globalThis.showMagicToast?.("The app was not created", error.message, "error");
      }
      return;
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

  function boot() {
    setMode(detectInitialMode(), false);

    const homeView = document.getElementById("home-view");
    if (homeView && typeof MutationObserver !== "undefined") {
      const obs = new MutationObserver(() => syncHomeStarters());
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
    buildModeSwitch,
  };
})();
