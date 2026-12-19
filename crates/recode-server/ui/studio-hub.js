"use strict";
// Calm Progressive-Disclosure `✦ Studio` Hub + Live `<100ms` Workspace File-Watcher SSE +
// `file:line` Deep-Link Editor Jump (`studio-hub.js`).
//
// Consolidates secondary power buttons (`☁️ Orbs`, `👥 Share`, `⚡ 2x Compare`) into a single calm
// `✦ Studio` popover (with live green activity indicator) so `.topbar .top-actions` stays clean
// and focused, while auto-reloading Live Split App Preview on external editor saves.
(() => {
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

  let menuWrapEl = null;
  let menuPopoverEl = null;
  let activityDotEl = null;
  let watchSource = null;

  function syncActivityDot() {
    if (!activityDotEl) return;
    const orbBadge = document.getElementById("orb-fleet-badge");
    const mpBadge = document.getElementById("mp-topbar-badge");
    const phoneBadge = document.getElementById("rc-phone-pair-badge");
    const hasOrb = orbBadge && !orbBadge.hidden && Number(orbBadge.textContent || 0) > 0;
    const hasMp = mpBadge && !mpBadge.hidden;
    const hasPhone = phoneBadge && !phoneBadge.hidden;
    activityDotEl.hidden = !(hasOrb || hasMp || hasPhone);
  }

  function consolidateSecondaryTriggers() {
    for (const id of ["orb-fleet-trigger", "mp-share-trigger", "rc-bakeoff-trigger"]) {
      const el = document.getElementById(id);
      if (el) el.classList.add("rc-consolidated-in-studio");
    }
    syncActivityDot();
  }

  function closePopover() {
    if (menuPopoverEl) menuPopoverEl.hidden = true;
  }

  function buildMenuItem(icon, title, subtitle, badgeText, onClick) {
    const row = make("button", "rc-studio-item");
    row.type = "button";
    const left = make("div", "rc-studio-item-left");
    left.append(
      make("span", "rc-studio-icon", icon),
      make("div", "rc-studio-copy"),
    );
    left.lastChild.append(
      make("strong", null, title),
      make("span", null, subtitle),
    );
    row.append(left);
    if (badgeText) {
      row.append(make("span", "rc-studio-badge", badgeText));
    }
    row.addEventListener("click", () => {
      closePopover();
      onClick();
    });
    return row;
  }

  function populateStudioPopover() {
    if (!menuPopoverEl) return;
    menuPopoverEl.replaceChildren();

    const orbCount = document.getElementById("orb-fleet-badge")?.hidden
      ? ""
      : document.getElementById("orb-fleet-badge")?.textContent || "";
    const mpLive = document.getElementById("mp-topbar-badge")?.hidden ? "" : "Live";
    const phoneLive = document.getElementById("rc-phone-pair-badge")?.hidden
      ? ""
      : document.getElementById("rc-phone-pair-badge")?.textContent?.replace(/^📱\s*/, "") || "Paired";

    const secCreate = make("div", "rc-studio-section");
    secCreate.append(
      make("div", "rc-studio-heading", "Create & Visual"),
      buildMenuItem(
        "⚡",
        "Live Split App Preview",
        "Interactive desktop/mobile preview + Tap-to-Edit & App DB",
        "",
        () => globalThis.RecodeAppCreator?.openPreview?.("/app-preview/"),
      ),
      buildMenuItem(
        "📸",
        "Snap Screen & Draw-Over",
        "Capture Mac region or preview and draw arrows/callouts",
        "⌘⇧S",
        () => globalThis.RecodeVisualIntake?.openAnnotator?.(""),
      ),
      buildMenuItem(
        "⚡",
        "2x Parallel Bake-Off",
        "Compare two models or design directions in side-by-side worktrees",
        "",
        () => globalThis.RecodeBakeoff?.openModal?.(""),
      ),
    );

    const secPro = make("div", "rc-studio-section");
    secPro.append(
      make("div", "rc-studio-heading", "Cloud, Guards & Team"),
      buildMenuItem(
        "☁️",
        "Cloud Orb Fleet",
        "Zero-setup Fly.io / SSH / Hosted / Local Orbs & issue triggers",
        orbCount ? `${orbCount} active` : "",
        () => globalThis.RecodeOrbFleet?.open?.("", "orbs"),
      ),
      buildMenuItem(
        "👥",
        "Live Multiplayer Room",
        "Share live thread & collaborative File-Tour review link",
        mpLive,
        () => globalThis.RecodeMultiplayer?.openShareModal?.(),
      ),
      buildMenuItem(
        "📱",
        "2-Second QR Phone Pairing",
        "Scan single-use QR to test live apps & steer from iPhone or Android",
        phoneLive,
        () => globalThis.RecodePhonePair?.openModal?.(),
      ),
      buildMenuItem(
        "📌",
        "Behavioral Pins",
        "Zero-code continuous UI & command regression guards",
        "",
        () => globalThis.RecodePins?.openModal?.(),
      ),
      buildMenuItem(
        "🧭",
        "5-Chapter File Tour",
        "Walk changes in architectural narrative order",
        "",
        () => globalThis.RecodeFileTour?.open?.("working"),
      ),
      buildMenuItem(
        "🧠",
        "Project Lessons & Bounce",
        "Verified project memory & automatic context compaction",
        "",
        () => globalThis.RecodeWorkReceipt?.openLessonsModal?.(),
      ),
    );

    menuPopoverEl.append(secCreate, secPro);
  }

  function mountStudioHub() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("rc-studio-hub-wrap")) return;

    consolidateSecondaryTriggers();

    menuWrapEl = make("div", "rc-studio-wrap");
    menuWrapEl.id = "rc-studio-hub-wrap";

    const trigger = make("button", "button quiet theme-trigger rc-studio-trigger");
    trigger.type = "button";
    trigger.id = "rc-studio-trigger";
    trigger.title = "Open Studio Hub: Live Preview, Screen Annotate, 2x Bake-Off, Cloud Orbs, Multiplayer & Pins";
    activityDotEl = make("span", "rc-studio-dot");
    activityDotEl.hidden = true;
    trigger.append(make("span", null, "✦ Studio"), activityDotEl);

    menuPopoverEl = make("div", "rc-studio-popover");
    menuPopoverEl.hidden = true;

    trigger.addEventListener("click", (ev) => {
      ev.stopPropagation();
      consolidateSecondaryTriggers();
      const opening = menuPopoverEl.hidden;
      if (opening) populateStudioPopover();
      menuPopoverEl.hidden = !opening;
    });

    document.addEventListener("click", (ev) => {
      if (menuWrapEl && !menuWrapEl.contains(ev.target)) {
        closePopover();
      }
    });

    menuWrapEl.append(trigger, menuPopoverEl);
    const anchor = document.getElementById("app-new-trigger")?.nextSibling || actions.firstChild;
    actions.insertBefore(menuWrapEl, anchor);
    syncActivityDot();
    setInterval(syncActivityDot, 3000);
  }

  function startWorkspaceWatch() {
    if (typeof EventSource === "undefined" || watchSource) return;
    const tok = token();
    if (!tok) return;
    try {
      watchSource = new EventSource(`/api/workspace/watch?token=${encodeURIComponent(tok)}`);
      watchSource.onmessage = () => {
        // External save in Cursor/Zed/VS Code/Xcode -> instant Live Split App Preview hot-reload!
        globalThis.RecodeAppCreator?.reloadPreview?.();
      };
      watchSource.onerror = () => {
        watchSource?.close();
        watchSource = null;
      };
    } catch {}
  }

  async function openInEditor(relPath, line = 1, column = 1) {
    if (!relPath) return;
    try {
      const res = await api("POST", "/api/editor/open", {
        path: relPath,
        line: Number(line) || 1,
        column: Number(column) || 1,
      });
      if (!res.launched) {
        // Fallback: jump to Recodeing's built-in Files view
        document.getElementById("nav-files")?.click();
      }
      return res;
    } catch {
      document.getElementById("nav-files")?.click();
      return null;
    }
  }

  function boot() {
    // Run right after sibling scripts mount their triggers so we consolidate cleanly
    setTimeout(mountStudioHub, 0);
    startWorkspaceWatch();
    globalThis.RecodeStudioHub = {
      openInEditor,
      openPopover: () => {
        mountStudioHub();
        populateStudioPopover();
        if (menuPopoverEl) menuPopoverEl.hidden = false;
      },
    };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();
