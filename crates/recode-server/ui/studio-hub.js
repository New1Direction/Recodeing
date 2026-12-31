"use strict";
// The More menu at the end of the top bar, the watcher that reloads the app preview when a file is saved in another
// editor, and the jump from `file:line` to an editor.
//
// The top bar has only what belongs to the open work. What a script adds goes in here (one-look.test.cjs checks it); a
// dot on the button says that something in here is at work.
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

  function showUpdateToast(message, isError = false, actionLabel = "", onAction = null) {
    if (toastTimer) clearTimeout(toastTimer);
    if (!toastEl) {
      toastEl = make("div", "rc-update-toast");
      document.body.appendChild(toastEl);
    }
    toastEl.className = isError ? "rc-update-toast rc-update-toast-err" : "rc-update-toast";
    toastEl.replaceChildren(make("span", null, message));
    if (actionLabel && typeof onAction === "function") {
      const act = make("button", "button btn-xs", actionLabel);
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

      updateMainBtnEl = make("button", "button btn-xs");
      updateMainBtnEl.type = "button";
      updateMainBtnEl.id = "rc-update-one-click-btn";
      updateMainBtnEl.title = "Loads the new version, checks that it is the published one (SHA-256), and starts again";
      updateMainBtnEl.addEventListener("click", () => {
        applyOneClickUpdate();
      });

      updateDismissBtnEl = make("button", "button icon-btn", "✕");
      updateDismissBtnEl.type = "button";
      updateDismissBtnEl.id = "rc-update-dismiss-btn";
      updateDismissBtnEl.title = "Not now. Hides this notice for this version";
      updateDismissBtnEl.setAttribute("aria-label", "Close");
      updateDismissBtnEl.addEventListener("click", async (ev) => {
        ev.stopPropagation();
        if (updateBusy) return;
        updatePillWrapEl.hidden = true;
        try {
          await api("POST", "/api/update/dismiss");
          if (updateState) updateState.dismissed = true;
          syncActivityDot();
        } catch (err) {
          showUpdateToast(`This could not be saved, so the notice comes back. ${err.message}`, true);
        }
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
    showUpdateToast(`Loading Recodeing ${ver} and checking it…`);
    try {
      const res = await api("POST", "/api/update/apply", {});
      const installed = res.installed_version || ver;
      if (wrap) {
        setBtnLabel(updateMainBtnEl, "check", `Starting ${installed}…`, 13);
      }
      const isMacShell =
        document.documentElement.dataset.shell === "mac-app" &&
        Boolean(globalThis.webkit?.messageHandlers?.recodeWindow);
      if (isMacShell) {
        showUpdateToast(`Recodeing ${installed} is installed. It starts again now.`);
        setTimeout(() => {
          globalThis.webkit.messageHandlers.recodeWindow.postMessage({
            action: "relaunchApp",
            appPath: res.mac_app_path || "",
          });
        }, 450);
        return;
      }
      if (res.can_relaunch_server) {
        showUpdateToast(`Recodeing ${installed} is installed. It starts again now.`);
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
      showUpdateToast(`Recodeing ${installed} is installed. Start Recodeing again to use it.`);
    } catch (err) {
      updateBusy = false;
      renderUpdatePill();
      showUpdateToast(
        `The update was not installed. ${err?.message || "Is this computer online?"}`,
        true,
        "Try again",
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
      if (notifyUpToDate) showUpdateToast("Looking for a newer release…");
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
            `Recodeing ${ver} is out. You have ${st.current_version}.`,
            false,
            `Update to ${ver}`,
            () => applyOneClickUpdate(),
          );
        }
      } else if (notifyUpToDate) {
        showUpdateToast(`You have the newest release, ${st.current_version || "it is up to date"}.`);
      }
      return st;
    } catch (err) {
      if (notifyUpToDate) {
        showUpdateToast(`Newer releases could not be looked up. ${err?.message || "Is this computer online?"}`, true);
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
      make("div", "rc-studio-heading", "Make"),
      buildMenuItem("new-app", "New app", "From an idea, with a live preview", "",
        () => globalThis.RecodeAppCreator?.openNewApp?.("")),
      buildMenuItem("eye", "Preview", "Your app beside the chat", "",
        () => globalThis.RecodeAppCreator?.openPreview?.("/app-preview/")),
      buildMenuItem("camera", "Draw on a screenshot", "Show what you mean", "⌘⇧S",
        () => globalThis.RecodeVisualIntake?.openAnnotator?.("")),
      buildMenuItem("split", "Compare two models", "Both build the same, side by side", "",
        () => globalThis.RecodeBakeoff?.openModal?.("")),
      buildMenuItem("ship", "Publish", "Put an app online with your own hosting account, or open a pull request", "",
        () => globalThis.RecodeShip?.openModal?.("")),
    );

    const secPro = make("div", "rc-studio-section");
    secPro.append(
      make("div", "rc-studio-heading", "This project"),
      buildMenuItem("plug", "Connected tools", "GitHub, Postgres, Linear and more (MCP)",
        mcpActiveCount > 0 ? `${mcpActiveCount} on` : "",
        () => openMcpModal()),
      buildMenuItem("pin", "Standing checks", "Know when a page or a command breaks", "",
        () => globalThis.RecodePins?.openModal?.()),
      buildMenuItem("compass", "Step by step", "A walk through the changes, in the order that explains them", "",
        () => openChangesModal("steps", { range: "working" })),
      buildMenuItem("clock", "Debugger", "Every step of the agent, with its time, its cost and what it saw", "⌘J",
        () => void toggleDebugger()),
      buildMenuItem("book", "What Recodeing remembers", "Notes from earlier chats in this project", "",
        () => globalThis.RecodeWorkReceipt?.openLessonsModal?.()),
    );

    const secAway = make("div", "rc-studio-section");
    secAway.append(
      make("div", "rc-studio-heading", "Away from this computer"),
      buildMenuItem("cloud", "Remote agents", "On a server, over SSH, or from an issue",
        orbCount ? `${orbCount} at work` : "",
        () => globalThis.RecodeOrbFleet?.open?.("", "orbs")),
      labsOnly(buildMenuItem(
        "users", "Share this chat", "Others can read along", mpLive,
        () => globalThis.RecodeMultiplayer?.openShareModal?.())),
      labsOnly(buildMenuItem(
        "phone", "Connect a phone", "Try the app and steer from it", phoneLive,
        () => globalThis.RecodePhonePair?.openModal?.())),
      buildMenuItem("voice", "Voice, sharing and notifications", "Speak instead of typing, or send a link to this chat", "",
        () => void globalThis.RecodeRoamVoice?.open?.()),
    );

    const secSys = make("div", "rc-studio-section");
    const curVer = updateState?.current_version || "";
    secSys.append(make("div", "rc-studio-heading", "Recodeing"));
    if (updateState && (updateState.update_available || updateState.mac_app_outdated)) {
      secSys.append(buildMenuItem("update", `Update to ${targetUpdateLabel(updateState)}`,
        `You have ${curVer || "an older version"}. Checked, installed and started again for you`, "New",
        () => applyOneClickUpdate()));
    } else {
      secSys.append(buildMenuItem("refresh", "Check for updates", "Looks for a newer release", curVer,
        () => checkForUpdates({ refresh: true, notifyUpToDate: true })));
    }

    const modeSwitch = globalThis.RecodeExperienceMode?.buildModeSwitch?.();
    if (modeSwitch) menuPopoverEl.append(modeSwitch);
    menuPopoverEl.append(secCreate, secPro, secAway, secSys);
  }

  function mountStudioHub() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("rc-studio-hub-wrap")) return;

    consolidateSecondaryTriggers();

    menuWrapEl = make("div", "rc-studio-wrap");
    menuWrapEl.id = "rc-studio-hub-wrap";

    const trigger = make("button", "button icon-btn rc-studio-trigger");
    trigger.type = "button";
    trigger.id = "rc-studio-trigger";
    trigger.setAttribute("aria-expanded", "false");
    trigger.title = "More: apps, screenshots, connected tools, remote agents, updates";
    trigger.setAttribute("aria-label", "More");
    trigger.setAttribute("aria-haspopup", "menu");
    activityDotEl = make("span", "rc-studio-dot");
    activityDotEl.hidden = true;
    trigger.append(ico("more", 18), activityDotEl);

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
    actions.append(menuWrapEl);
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
        // A file was saved in another editor.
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

  // ---- connected tools ----------------------------------------------------------------------------------------------

  async function openMcpModal() {
    const box = partOf("div", "sheet-form", make("p", null, "Loading…"));
    openSheet("Connected tools", box);
    try {
      renderTools(box, await api("GET", "/api/mcp/catalog"));
    } catch (err) {
      box.replaceChildren(make("p", "sheet-wrong", err.message));
    }
  }

  function renderTools(box, cat) {
    mcpActiveCount = Number(cat?.active_count) || 0;
    const others = (cat?.custom_servers || []).map((one) => (one.disabled ? `${one.name} (paused)` : one.name));
    box.replaceChildren(
      make("p", null, "What the agent can use besides your files (MCP). A key stays on this computer, in a file that only you can read, and not in your settings."),
      partOf("div", "rebot-list", ...(cat?.presets || []).map((one) => toolCard(box, one))));
    if (others.length > 0) box.append(make("p", null, `From your own settings: ${others.join(", ")}.`));
  }

  function toolCard(box, one) {
    const isMissingKey = !one.secret_configured;
    const [state, tone] = one.disabled ? ["Paused", " tone-wait"] : isMissingKey ? ["Needs a key", " tone-wait"] : ["On", " tone-ok"];
    const top = partOf("div", "rebot-card-top", ico(one.icon || "plug", 15), make("strong", "rebot-card-title", one.title || one.id));
    if (one.category) top.append(make("span", "bots-pill", one.category));
    if (one.installed) top.append(make("span", `bots-pill${tone}`, state));
    const card = partOf("article", "rebot-card", top, make("div", "rebot-card-meta", one.description || ""));

    const key = one.secret_env ? textField({ type: "password", value: "", autocomplete: "off", placeholder: isMissingKey ? one.secret_hint || "" : "Saved. Write a new one to replace it" }) : null;
    if (key) card.append(sheetField(`Key (${one.secret_env})`, key));

    const wrong = make("p", "sheet-wrong");
    wrong.setAttribute("role", "alert");
    wrong.hidden = true;
    const buttons = partOf("div", "rebot-card-actions");
    /** A button that changes the tool: the others wait, and what went wrong stands under them. */
    const add = (name, title, ask, done = "") => {
      const b = make("button", "button btn-xs", name);
      b.type = "button";
      b.title = title;
      b.addEventListener("click", async () => {
        for (const other of buttons.children) other.disabled = true;
        wrong.hidden = true;
        try {
          const { catalog } = await ask();
          renderTools(box, catalog);
          if (done) showMagicToast(done, "", "ok");
        } catch (err) {
          wrong.textContent = err.message;
          wrong.hidden = false;
          for (const other of buttons.children) other.disabled = false;
        }
      });
      buttons.append(b);
    };
    const secret = () => key?.value.trim() || undefined;
    if (!one.installed) {
      add("Connect", "The agent can use it from now on", () => api("POST", "/api/mcp/install", { preset: one.id, secret: secret() }), `${one.title} is connected`);
    } else {
      if (key) {
        add("Save key", "Replaces the one that is saved", async () => {
          if (!secret()) throw new Error("Write the key first.");
          return api("POST", "/api/mcp/install", { preset: one.id, secret: secret() });
        }, "The key is saved");
      }
      add(one.disabled ? "Turn on" : "Pause", one.disabled ? "The agent can use it again" : "The agent cannot use it until you turn it on again",
        () => api("POST", "/api/mcp/toggle", { name: one.id, disabled: !one.disabled }));
      add("Remove", "Takes it off the list of the agent", () => api("POST", "/api/mcp/remove", { name: one.id }), `${one.title} is removed`);
    }
    card.append(buttons, wrong);
    return card;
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
