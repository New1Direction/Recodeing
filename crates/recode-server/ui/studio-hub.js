"use strict";
// Calm Progressive-Disclosure `✦ Studio` Hub + Live `<100ms` Workspace File-Watcher SSE +
// `file:line` Deep-Link Editor Jump (`studio-hub.js`).
//
// Consolidates secondary power buttons (`☁️ Remote agents`, `👥 Share`, `⚡ 2x Compare`) into a
// single calm `✦ Studio` popover (with live green activity indicator) so `.topbar .top-actions`
// stays clean and focused, while auto-reloading Live Split App Preview on external editor saves.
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

  // Marks an element as part of a labs feature: hidden until the labs switch is on (labs.js).
  const labsOnly = (el) => { el.dataset.labs = ""; return el; };

  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function ico(name, size = 14) {
    if (typeof globalThis.rcIcon === "function") return globalThis.rcIcon(name, size);
    return make("span", "rc-svg-ico");
  }

  function setBtnLabel(el, iconName, text, size = 13) {
    if (typeof globalThis.rcSetIconText === "function") {
      return globalThis.rcSetIconText(el, iconName, text, size);
    }
    el.textContent = text;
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
  let mcpActiveCount = 0;
  let mcpBackdropEl = null;
  let mcpBodyEl = null;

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
      setBtnLabel(updateMainBtnEl, "update", `Update to ${ver}`, 13);
      updateMainBtnEl.disabled = false;
      updateDismissBtnEl.hidden = false;
      wrap.hidden = false;
    } else {
      wrap.hidden = true;
    }
    syncActivityDot();
  }

  const RELAUNCH_LOOK_MS = 350;
  // The old dashboard stops what it runs first, for up to 20 seconds (LONGEST_END in closing.rs), and the next one starts then.
  const RELAUNCH_LOOKS = 90;

  async function waitForRelaunchedServerAndReload() {
    const tok = token();
    for (let i = 0; i < RELAUNCH_LOOKS; i += 1) {
      await new Promise((r) => setTimeout(r, RELAUNCH_LOOK_MS));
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
      setBtnLabel(updateMainBtnEl, "refresh", `Updating to ${ver}…`, 13);
      updateDismissBtnEl.hidden = true;
    }
    showUpdateToast(`Downloading & verifying Recodeing ${ver}…`);
    try {
      const res = await api("POST", "/api/update/apply", {});
      const installed = res.installed_version || ver;
      if (wrap) {
        setBtnLabel(updateMainBtnEl, "check", `Updated to ${installed} — Restarting…`, 13);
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
    if (!activityDotEl || document.hidden) return;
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
    for (const id of [
      "app-new-trigger",
      "orb-fleet-trigger",
      "mp-share-trigger",
      "rc-bakeoff-trigger",
      "rc-ship-trigger",
    ]) {
      const el = document.getElementById(id);
      if (el) el.classList.add("rc-consolidated-in-studio");
    }
    syncActivityDot();
  }

  function closePopover() {
    if (menuPopoverEl) menuPopoverEl.hidden = true;
    document.getElementById("rc-studio-trigger")?.setAttribute("aria-expanded", "false");
  }

  function buildMenuItem(iconName, title, subtitle, badgeText, onClick) {
    const row = make("button", "rc-studio-item");
    row.type = "button";
    const left = make("div", "rc-studio-item-left");
    const iconWrap = make("span", "rc-studio-icon");
    iconWrap.append(ico(iconName, 15));
    left.append(
      iconWrap,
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
      : (document.getElementById("rc-phone-pair-badge")?.textContent || "").trim() || "Paired";

    const secCreate = make("div", "rc-studio-section");
    secCreate.append(
      make("div", "rc-studio-heading", "Create & Visual"),
      buildMenuItem(
        "new-app",
        "Create a New App",
        "Zero-repo full-stack app in ~/RecodeingApps with live Split Preview",
        "",
        () => globalThis.RecodeAppCreator?.openNewApp?.(""),
      ),
      buildMenuItem(
        "bolt",
        "Live Split App Preview",
        "Interactive desktop/mobile preview + localhost dev-server proxy",
        "",
        () => globalThis.RecodeAppCreator?.openPreview?.("/app-preview/"),
      ),
      buildMenuItem(
        "camera",
        "Snap Screen & Draw-Over",
        "Capture Mac region or preview and draw arrows/callouts",
        "⌘⇧S",
        () => globalThis.RecodeVisualIntake?.openAnnotator?.(""),
      ),
      buildMenuItem(
        "split",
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
        "cloud",
        "Remote agents",
        "Run tasks on Fly.io, SSH, hosted or local worktrees, with issue triggers",
        orbCount ? `${orbCount} active` : "",
        () => globalThis.RecodeOrbFleet?.open?.("", "orbs"),
      ),
      labsOnly(buildMenuItem(
        "users",
        "Live Multiplayer Room",
        "Share live thread & collaborative File-Tour review link",
        mpLive,
        () => globalThis.RecodeMultiplayer?.openShareModal?.(),
      )),
      labsOnly(buildMenuItem(
        "phone",
        "QR Phone Pairing",
        "Scan single-use QR to test live apps & steer from iPhone or Android",
        phoneLive,
        () => globalThis.RecodePhonePair?.openModal?.(),
      )),
      buildMenuItem(
        "pin",
        "Behavioral Pins",
        "Zero-code continuous UI & command regression guards",
        "",
        () => globalThis.RecodePins?.openModal?.(),
      ),
      buildMenuItem(
        "plug",
        "1-Click Integrations (MCP)",
        "Install GitHub, Playwright, Postgres, Linear, Sentry & Stripe with 0600 lockbox secrets",
        mcpActiveCount > 0 ? `${mcpActiveCount} active` : "",
        () => openMcpModal(),
      ),
      buildMenuItem(
        "compass",
        "5-Chapter File Tour",
        "Walk changes in architectural narrative order",
        "",
        () => globalThis.RecodeFileTour?.open?.("working"),
      ),
      buildMenuItem(
        "book",
        "Project Lessons & Bounce",
        "Verified project memory & automatic context compaction",
        "",
        () => globalThis.RecodeWorkReceipt?.openLessonsModal?.(),
      ),
      buildMenuItem(
        "ship",
        "Ship & Publish",
        "Export or deploy a web app with your own hosting account, or open a GitHub pull request",
        "",
        () => globalThis.RecodeShip?.openModal?.(""),
      ),
    );

    const secSys = make("div", "rc-studio-section");
    const curVer = updateState?.current_version || "";
    if (updateState && (updateState.update_available || updateState.mac_app_outdated)) {
      const nextVer = targetUpdateLabel(updateState);
      secSys.append(
        make("div", "rc-studio-heading", "System & Updates"),
        buildMenuItem(
          "update",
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
          "refresh",
          "Check for Updates",
          "Verify latest GitHub Release and update CLI + Mac App in 1 click",
          curVer,
          () => checkForUpdates({ refresh: true, notifyUpToDate: true }),
        ),
      );
    }

    const modeSwitch = globalThis.RecodeExperienceMode?.buildModeSwitch?.();
    if (modeSwitch) menuPopoverEl.append(modeSwitch);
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
    trigger.setAttribute("aria-expanded", "false");
    trigger.title = "Open Studio Hub: Live Preview, Screen Annotate, 2x Bake-Off, remote agents, Multiplayer & Pins";
    activityDotEl = make("span", "rc-studio-dot");
    activityDotEl.hidden = true;
    trigger.append(ico("studio", 13), make("span", null, "Studio"), activityDotEl);

    menuPopoverEl = make("div", "rc-studio-popover");
    menuPopoverEl.hidden = true;

    trigger.addEventListener("click", (ev) => {
      ev.stopPropagation();
      consolidateSecondaryTriggers();
      const opening = menuPopoverEl.hidden;
      if (opening) {
        globalThis.RecodeClosePopovers?.("studio-hub");
        populateStudioPopover();
      }
      menuPopoverEl.hidden = !opening;
      trigger.setAttribute("aria-expanded", String(opening));
    });

    document.addEventListener("click", (ev) => {
      if (ev.composedPath().some((n) => n?.classList?.contains?.("dd-list"))) return;
      if (menuWrapEl && !ev.composedPath().includes(menuWrapEl)) {
        closePopover();
      }
    }, true);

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

  async function refreshMcpCount() {
    if (!token()) return;
    try {
      const cat = await api("GET", "/api/mcp/catalog");
      mcpActiveCount = Number(cat?.active_count) || 0;
    } catch {}
  }

  function renderMcpCatalog(cat) {
    if (!mcpBodyEl) return;
    mcpActiveCount = Number(cat?.active_count) || 0;
    mcpBodyEl.replaceChildren();
    for (const p of cat?.presets || []) {
      const card = make("div", "rc-mcp-card");
      const top = make("div", "rc-mcp-card-top");
      const meta = make("div", "rc-mcp-meta");
      const titleRow = make("div", "rc-mcp-title-row");
      titleRow.append(
        ico(p.icon || "plug", 15),
        make("strong", null, p.title || p.id),
        make("span", "rc-mcp-cat", p.category || "MCP"),
      );
      if (p.installed) {
        const stText = p.disabled ? "Paused" : p.setup_hint ? "Needs setup" : p.secret_configured ? "Active" : "Needs Key";
        const stCls = p.disabled || p.setup_hint || !p.secret_configured ? "rc-mcp-pill warn" : "rc-mcp-pill ok";
        titleRow.append(make("span", stCls, stText));
      }
      meta.append(titleRow, make("p", "rc-mcp-desc", p.description || ""));
      if (p.setup_hint) meta.append(make("p", "rc-mcp-desc", p.setup_hint));

      let secretInput = null;
      if (p.secret_env) {
        secretInput = make("input", "rc-mcp-secret-input");
        secretInput.type = "password";
        secretInput.autocomplete = "off";
        secretInput.placeholder = p.secret_configured
          ? `${p.secret_env} saved in 0600 lockbox (paste to rotate)`
          : `${p.secret_env} (${p.secret_hint || "paste token"})`;
        meta.append(secretInput);
      }

      const actions = make("div", "rc-mcp-actions");
      if (!p.installed) {
        const addBtn = make("button", "button primary", "Install");
        addBtn.type = "button";
        addBtn.addEventListener("click", async () => {
          addBtn.disabled = true;
          try {
            const secret = secretInput?.value?.trim() || undefined;
            const res = await api("POST", "/api/mcp/install", { preset: p.id, secret });
            renderMcpCatalog(res.catalog);
            showUpdateToast(`✓ Installed ${p.title} MCP server.`);
          } catch (err) {
            addBtn.disabled = false;
            showUpdateToast(`Install failed: ${err?.message || "error"}`, true);
          }
        });
        actions.append(addBtn);
      } else {
        if (secretInput) {
          const keyBtn = make("button", "button quiet", "Save Key");
          keyBtn.type = "button";
          keyBtn.addEventListener("click", async () => {
            const secret = secretInput.value.trim();
            if (!secret) {
              secretInput.focus();
              return;
            }
            keyBtn.disabled = true;
            try {
              const res = await api("POST", "/api/mcp/install", { preset: p.id, secret });
              renderMcpCatalog(res.catalog);
              showUpdateToast(`✓ Saved ${p.secret_env} in 0600 lockbox.`);
            } catch (err) {
              keyBtn.disabled = false;
              showUpdateToast(`Could not save key: ${err?.message || "error"}`, true);
            }
          });
          actions.append(keyBtn);
        }
        const toggleBtn = make("button", "button quiet", p.disabled ? "Enable" : "Pause");
        toggleBtn.type = "button";
        toggleBtn.addEventListener("click", async () => {
          toggleBtn.disabled = true;
          try {
            const res = await api("POST", "/api/mcp/toggle", { name: p.id, disabled: !p.disabled });
            renderMcpCatalog(res.catalog);
          } catch (err) {
            toggleBtn.disabled = false;
            showUpdateToast(`Toggle failed: ${err?.message || "error"}`, true);
          }
        });
        const rmBtn = make("button", "button quiet", "Remove");
        rmBtn.type = "button";
        rmBtn.addEventListener("click", async () => {
          rmBtn.disabled = true;
          try {
            const res = await api("POST", "/api/mcp/remove", { name: p.id });
            renderMcpCatalog(res.catalog);
            showUpdateToast(`Removed ${p.title} MCP server.`);
          } catch (err) {
            rmBtn.disabled = false;
            showUpdateToast(`Remove failed: ${err?.message || "error"}`, true);
          }
        });
        actions.append(toggleBtn, rmBtn);
      }
      top.append(meta, actions);
      card.append(top);
      mcpBodyEl.append(card);
    }
  }

  async function openMcpModal() {
    if (!mcpBackdropEl) {
      mcpBackdropEl = make("div", "rc-mcp-backdrop");
      const modal = make("div", "rc-mcp-modal");
      modal.setAttribute("role", "dialog");
      modal.setAttribute("aria-label", "1-Click MCP Integrations");
      const hdr = make("div", "rc-mcp-header");
      const hdrCopy = make("div", "rc-mcp-header-copy");
      const hdrTitle = make("h3", "rc-ico-inline");
      hdrTitle.append(ico("plug", 16), make("span", null, "1-Click Integrations (MCP)"));
      hdrCopy.append(
        hdrTitle,
        make(
          "p",
          null,
          "Install verified MCP servers in 1 click. API tokens stay in the owner-only (0600) mcp-secrets.json lockbox — never in settings.json.",
        ),
      );
      const closeBtn = make("button", "button quiet", "Close");
      closeBtn.type = "button";
      closeBtn.addEventListener("click", () => {
        mcpBackdropEl.hidden = true;
      });
      hdr.append(hdrCopy, closeBtn);
      mcpBodyEl = make("div", "rc-mcp-list");
      modal.append(hdr, mcpBodyEl);
      mcpBackdropEl.append(modal);
      mcpBackdropEl.addEventListener("click", (ev) => {
        if (ev.target === mcpBackdropEl) mcpBackdropEl.hidden = true;
      });
      document.addEventListener("keydown", (ev) => {
        if (ev.key === "Escape" && mcpBackdropEl && !mcpBackdropEl.hidden) {
          mcpBackdropEl.hidden = true;
        }
      });
      document.body.append(mcpBackdropEl);
    }
    mcpBackdropEl.hidden = false;
    mcpBodyEl.replaceChildren(make("p", "rc-mcp-desc", "Loading integrations catalog…"));
    try {
      const cat = await api("GET", "/api/mcp/catalog");
      renderMcpCatalog(cat);
    } catch (err) {
      mcpBodyEl.replaceChildren(
        make("p", "rc-mcp-desc", `Could not load catalog: ${err?.message || "offline"}`),
      );
    }
  }

  async function maybeAutoResumeInitialTake() {
    if (!token()) return;
    try {
      const res = await api("GET", "/api/takes/initial-resume");
      if (res?.take_id && typeof globalThis.recodeResumeTake === "function") {
        globalThis.recodeResumeTake(res.take_id);
      }
    } catch {}
  }

  function boot() {
    // Run right after sibling scripts mount their triggers so we consolidate cleanly
    setTimeout(mountStudioHub, 0);
    setTimeout(() => maybeAutoResumeInitialTake(), 750);
    setTimeout(() => refreshMcpCount(), 1100);
    setTimeout(() => checkForUpdates({ refresh: false }), 1400);
    setInterval(() => checkForUpdates({ refresh: false }), 30 * 60 * 1000);
    startWorkspaceWatch();
    globalThis.RecodeStudioHub = {
      openInEditor,
      checkForUpdates,
      applyOneClickUpdate,
      openMcpModal: async () => {
        globalThis.RecodeClosePopovers?.("");
        return openMcpModal();
      },
      closePopover,
      openPopover: () => {
        globalThis.RecodeClosePopovers?.("studio-hub");
        mountStudioHub();
        populateStudioPopover();
        if (menuPopoverEl) menuPopoverEl.hidden = false;
        document.getElementById("rc-studio-trigger")?.setAttribute("aria-expanded", "true");
      },
    };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();
