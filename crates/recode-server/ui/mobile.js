"use strict";
// Mobile-first iOS / phone shell controller + HTTPS Cloud Box token persistence.
// Runs before dashboard.js (deferred in document order):
//   1) Immediately syncs persistent cloud token on HTTPS origins into sessionStorage
//      so reloading or reopening Safari stays connected (loopback http:// stays sessionStorage-only).
//   2) On DOMContentLoaded, mounts the native-feel iOS bottom tab bar, frosted slide-over
//      drawer backdrop + quick controls, touch swipe gestures, keyboard-aware docking,
//      and a 1-tap Cloud Box reconnect card for freshly added iOS Home Screen PWAs.
(() => {
  const SESSION_TOKEN_KEY = "recode-session-token";
  const CLOUD_TOKEN_KEY = "recode-cloud-token";
  const TOKEN_PATTERN = /^[0-9a-f]{64}$/;
  const SVG_NS = "http://www.w3.org/2000/svg";

  function isRemoteHttps() {
    try {
      return location.protocol === "https:";
    } catch {
      return false;
    }
  }

  function extractToken(raw) {
    const text = String(raw || "").trim();
    if (!text) return null;
    if (TOKEN_PATTERN.test(text)) return text;
    const hashIdx = text.lastIndexOf("#");
    if (hashIdx >= 0) {
      const frag = text.slice(hashIdx + 1).trim();
      if (TOKEN_PATTERN.test(frag)) return frag;
    }
    try {
      const parsed = new URL(text);
      const q = parsed.searchParams.get("token") || "";
      if (TOKEN_PATTERN.test(q)) return q;
    } catch {}
    return null;
  }

  // Phase 1: Sync HTTPS cloud token BEFORE dashboard.js reads location.hash / sessionStorage.
  if (isRemoteHttps()) {
    try {
      const fromHash = extractToken(location.hash);
      if (fromHash) {
        localStorage.setItem(CLOUD_TOKEN_KEY, fromHash);
      } else {
        const cur = sessionStorage.getItem(SESSION_TOKEN_KEY);
        if (!cur || !TOKEN_PATTERN.test(cur)) {
          const saved = localStorage.getItem(CLOUD_TOKEN_KEY);
          if (saved && TOKEN_PATTERN.test(saved)) {
            sessionStorage.setItem(SESSION_TOKEN_KEY, saved);
          }
        }
      }
    } catch {
      // Storage unavailable (private mode or blocked storage).
    }
  }

  function currentCloudToken() {
    try {
      const s = sessionStorage.getItem(SESSION_TOKEN_KEY);
      if (s && TOKEN_PATTERN.test(s)) return s;
      if (isRemoteHttps()) {
        const l = localStorage.getItem(CLOUD_TOKEN_KEY);
        if (l && TOKEN_PATTERN.test(l)) return l;
      }
    } catch {}
    return "";
  }

  function svgIcon(paths) {
    const svg = document.createElementNS(SVG_NS, "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "1.8");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    svg.setAttribute("aria-hidden", "true");
    for (const spec of paths) {
      const el = document.createElementNS(SVG_NS, spec.tag || "path");
      for (const [k, v] of Object.entries(spec)) {
        if (k !== "tag") el.setAttribute(k, String(v));
      }
      svg.append(el);
    }
    return svg;
  }

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function closeDrawer() {
    const shell = document.querySelector(".app-shell");
    if (!shell || !shell.classList.contains("mobile-rail-open")) return;
    shell.classList.remove("mobile-rail-open");
    const toggle = document.getElementById("rail-toggle");
    if (toggle) {
      toggle.setAttribute("aria-expanded", "false");
      toggle.classList.remove("active");
    }
  }

  function openDrawer() {
    const shell = document.querySelector(".app-shell");
    if (!shell || shell.classList.contains("mobile-rail-open")) return;
    shell.classList.add("mobile-rail-open");
    const toggle = document.getElementById("rail-toggle");
    if (toggle) {
      toggle.setAttribute("aria-expanded", "true");
      toggle.classList.add("active");
    }
  }

  function openCloudHomeSubtab() {
    if (window.innerWidth > 780) return;
    let attempts = 0;
    const ensureCloud = () => {
      const btn = document.querySelector('#bots-view .bots-tab[data-tab="cloud"]');
      const grid = document.querySelector("#bots-view .bots-grid");
      if (btn && grid) {
        if (!btn.classList.contains("is-active") || grid.dataset.pane !== "side") btn.click();
        return true;
      }
      return false;
    };
    const poll = () => {
      const hit = ensureCloud();
      attempts += 1;
      // Re-assert briefly after Bots finishes async initial load & bot auto-select.
      if (!hit && attempts < 25) {
        setTimeout(poll, 80);
      } else if (hit) {
        setTimeout(ensureCloud, 240);
        setTimeout(ensureCloud, 650);
      }
    };
    setTimeout(poll, 30);
  }

  function setupDrawerChrome(shell) {
    const rail = shell.querySelector(".rail");
    if (!rail) return;

    if (isRemoteHttps()) {
      const sub = document.getElementById("brand-subtitle");
      if (sub) sub.textContent = "Cloud Box";
    }

    // Backdrop for tapping outside drawer to dismiss
    const backdrop = el("div", "mobile-drawer-backdrop");
    backdrop.setAttribute("aria-hidden", "true");
    backdrop.addEventListener("click", closeDrawer);
    shell.insertBefore(backdrop, rail);

    // Close button inside drawer header
    const brand = rail.querySelector(".brand");
    if (brand) {
      const closeBtn = el("button", "mobile-drawer-close", "✕");
      closeBtn.type = "button";
      closeBtn.setAttribute("aria-label", "Close menu");
      closeBtn.addEventListener("click", closeDrawer);
      brand.append(closeBtn);
    }

    // Quick controls grid inside drawer (replaces desktop-cluttered topbar buttons)
    const quick = el("div", "mobile-drawer-quick");
    const quickItems = [
      { label: "Models", targetId: "models-trigger" },
      { label: "Changes", targetId: "changes-trigger" },
      { label: "Appearance", targetId: "theme-trigger" },
      { label: "Workspace", targetId: "workspace-trigger" },
      { label: "Details", targetId: "inspector-toggle" },
      { label: "Shortcuts", targetId: "shortcuts-trigger" },
    ];
    for (const item of quickItems) {
      const btn = el("button", "mobile-quick-btn", item.label);
      btn.type = "button";
      btn.addEventListener("click", () => {
        closeDrawer();
        document.getElementById(item.targetId)?.click();
      });
      quick.append(btn);
    }

    if (isRemoteHttps()) {
      const copyBtn = el("button", "mobile-quick-btn is-wide", "Copy Private Cloud Link");
      copyBtn.type = "button";
      copyBtn.addEventListener("click", async () => {
        const tok = currentCloudToken();
        if (!tok) {
          copyBtn.textContent = "Not signed in yet";
          setTimeout(() => { copyBtn.textContent = "Copy Private Cloud Link"; }, 1800);
          return;
        }
        const fullUrl = `${location.origin}/#${tok}`;
        try {
          await navigator.clipboard.writeText(fullUrl);
          copyBtn.textContent = "Copied private link";
        } catch {
          window.prompt("Copy your private Recodeing Cloud link:", fullUrl);
        }
        setTimeout(() => { copyBtn.textContent = "Copy Private Cloud Link"; }, 1800);
      });
      quick.append(copyBtn);
    }

    const vault = document.getElementById("vault-trigger");
    if (vault && vault.parentNode === rail) rail.insertBefore(quick, vault);
    else rail.append(quick);

    // Swipe-left to close drawer & left-edge swipe-right to open
    let startX = 0;
    let startY = 0;
    let tracking = false;
    document.addEventListener("touchstart", (ev) => {
      if (window.innerWidth > 780 || ev.touches.length !== 1) return;
      startX = ev.touches[0].clientX;
      startY = ev.touches[0].clientY;
      tracking = shell.classList.contains("mobile-rail-open") || startX <= 22;
    }, { passive: true });
    document.addEventListener("touchend", (ev) => {
      if (!tracking || !ev.changedTouches.length) return;
      tracking = false;
      const dx = ev.changedTouches[0].clientX - startX;
      const dy = Math.abs(ev.changedTouches[0].clientY - startY);
      if (dy > 70) return;
      if (shell.classList.contains("mobile-rail-open") && dx < -56) closeDrawer();
      else if (!shell.classList.contains("mobile-rail-open") && startX <= 22 && dx > 56) openDrawer();
    }, { passive: true });
  }

  function setupBottomTabBar(shell) {
    const nav = el("nav", "mobile-tabbar");
    nav.id = "mobile-tabbar";
    nav.setAttribute("aria-label", "Primary navigation");

    const tabsSpec = [
      {
        id: "session",
        label: "Chat",
        navId: "nav-session",
        icon: [{ d: "M5 5.5h14a1.5 1.5 0 0 1 1.5 1.5v8a1.5 1.5 0 0 1-1.5 1.5h-7.5L7 20v-3.5H5A1.5 1.5 0 0 1 3.5 15V7A1.5 1.5 0 0 1 5 5.5z" }],
      },
      {
        id: "bots",
        label: "Cloud",
        navId: "nav-bots",
        badgeId: "rail-bots-badge",
        onTap: openCloudHomeSubtab,
        icon: [
          { d: "M6.5 17.5h11a4 4 0 0 0 .8-7.92A5.5 5.5 0 0 0 7.6 8.3 3.8 3.8 0 0 0 6.5 17.5z" },
        ],
      },
      {
        id: "walkaway",
        label: "Walk Away",
        navId: "nav-walkaway",
        badgeId: "rail-walkaway-badge",
        icon: [
          { d: "M12 3l7 3v5c0 4.5-3 7.8-7 9.5-4-1.7-7-5-7-9.5V6l7-3z" },
          { d: "M13 8l-3 4h4l-3 4" },
        ],
      },
      {
        id: "files",
        label: "Files",
        navId: "nav-files",
        icon: [
          { d: "M3.5 8a2 2 0 0 1 2-2h3.6l2 2.2h7.4a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z" },
        ],
      },
      {
        id: "more",
        label: "More",
        isMore: true,
        icon: [
          { d: "M4 7h16" },
          { d: "M4 12h16" },
          { d: "M4 17h16" },
        ],
      },
    ];

    const buttons = new Map();
    const badges = new Map();

    for (const spec of tabsSpec) {
      const btn = el("button", "mobile-tab");
      btn.type = "button";
      btn.dataset.mobileTab = spec.id;
      const iconWrap = el("span", "mobile-tab-icon");
      iconWrap.append(svgIcon(spec.icon));
      const lbl = el("span", null, spec.label);
      btn.append(iconWrap, lbl);
      if (spec.badgeId) {
        const badge = el("span", "mobile-tab-badge", "0");
        badge.hidden = true;
        btn.append(badge);
        badges.set(spec.id, { badge, sourceId: spec.badgeId });
      }
      btn.addEventListener("click", () => {
        if (spec.isMore) {
          if (shell.classList.contains("mobile-rail-open")) closeDrawer();
          else openDrawer();
          return;
        }
        closeDrawer();
        const target = document.getElementById(spec.navId);
        if (target) target.click();
        if (spec.onTap) spec.onTap();
      });
      buttons.set(spec.id, { btn, spec });
      nav.append(btn);
    }

    shell.append(nav);

    function syncTabs() {
      const drawerOpen = shell.classList.contains("mobile-rail-open");
      let matchedPrimary = false;
      for (const [id, { btn, spec }] of buttons.entries()) {
        if (spec.isMore) continue;
        const source = document.getElementById(spec.navId);
        if (!source) continue;
        btn.hidden = Boolean(source.hidden);
        const active = !drawerOpen && source.classList.contains("active");
        btn.classList.toggle("active", active);
        btn.setAttribute("aria-current", active ? "page" : "false");
        if (active) matchedPrimary = true;
      }
      const moreEntry = buttons.get("more");
      if (moreEntry) {
        const moreActive = drawerOpen || !matchedPrimary;
        moreEntry.btn.classList.toggle("active", moreActive);
        moreEntry.btn.setAttribute("aria-current", drawerOpen ? "page" : "false");
      }
      for (const { badge, sourceId } of badges.values()) {
        const src = document.getElementById(sourceId);
        if (!src) continue;
        const text = (src.textContent || "").trim();
        const show = !src.hidden && text !== "" && text !== "0";
        badge.hidden = !show;
        badge.textContent = text;
      }
    }

    syncTabs();

    const observer = new MutationObserver(syncTabs);
    const railNav = shell.querySelector(".rail-nav");
    if (railNav) {
      observer.observe(railNav, {
        subtree: true,
        attributes: true,
        attributeFilter: ["class", "hidden", "aria-selected"],
        childList: true,
        characterData: true,
      });
    }
    observer.observe(shell, { attributes: true, attributeFilter: ["class"] });
  }

  function setupKeyboardAwareness() {
    const vv = window.visualViewport;
    if (!vv) return;
    const sync = () => {
      if (window.innerWidth > 780) {
        document.documentElement.classList.remove("mobile-kb-open");
        return;
      }
      const kbOpen = window.innerHeight - vv.height > 130;
      document.documentElement.classList.toggle("mobile-kb-open", kbOpen);
    };
    vv.addEventListener("resize", sync);
    window.addEventListener("resize", sync);
  }

  function setupCloudReconnectCard() {
    if (!isRemoteHttps() || currentCloudToken()) return;
    const workspace = document.querySelector(".workspace");
    if (!workspace) return;

    const card = el("section", "mobile-cloud-connect");
    card.setAttribute("aria-label", "Connect to Cloud Box");
    const heading = el("h3", null, "Connect to your Cloud Box");
    const sub = el(
      "p",
      null,
      "Paste your private Recodeing link once to sign in on this phone. It stays saved on this device.",
    );
    const form = el("form", "mobile-cloud-connect-form");
    const input = el("input", "mobile-cloud-connect-input");
    input.type = "text";
    input.placeholder = "Paste private cloud link or token…";
    input.autocomplete = "off";
    input.autocapitalize = "off";
    input.spellcheck = false;
    const submit = el("button", "button primary mobile-cloud-connect-btn", "Connect");
    submit.type = "submit";
    const err = el("div", "mobile-cloud-connect-err");
    err.hidden = true;

    form.addEventListener("submit", (ev) => {
      ev.preventDefault();
      const token = extractToken(input.value);
      if (!token) {
        err.textContent = "Paste the full private link (ending in #…) or 64-character token.";
        err.hidden = false;
        return;
      }
      try {
        localStorage.setItem(CLOUD_TOKEN_KEY, token);
        sessionStorage.setItem(SESSION_TOKEN_KEY, token);
      } catch {}
      location.replace(`${location.pathname}${location.search}#${token}`);
      location.reload();
    });

    form.append(input, submit);
    card.append(heading, sub, form, err);
    workspace.prepend(card);
  }

  function boot() {
    const shell = document.querySelector(".app-shell");
    if (!shell) return;
    setupDrawerChrome(shell);
    setupBottomTabBar(shell);
    setupKeyboardAwareness();
    setupCloudReconnectCard();
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", boot, { once: true });
  } else {
    boot();
  }
})();
