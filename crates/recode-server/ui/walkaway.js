"use strict";
// Tiny lazy bootstrapper for Recodeing "Walk Away" Edition.
// Keeps initial page payload minimal while registering the Walk Away hero tab and live topbar HUD.

(function () {
  let loaded = false;
  let loading = null;
  let layoutGuard = null;
  let enforcing = false;

  function token() {
    try {
      return sessionStorage.getItem("recode-session-token") || "";
    } catch {
      return "";
    }
  }

  function loadCss(href) {
    if (document.querySelector(`link[href="${href}"]`)) return;
    const link = document.createElement("link");
    link.rel = "stylesheet";
    link.href = href;
    document.head.appendChild(link);
  }

  function loadScript(src) {
    return new Promise((resolve, reject) => {
      if (document.querySelector(`script[src="${src}"]`)) return resolve();
      const s = document.createElement("script");
      s.src = src;
      s.async = false;
      s.onload = () => resolve();
      s.onerror = () => reject(new Error(`Failed to load ${src}`));
      document.head.appendChild(s);
    });
  }

  async function ensureLoaded() {
    if (loaded) return;
    if (loading) return loading;
    loading = (async () => {
      loadCss("/walkaway.css");
      await loadScript("/walkaway-drawer.js");
      await loadScript("/walkaway-proof.js");
      await loadScript("/walkaway-app.js");
      loaded = true;
      if (window.RecodeWalkAwayApp) {
        window.RecodeWalkAwayApp.mount(document.getElementById("walkaway-view"), token);
      }
    })();
    return loading;
  }

  function enforceExclusiveWalkAway(view, nav) {
    if (enforcing) return;
    enforcing = true;
    try {
      document.querySelectorAll(".rail-nav .rail-item").forEach((el) => {
        const isWa = el === nav;
        if (el.classList.contains("active") !== isWa) el.classList.toggle("active", isWa);
        const sel = isWa ? "true" : "false";
        if (el.getAttribute("aria-selected") !== sel) el.setAttribute("aria-selected", sel);
      });
      const parent = view.parentElement;
      if (parent) {
        if (!parent.classList.contains("wa-active")) parent.classList.add("wa-active");
        Array.from(parent.children).forEach((child) => {
          const wantHidden = child !== view;
          if (child.hidden !== wantHidden) child.hidden = wantHidden;
        });
      }
      if (view.hidden) view.hidden = false;
    } finally {
      enforcing = false;
    }
  }

  function activateWalkAway() {
    const view = document.getElementById("walkaway-view");
    const nav = document.getElementById("nav-walkaway");
    if (!view || !nav) return;

    loadCss("/walkaway.css");
    document.body.classList.add("wa-view-open");
    enforceExclusiveWalkAway(view, nav);
    window.scrollTo(0, 0);

    if (layoutGuard) layoutGuard.disconnect();
    const parent = view.parentElement;
    if (parent && typeof MutationObserver !== "undefined") {
      layoutGuard = new MutationObserver(() => {
        if (!enforcing && document.body.classList.contains("wa-view-open")) {
          enforceExclusiveWalkAway(view, nav);
        }
      });
      layoutGuard.observe(parent, { attributes: true, attributeFilter: ["class"] });
      Array.from(parent.children).forEach((child) => {
        if (child !== view) {
          layoutGuard.observe(child, { attributes: true, attributeFilter: ["hidden", "class"] });
        }
      });
    }

    const crumb = document.getElementById("breadcrumb-view");
    if (crumb) crumb.textContent = "Background Runs";

    ensureLoaded().then(() => {
      if (window.RecodeWalkAwayApp) window.RecodeWalkAwayApp.onShow();
    });
  }

  function hideWalkAway(targetBtn) {
    if (layoutGuard) {
      layoutGuard.disconnect();
      layoutGuard = null;
    }
    document.body.classList.remove("wa-view-open");
    const view = document.getElementById("walkaway-view");
    const nav = document.getElementById("nav-walkaway");
    if (view) {
      view.hidden = true;
      if (view.parentElement) view.parentElement.classList.remove("wa-active");
    }
    if (nav) {
      nav.classList.remove("active");
      nav.setAttribute("aria-selected", "false");
    }
    if (targetBtn) {
      targetBtn.classList.add("active");
      targetBtn.setAttribute("aria-selected", "true");
      const ctrlId = targetBtn.getAttribute("aria-controls");
      const panel = ctrlId && document.getElementById(ctrlId);
      if (panel) panel.hidden = false;
    }
  }

  function init() {
    const nav = document.getElementById("nav-walkaway");
    if (!nav) return;
    nav.addEventListener("click", (ev) => {
      ev.preventDefault();
      ev.stopImmediatePropagation();
      activateWalkAway();
    });
    document.querySelectorAll(".rail-nav .rail-item").forEach((btn) => {
      if (btn.id !== "nav-walkaway") {
        btn.addEventListener("click", () => hideWalkAway(btn), { capture: true });
      }
    });
    const hud = document.getElementById("wa-topbar-hud");
    if (hud) hud.addEventListener("click", () => activateWalkAway());

    // Pre-fetch background run count for topbar HUD & rail badge without blocking first paint.
    setTimeout(() => {
      const t = token();
      if (!t) return;
      fetch("/api/walkaway/runs", { headers: { Authorization: `Bearer ${t}` } })
        .then((r) => (r.ok ? r.json() : null))
        .then((data) => {
          if (!data || !Array.isArray(data.runs)) return;
          const active = data.runs.filter((r) => r.state === "RUNNING" || r.state === "RESUMED" || r.state === "FUSE_BLOWN");
          const badge = document.getElementById("rail-walkaway-badge");
          if (badge) {
            badge.textContent = String(active.length || data.runs.length);
            badge.hidden = data.runs.length === 0;
          }
          if (hud && active.length > 0) {
            loadCss("/walkaway.css");
            hud.hidden = false;
            const blown = active.filter((r) => r.state === "FUSE_BLOWN").length;
            hud.classList.toggle("tripped", blown > 0);
            const label = blown > 0
              ? `${blown} Fuse Tripped · ${active.length} active`
              : `Background: ${active.length} running`;
            if (typeof globalThis.rcSetIconText === "function") {
              globalThis.rcSetIconText(hud, blown > 0 ? "alert" : "layers", label, 13);
            } else {
              hud.textContent = label;
            }
          }
        })
        .catch(() => {});
    }, 350);
  }

  // A labs feature: it starts when the labs switch is on (labs.js).
  const start = () => (globalThis.RecodeLabs ? globalThis.RecodeLabs.whenOn(init) : init());
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", start);
  } else {
    start();
  }

  window.RecodeWalkAway = { open: activateWalkAway, ensureLoaded };
})();
