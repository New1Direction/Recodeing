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
  let updateState = null;
  let updatePillWrapEl = null;
  let updateMainBtnEl = null;
  let updateDismissBtnEl = null;
  let updateBusy = false;
  let toastEl = null;
  let toastTimer = null;

  function showUpdateToast(message, isError = false, actionLabel = "", onAction = null) {
    if (toastTimer) clearTimeout(toastTimer);
    if (!toastEl) {
      toastEl = make("div", "rc-update-toast");
      document.body.appendChild(toastEl);
    }
    toastEl.className = isError ? "rc-update-toast rc-update-toast-err" : "rc-update-toast";
    toastEl.replaceChildren(make("span", null, message));
    if (actionLabel && typeof onAction === "function") {
      const act = make("button", "button quiet", actionLabel);
      act.type = "button";
      act.addEventListener("click", () => {
        toastEl.hidden = true;
        onAction();
      });
      toastEl.appendChild(act);
    }
    toastEl.hidden = false;
    toastTimer = setTimeout(() => {
      if (toastEl) toastEl.hidden = true;
    }, isError ? 8000 : 4500);
  }

  function hasActionableUpdate(st) {
    if (!st) return false;
    return Boolean((st.update_available || st.mac_app_outdated) && !st.dismissed);
  }

  function targetUpdateLabel(st) {
    if (!st) return "latest";
    return st.latest_version || st.current_version || "latest";
  }

  function ensureUpdatePill() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions) return null;
    if (!updatePillWrapEl) {
      updatePillWrapEl = make("div", "rc-update-pill-wrap");
      updatePillWrapEl.id = "rc-update-pill-wrap";
      updatePillWrapEl.hidden = true;

      updateMainBtnEl = make("button", "rc-update-btn");
      updateMainBtnEl.type = "button";
      updateMainBtnEl.id = "rc-update-one-click-btn";
      updateMainBtnEl.title = "1-Click SHA-256 verified update and automatic restart";
      updateMainBtnEl.addEventListener("click", () => {
        applyOneClickUpdate();
      });

      updateDismissBtnEl = make("button", "rc-update-dismiss", "×");
      updateDismissBtnEl.type = "button";
      updateDismissBtnEl.id = "rc-update-dismiss-btn";
      updateDismissBtnEl.title = "Dismiss update notice for this version";
      updateDismissBtnEl.setAttribute("aria-label", "Dismiss update notice");
      updateDismissBtnEl.addEventListener("click", async (ev) => {
        ev.stopPropagation();
        if (updateBusy) return;
        updatePillWrapEl.hidden = true;
        try {
          await api("POST", "/api/update/dismiss");
          if (updateState) updateState.dismissed = true;
          syncActivityDot();
        } catch {}
      });

      updatePillWrapEl.append(updateMainBtnEl, updateDismissBtnEl);
      const anchor = document.getElementById("rc-studio-hub-wrap") || actions.firstChild;
      actions.insertBefore(updatePillWrapEl, anchor);
    }
    return updatePillWrapEl;
  }

  function renderUpdatePill() {
    const wrap = ensureUpdatePill();
    if (!wrap || updateBusy) return;
    if (hasActionableUpdate(updateState)) {
      const ver = targetUpdateLabel(updateState);
      updateMainBtnEl.textContent = `⬆ Update to ${ver}`;
      updateMainBtnEl.disabled = false;
      updateDismissBtnEl.hidden = false;
      wrap.hidden = false;
    } else {
      wrap.hidden = true;
    }
    syncActivityDot();
  }

  async function waitForRelaunchedServerAndReload() {
    const tok = token();
    for (let i = 0; i < 28; i += 1) {
      await new Promise((r) => setTimeout(r, 350));
      try {
        const st = await api("GET", "/api/update/status");
        if (st && st.current_version) {
          if (tok) {
            window.location.replace(`${window.location.pathname}${window.location.search}#${tok}`);
          }
          window.location.reload();
          return;
        }
      } catch {}
    }
    showUpdateToast("Update installed. Reload this tab to open the new version.", false, "Reload", () => {
      const tok2 = token();
      if (tok2) {
        window.location.replace(`${window.location.pathname}${window.location.search}#${tok2}`);
      }
      window.location.reload();
    });
  }

  async function applyOneClickUpdate() {
    if (updateBusy) return;
    updateBusy = true;
    const ver = targetUpdateLabel(updateState);
    const wrap = ensureUpdatePill();
    if (wrap) {
      wrap.hidden = false;
      updateMainBtnEl.disabled = true;
      updateMainBtnEl.textContent = `⏳ Updating to ${ver}…`;
      updateDismissBtnEl.hidden = true;
    }
    showUpdateToast(`Downloading & verifying Recodeing ${ver}…`);
    try {
      const res = await api("POST", "/api/update/apply", {});
      const installed = res.installed_version || ver;
      if (wrap) {
        updateMainBtnEl.textContent = `✓ Updated to ${installed} — Restarting…`;
      }
      const isMacShell =
        document.documentElement.dataset.shell === "mac-app" &&
        Boolean(globalThis.webkit?.messageHandlers?.recodeWindow);
      if (isMacShell) {
        showUpdateToast(`✓ Updated to ${installed} — Relaunching Recodeing…`);
        setTimeout(() => {
          globalThis.webkit.messageHandlers.recodeWindow.postMessage({
            action: "relaunchApp",
            appPath: res.mac_app_path || "",
          });
        }, 450);
        return;
      }
      if (res.can_relaunch_server) {
        showUpdateToast(`✓ Updated to ${installed} — Restarting Studio server…`);
        await api("POST", "/api/update/relaunch", {});
        await waitForRelaunchedServerAndReload();
        return;
      }
      updateBusy = false;
      if (updateState) {
        updateState.current_version = installed;
        updateState.update_available = false;
        updateState.mac_app_outdated = false;
      }
      renderUpdatePill();
      showUpdateToast(`✓ Installed Recodeing ${installed}. Restart Recodeing to use the new build.`);
    } catch (err) {
      updateBusy = false;
      renderUpdatePill();
      showUpdateToast(
        `Update failed: ${err?.message || "check connection"}`,
        true,
        "Retry",
        () => applyOneClickUpdate(),
      );
    }
  }

  async function checkForUpdates(opts = {}) {
    const refresh = Boolean(opts.refresh);
    const notifyUpToDate = Boolean(opts.notifyUpToDate);
    const autoApply = Boolean(opts.autoApply);
    if (!token()) return null;
    try {
      if (notifyUpToDate) showUpdateToast("Checking GitHub Releases for updates…");
      const path = refresh ? "/api/update/status?refresh=1" : "/api/update/status";
      const st = await api("GET", path);
      updateState = st;
      if (refresh && (st.update_available || st.mac_app_outdated)) {
        st.dismissed = false;
      }
      renderUpdatePill();
      if (st.update_available || st.mac_app_outdated) {
        const ver = targetUpdateLabel(st);
        if (autoApply) {
          await applyOneClickUpdate();
        } else if (notifyUpToDate) {
          showUpdateToast(
            `Recodeing ${ver} is available (installed: ${st.current_version}).`,
            false,
            `Update to ${ver}`,
            () => applyOneClickUpdate(),
          );
        }
      } else if (notifyUpToDate) {
        showUpdateToast(`✓ Recodeing ${st.current_version || ""} is up to date.`);
      }
      return st;
    } catch (err) {
      if (notifyUpToDate) {
        showUpdateToast(`Could not check for updates: ${err?.message || "offline"}`, true);
      }
      return null;
    }
  }

  function syncActivityDot() {
    if (!activityDotEl) return;
    const orbBadge = document.getElementById("orb-fleet-badge");
    const mpBadge = document.getElementById("mp-topbar-badge");
    const phoneBadge = document.getElementById("rc-phone-pair-badge");
    const hasOrb = orbBadge && !orbBadge.hidden && Number(orbBadge.textContent || 0) > 0;
    const hasMp = mpBadge && !mpBadge.hidden;
    const hasPhone = phoneBadge && !phoneBadge.hidden;
    const hasUpd = hasActionableUpdate(updateState);
    activityDotEl.hidden = !(hasOrb || hasMp || hasPhone || hasUpd);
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

    const secSys = make("div", "rc-studio-section");
    const curVer = updateState?.current_version || "";
    if (updateState && (updateState.update_available || updateState.mac_app_outdated)) {
      const nextVer = targetUpdateLabel(updateState);
      secSys.append(
        make("div", "rc-studio-heading", "System & Updates"),
        buildMenuItem(
          "⬆️",
          `1-Click Update to ${nextVer}`,
          `Installed ${curVer || "older build"} — SHA-256 verify, install & auto-restart`,
          "NEW",
          () => applyOneClickUpdate(),
        ),
      );
    } else {
      secSys.append(
        make("div", "rc-studio-heading", "System & Updates"),
        buildMenuItem(
          "🔄",
          "Check for Updates",
          "Verify latest GitHub Release and update CLI + Mac App in 1 click",
          curVer,
          () => checkForUpdates({ refresh: true, notifyUpToDate: true }),
        ),
      );
    }

    menuPopoverEl.append(secCreate, secPro, secSys);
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
    setTimeout(() => checkForUpdates({ refresh: false }), 1400);
    setInterval(() => checkForUpdates({ refresh: false }), 30 * 60 * 1000);
    startWorkspaceWatch();
    globalThis.RecodeStudioHub = {
      openInEditor,
      checkForUpdates,
      applyOneClickUpdate,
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
