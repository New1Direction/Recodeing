"use strict";
// Zero-Repo Consumer "+ New App" Creator + Live Split App Preview with Tap-to-Comment,
// Closed-Loop Runtime Error Telemetry (console/uncaught/network), 1-Click AI Visual Check,
// and 1-Click Ship & Publish right beside Chat. Pure DOM construction only.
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

  function btn(label, cls, onClick, title) {
    const b = make("button", cls || "button quiet btn-xs", label);
    b.type = "button";
    if (title) b.title = title;
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  let modalEl = null;
  let splitDock = null;
  let previewFrame = null;
  let previewNote = null;
  let devSourceSel = null;
  let devServerBtn = null;
  let activePreviewUrl = "/app-preview/";
  let customPorts = [];
  let runtimeBadgeBtn = null;
  let runtimeDrawerEl = null;
  let serverLogsBtn = null;
  let serverLogsDrawerEl = null;
  let dataDrawerEl = null;
  let runtimeErrors = [];
  let tapMode = false;
  let mobileViewport = false;

  function closeModal() {
    if (modalEl) { modalEl.remove(); modalEl = null; }
  }

  function formatFixPrompt(errors) {
    const lines = errors.slice(-6).map((e, idx) => {
      const loc = e.source ? ` (${e.source}${e.line ? `:${e.line}` : ""})` : "";
      const stackLine = e.stack ? `\n   Stack: ${String(e.stack).split("\n").slice(0, 3).join(" | ")}` : "";
      return `${idx + 1}. [${e.kind}] ${e.message}${loc}${stackLine}`;
    });
    return `Fix the following live runtime error(s) detected in the app preview and verify the app runs cleanly with zero console or network errors:\n\n${lines.join("\n")}`;
  }

  function sendFixToChat(errors) {
    if (!errors.length) return;
    const promptBox = document.getElementById("prompt");
    const composer = document.getElementById("composer");
    if (!promptBox) return;
    promptBox.value = formatFixPrompt(errors);
    promptBox.dispatchEvent(new Event("input", { bubbles: true }));
    const busy = !document.getElementById("send-later")?.hidden || document.getElementById("send")?.disabled;
    if (composer && !busy) {
      composer.requestSubmit();
    } else {
      promptBox.focus();
    }
  }

  function icoOnlyBtn(iconName, label, cls, onClick) {
    const b = make("button", cls || "button quiet btn-xs rc-preview-icon-btn");
    b.type = "button";
    b.title = label;
    b.setAttribute("aria-label", label);
    if (typeof globalThis.rcIcon === "function") {
      b.append(globalThis.rcIcon(iconName, 13));
    } else {
      b.textContent = label.slice(0, 1);
    }
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  function icoBtn(iconName, label, cls, onClick, title) {
    const b = btn(label, cls, onClick, title);
    if (typeof globalThis.rcSetIconText === "function") {
      globalThis.rcSetIconText(b, iconName, label, 13);
    }
    return b;
  }

  function setIco(el, iconName, label, size = 13) {
    if (typeof globalThis.rcSetIconText === "function") {
      return globalThis.rcSetIconText(el, iconName, label, size);
    }
    el.textContent = label;
    return el;
  }

  function renderRuntimeState() {
    if (!runtimeBadgeBtn) return;
    const n = runtimeErrors.length;
    runtimeBadgeBtn.hidden = n === 0;
    setIco(runtimeBadgeBtn, "alert", `${n} Error${n === 1 ? "" : "s"}`, 12);
    if (!runtimeDrawerEl) return;
    if (n === 0) {
      runtimeDrawerEl.hidden = true;
      runtimeDrawerEl.replaceChildren();
      return;
    }
    runtimeDrawerEl.replaceChildren();
    const head = make("div", "rc-rt-drawer-head");
    head.append(
      make("strong", null, `Runtime Telemetry (${n} issue${n === 1 ? "" : "s"})`),
      make("div", "ft-nav-btns"),
    );
    const actions = head.lastChild;
    actions.append(
      icoBtn("wrench", "Fix All in Chat", "button primary btn-xs", () => {
        sendFixToChat(runtimeErrors);
      }),
      btn("Clear", "button quiet btn-xs", async () => {
        runtimeErrors = [];
        renderRuntimeState();
        await api("DELETE", "/api/runtime/telemetry").catch(() => {});
      }),
    );
    const list = make("div", "rc-rt-drawer-list");
    for (const item of runtimeErrors.slice(-8).reverse()) {
      const row = make("div", "rc-rt-error-row");
      const meta = make("div", "rc-rt-error-meta");
      meta.append(
        make("span", "rc-rt-kind", item.kind || "error"),
        make("span", "rebot-card-meta", item.source ? `${item.source}${item.line ? `:${item.line}` : ""}` : ""),
      );
      const msg = make("code", "rc-rt-msg", item.message || "");
      const rowBtns = make("div", "ft-nav-btns");
      if (item.source) {
        const cleanSrc = String(item.source).replace(/^https?:\/\/[^/]+/, "").replace(/^\/app-preview\//, "");
        if (cleanSrc && !cleanSrc.startsWith("http")) {
          rowBtns.append(
            btn("↗ Editor", "button quiet btn-xs", () => {
              globalThis.RecodeStudioHub?.openInEditor?.(cleanSrc, item.line || 1);
            }, "Jump directly to this file and line in your editor"),
          );
        }
      }
      rowBtns.append(btn("Fix →", "button secondary btn-xs", () => sendFixToChat([item])));
      row.append(meta, msg, rowBtns);
      list.append(row);
    }
    runtimeDrawerEl.append(head, list);
  }

  async function syncStoredTelemetry() {
    const data = await api("GET", "/api/runtime/telemetry").catch(() => null);
    if (data && Array.isArray(data.errors)) {
      runtimeErrors = data.errors;
      renderRuntimeState();
    }
  }

  function openNewAppModal(prefillIdea = "") {
    closeModal();
    const wrap = make("div", "rebot-sheet");
    const card = make("div", "rebot-sheet-card orb-modal-card");
    const head = make("div", "rebot-sheet-head");
    const hTitle = make("h3", null);
    setIco(hTitle, "new-app", "Create a New App (Zero Repo Setup)", 16);
    head.append(
      hTitle,
      btn("Close", "button quiet btn-xs", closeModal, "Close"),
    );

    const form = make("form", "rebot-form");
    form.append(make(
      "p",
      "rebot-card-meta",
      "Describe what you want to make in plain English. Recodeing creates a clean project in ~/RecodeingApps, opens the live interactive app beside Chat, and builds it while you watch.",
    ));

    const ideaIn = make("textarea", "rebot-input");
    ideaIn.rows = 3;
    ideaIn.required = true;
    ideaIn.value = prefillIdea;
    ideaIn.placeholder = "e.g. A shared team habit & streak board with live multi-device sync, dark glass cards…";

    // Optional URL Blueprint Cloner
    const bpRow = make("div", "orb-form-row");
    const urlIn = make("input", "rebot-input");
    urlIn.placeholder = "Optional: paste any website URL to extract its colors, fonts & layout blueprint…";
    const bpMeta = make("div", "rebot-card-meta");
    bpMeta.hidden = true;
    const bpBtn = btn("Extract Blueprint", "button secondary btn-xs", async (b) => {
      const u = urlIn.value.trim();
      if (!u) return;
      b.disabled = true;
      try {
        const bp = await globalThis.RecodeVisualIntake?.extractUrlBlueprint?.(u, true);
        if (bp && bp.blueprint_prompt) {
          ideaIn.value = bp.blueprint_prompt;
          const colors = (bp.colors || []).slice(0, 5).join(" · ");
          bpMeta.textContent = `✓ Extracted "${bp.title}"${colors ? ` (${colors})` : ""}`;
          bpMeta.hidden = false;
        }
      } catch (e) {
        bpMeta.textContent = `Blueprint note: ${e.message}`;
        bpMeta.hidden = false;
      } finally { b.disabled = false; }
    });
    bpRow.append(urlIn, bpBtn);

    const row = make("div", "orb-form-row");
    const nameIn = make("input", "rebot-input");
    nameIn.placeholder = "App name (optional)";
    const tplSel = make("select", "rebot-input");
    for (const [v, t] of [
      ["interactive_web", "Interactive Web App (Live Preview)"],
      ["tool_dashboard", "Dashboard / Utility Tool"],
      ["landing_page", "Product Landing Page"],
    ]) {
      const o = make("option", null, t);
      o.value = v;
      tplSel.append(o);
    }
    row.append(nameIn, tplSel);

    const err = make("div", "rebot-card-meta");
    err.style.color = "var(--coral)";
    err.hidden = true;
    const submitB = btn("Create & Open Live Preview →", "button primary", null);
    submitB.type = "submit";
    form.append(bpRow, bpMeta, ideaIn, row, err, submitB);

    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      err.hidden = true;
      submitB.disabled = true;
      try {
        const res = await api("POST", "/api/apps/create", {
          idea: ideaIn.value.trim(),
          name: nameIn.value.trim() || undefined,
          template: tplSel.value,
        });
        closeModal();
        globalThis.recodeProjectSwitched?.();
        runtimeErrors = [];
        renderRuntimeState();
        const wsLabel = document.getElementById("workspace-name");
        if (wsLabel && res.project_name) wsLabel.textContent = res.project_name;
        globalThis.RecodeRebotHome?.close?.();
        document.getElementById("nav-session")?.click();
        openLivePreviewDock(res.preview_url || "/app-preview/");

        const promptBox = document.getElementById("prompt");
        const composer = document.getElementById("composer");
        if (promptBox && composer && res.kickoff_prompt) {
          // What was not sent in the chats of the other project stays in the box.
          const unsent = promptBox.value;
          const write = (...parts) => {
            promptBox.value = parts.filter(Boolean).join("\n\n");
            promptBox.dispatchEvent(new Event("input", { bubbles: true }));
          };
          write(res.kickoff_prompt);
          const busy = !document.getElementById("send-later")?.hidden || document.getElementById("send")?.disabled;
          if (!busy) {
            composer.requestSubmit();
            write(promptBox.value, unsent);
          } else {
            write(res.kickoff_prompt, unsent);
            promptBox.focus();
          }
        }
      } catch (e) {
        err.textContent = e.message;
        err.hidden = false;
      } finally {
        submitB.disabled = false;
      }
    });

    card.append(head, form);
    wrap.append(card);
    wrap.addEventListener("click", (ev) => { if (ev.target === wrap) closeModal(); });
    document.body.append(wrap);
    modalEl = wrap;
    ideaIn.focus();
  }

  // Points the frame at `url` on the preview origin (ui/preview-origin.js), with a fresh copy of
  // a served page. When the address cannot be loaded, the reason is shown in place of the frame.
  function loadPreviewFrame(url) {
    if (!previewFrame) return;
    const builtHere = /^(blob|data):/i.test(url);
    const fresh = builtHere ? url : `${url}${url.includes("?") ? "&" : "?"}t=${Date.now()}`;
    const target = globalThis.RecodePreviewOrigin.frameTarget(fresh, location, { hasSession: Boolean(token()) });
    previewFrame.hidden = Boolean(target.error);
    previewNote.hidden = !target.error;
    previewNote.textContent = target.error || "";
    if (target.error) return;
    previewFrame.setAttribute("sandbox", target.sandbox);
    previewFrame.src = target.src;
  }

  function setPreviewUrl(url) {
    activePreviewUrl = url || "/app-preview/";
    if (devSourceSel && Array.from(devSourceSel.options).some((o) => o.value === activePreviewUrl)) {
      devSourceSel.value = activePreviewUrl;
    }
    loadPreviewFrame(activePreviewUrl);
  }

  async function refreshDevServers(opts = {}) {
    if (!devSourceSel || globalThis.RecodeBrowserOS?.isStandalone?.()) return;
    try {
      const info = await api("GET", "/api/dev-servers");
      const servers = Array.isArray(info.servers) ? info.servers : [];
      devSourceSel.replaceChildren();
      const staticOpt = make("option", null, "App Preview");
      staticOpt.value = "/app-preview/";
      devSourceSel.append(staticOpt);

      const seenUrls = new Set(["/app-preview/"]);
      for (const srv of servers) {
        if (!srv?.proxy_url || seenUrls.has(srv.proxy_url)) continue;
        seenUrls.add(srv.proxy_url);
        const opt = make("option", null, srv.hint || `Localhost (:${srv.port})`);
        opt.value = srv.proxy_url;
        devSourceSel.append(opt);
      }
      for (const port of customPorts) {
        const proxyUrl = `/dev-proxy/${port}/`;
        if (seenUrls.has(proxyUrl)) continue;
        seenUrls.add(proxyUrl);
        const opt = make("option", null, `Localhost (:${port})`);
        opt.value = proxyUrl;
        devSourceSel.append(opt);
      }
      const customOpt = make("option", null, "Attach :port...");
      customOpt.value = "__custom__";
      devSourceSel.append(customOpt);

      if (devServerBtn) {
        const running = Boolean(info.managed_running);
        const canStart = Boolean(info.can_start_dev);
        devServerBtn.hidden = !(running || canStart);
        devServerBtn.dataset.running = running ? "1" : "0";
        if (running) {
          setIco(devServerBtn, "close", "Stop Dev", 12);
          devServerBtn.title = `Stop ${info.managed_command || "dev server"}`;
        } else {
          setIco(devServerBtn, "bolt", "Start Dev", 12);
          devServerBtn.title = `Start ${info.dev_command || "dev server"} and attach Live Preview`;
        }
      }

      if (serverLogsBtn) {
        const errLogs = Number(info.error_log_count || 0);
        const totalLogs = Number(info.log_count || 0);
        serverLogsBtn.hidden = !(Boolean(info.managed_running) || totalLogs > 0);
        serverLogsBtn.classList.toggle("rc-rt-pill", errLogs > 0);
        setIco(
          serverLogsBtn,
          errLogs > 0 ? "alert" : "terminal",
          errLogs > 0 ? `Logs (${errLogs})` : "Logs",
          12,
        );
      }

      if (
        servers.length > 0 &&
        (opts.forceAttachFirst ||
          (opts.autoAttachIfDefault &&
            activePreviewUrl === "/app-preview/" &&
            (info.can_start_dev || !info.has_static_index)))
      ) {
        setPreviewUrl(servers[0].proxy_url);
      } else if (seenUrls.has(activePreviewUrl)) {
        devSourceSel.value = activePreviewUrl;
      }
    } catch {}
  }

  async function toggleManagedDevServer(b) {
    if (!b) return;
    b.disabled = true;
    try {
      if (b.dataset.running === "1") {
        await api("POST", "/api/dev-servers/stop", {});
        await refreshDevServers({ autoAttachIfDefault: false });
      } else {
        setIco(b, "refresh", "Starting...", 12);
        const res = await api("POST", "/api/dev-servers/start", {});
        const first = Array.isArray(res?.servers) && res.servers[0]?.proxy_url;
        await refreshDevServers({ forceAttachFirst: Boolean(first) });
      }
    } catch {} finally {
      b.disabled = false;
    }
  }

  function openLivePreviewDock(url = "/app-preview/") {
    const views = document.getElementById("workspace-views");
    if (!views) return;
    views.classList.add("has-live-app-dock");

    if (!splitDock) {
      splitDock = make("aside", "app-live-dock");
      splitDock.id = "app-live-dock";

      const bar = make("div", "app-live-bar");
      const leftBar = make("div", "app-live-left");
      const controls = make("div", "app-live-right");

      const reloadBtn = icoOnlyBtn("refresh", "Reload preview", "button quiet btn-xs rc-preview-icon-btn", () => reloadPreview());

      const builderAddrPill = make("span", "app-live-url-pill");
      setIco(builderAddrPill, "globe", "Live Preview", 12);

      devSourceSel = make("select", "rebot-input rc-dev-source-sel");
      devSourceSel.id = "app-dev-source-sel";
      devSourceSel.title = "Switch preview between /app-preview/ and live localhost dev servers (/dev-proxy/{port}/)";
      const initOpt = make("option", null, "App Preview");
      initOpt.value = "/app-preview/";
      devSourceSel.append(initOpt);
      devSourceSel.addEventListener("change", () => {
        if (devSourceSel.value === "__custom__") {
          const raw = globalThis.prompt?.("Attach localhost dev-server port (1024-65535):", "5173");
          const port = Number.parseInt(String(raw || "").trim(), 10);
          if (Number.isInteger(port) && port >= 1024 && port <= 65535) {
            if (!customPorts.includes(port)) customPorts.push(port);
            const targetUrl = `/dev-proxy/${port}/`;
            setPreviewUrl(targetUrl);
            void refreshDevServers({ autoAttachIfDefault: false });
          } else {
            devSourceSel.value = activePreviewUrl;
          }
          return;
        }
        setPreviewUrl(devSourceSel.value);
      });

      devServerBtn = icoBtn("bolt", "Start Dev", "button secondary btn-xs", (b) => {
        void toggleManagedDevServer(b);
      }, "Start or stop workspace package.json dev server");
      devServerBtn.id = "app-dev-server-btn";
      devServerBtn.hidden = true;

      runtimeBadgeBtn = icoBtn("alert", "0 Errors", "button secondary btn-xs rc-rt-pill", () => {
        if (runtimeDrawerEl) runtimeDrawerEl.hidden = !runtimeDrawerEl.hidden;
      }, "Inspect live JS, console.error, and network errors captured in the preview");
      runtimeBadgeBtn.hidden = true;

      serverLogsBtn = icoBtn("terminal", "Logs", "button quiet btn-xs", async () => {
        if (!serverLogsDrawerEl) return;
        serverLogsDrawerEl.hidden = !serverLogsDrawerEl.hidden;
        if (!serverLogsDrawerEl.hidden) await refreshServerLogsDrawer();
      }, "Inspect live redacted stdout/stderr logs from the managed dev server");
      serverLogsBtn.id = "app-server-logs-btn";
      serverLogsBtn.hidden = true;

      const devSourceHost = make("span", "rc-dev-only-ctrl rc-dev-source-host");
      devSourceHost.append(devSourceSel);

      leftBar.append(reloadBtn, builderAddrPill, devSourceHost, devServerBtn, runtimeBadgeBtn, serverLogsBtn);

      const tapBtn = icoBtn("target", "Edit", "button quiet btn-xs", (b) => {
        tapMode = !tapMode;
        b.classList.toggle("is-open", tapMode);
        previewFrame?.contentWindow?.postMessage({ type: "recode-tap-mode", enabled: tapMode }, "*");
      }, "Click any element in your live app to describe a change in Chat");
      tapBtn.id = "app-tap-edit-btn";

      const dataBtn = icoBtn("database", "Data", "button quiet btn-xs", async () => {
        if (!dataDrawerEl) return;
        dataDrawerEl.hidden = !dataDrawerEl.hidden;
        if (!dataDrawerEl.hidden) await refreshDataDrawer();
      }, "View live customer submissions, orders, or bookings and export CSV backups");
      dataBtn.id = "app-records-csv-btn";

      const sizeBtn = icoOnlyBtn("phone", "Toggle mobile vs desktop preview width", "button quiet btn-xs rc-preview-icon-btn", (b) => {
        mobileViewport = !mobileViewport;
        splitDock.classList.toggle("is-mobile-frame", mobileViewport);
        b.replaceChildren();
        if (typeof globalThis.rcIcon === "function") {
          b.append(globalThis.rcIcon(mobileViewport ? "desktop" : "phone", 13));
        }
      });

      const pinBtn = icoOnlyBtn("pin", "Pin current working UI landmarks & 0-error invariant", "button quiet btn-xs rc-preview-icon-btn rc-dev-only-ctrl", async (b) => {
        b.disabled = true;
        try {
          await globalThis.RecodePins?.pinCurrentState?.();
        } catch {
          globalThis.RecodePins?.openModal?.();
        } finally { b.disabled = false; }
      });

      const annotBtn = icoOnlyBtn("camera", "Snap & draw arrows/boxes over the UI", "button quiet btn-xs rc-preview-icon-btn rc-dev-only-ctrl", () => {
        globalThis.RecodeVisualIntake?.openAnnotator?.("");
      });

      const criticBtn = icoOnlyBtn("eye", "Capture a headless screenshot + DOM & runtime error check", "button quiet btn-xs rc-preview-icon-btn rc-dev-only-ctrl", async (b) => {
        b.disabled = true;
        try {
          const audit = await api("POST", "/api/visual/audit", {
            viewport: mobileViewport ? "mobile" : "desktop",
          });
          globalThis.RecodeWorkReceipt?.appendVisualAuditEntry?.(audit);
        } catch {} finally { b.disabled = false; }
      });

      const shipBtn = icoBtn("ship", "Publish", "button primary btn-xs", () => {
        globalThis.RecodeShip?.openModal?.("app");
      }, "Publish this live app to a shareable URL or ship a GitHub PR");

      const closeBtn = icoOnlyBtn("close", "Close live preview", "button quiet btn-xs rc-preview-icon-btn", () => closeLivePreviewDock());

      controls.append(tapBtn, dataBtn, sizeBtn, pinBtn, annotBtn, criticBtn, shipBtn, closeBtn);
      bar.append(leftBar, controls);

      runtimeDrawerEl = make("div", "rc-rt-drawer");
      runtimeDrawerEl.hidden = true;

      serverLogsDrawerEl = make("div", "rc-rt-drawer rc-dev-logs-drawer");
      serverLogsDrawerEl.hidden = true;

      dataDrawerEl = make("div", "rc-db-drawer");
      dataDrawerEl.hidden = true;

      const stage = make("div", "app-live-stage");
      previewFrame = make("iframe", "app-live-iframe");
      previewFrame.title = "Live App Preview";
      previewFrame.setAttribute("sandbox", "");
      previewNote = make("p", "app-live-note");
      previewNote.hidden = true;
      stage.append(previewFrame, previewNote);

      splitDock.append(bar, runtimeDrawerEl, serverLogsDrawerEl, dataDrawerEl, stage);
      views.append(splitDock);
    }

    splitDock.hidden = false;
    setPreviewUrl(url);
    void refreshDevServers({ autoAttachIfDefault: url === "/app-preview/" });
    void syncStoredTelemetry();
  }

  async function refreshServerLogsDrawer() {
    if (!serverLogsDrawerEl) return;
    serverLogsDrawerEl.replaceChildren(make("span", "rebot-card-meta", "Loading server logs..."));
    try {
      const data = await api("GET", "/api/dev-servers/logs");
      const lines = Array.isArray(data.lines) ? data.lines : [];
      serverLogsDrawerEl.replaceChildren();
      const head = make("div", "rc-rt-drawer-head");
      const ttl = make("strong", null);
      setIco(ttl, "terminal", `Dev Server Logs (${lines.length})`, 14);
      const btns = make("div", "ft-nav-btns");

      const errLines = lines.filter((l) => l.is_error);
      if (errLines.length > 0) {
        btns.append(
          icoBtn("bolt", "Fix Server Error in Chat", "button primary btn-xs", () => {
            const tail = lines.slice(-24).map((l) => `[${l.stream}] ${l.line}`).join("\n");
            const promptBox = document.getElementById("prompt");
            const composer = document.getElementById("composer");
            if (!promptBox) return;
            promptBox.value = `Fix the following backend / dev-server error from the live server logs and verify it builds and responds cleanly:\n\n\`\`\`text\n${tail}\n\`\`\``;
            promptBox.dispatchEvent(new Event("input", { bubbles: true }));
            const busy = !document.getElementById("send-later")?.hidden || document.getElementById("send")?.disabled;
            if (composer && !busy) composer.requestSubmit();
            else promptBox.focus();
          }),
        );
      }
      btns.append(
        icoBtn("refresh", "Refresh", "button quiet btn-xs", () => refreshServerLogsDrawer()),
        btn("Clear", "button quiet btn-xs", async () => {
          await api("DELETE", "/api/dev-servers/logs");
          await refreshServerLogsDrawer();
          await refreshDevServers({ autoAttachIfDefault: false });
        }),
      );
      head.append(ttl, btns);
      serverLogsDrawerEl.append(head);

      if (lines.length === 0) {
        serverLogsDrawerEl.append(make("div", "rebot-card-meta", "No stdout/stderr output captured yet."));
        return;
      }
      const pre = make("div", "rc-dev-logs-list");
      for (const item of lines.slice(-60)) {
        const row = make(
          "div",
          item.is_error ? "rc-dev-log-line is-error" : "rc-dev-log-line",
          `[${item.stream}] ${item.line}`,
        );
        pre.append(row);
      }
      serverLogsDrawerEl.append(pre);
    } catch (e) {
      serverLogsDrawerEl.replaceChildren(make("span", "rebot-card-meta", e.message));
    }
  }

  function loadBrowserPortableDb() {
    const active = globalThis.RecodeBusinessStarters?.getCurrentBundle?.();
    const slug = active?.slug || "starter";
    try {
      const raw = localStorage.getItem(`recode_portable_db_${slug}`);
      if (raw) {
        const parsed = JSON.parse(raw);
        if (parsed && typeof parsed === "object") return { slug, ...parsed };
      }
    } catch {}
    return {
      slug,
      kv: active?.seed?.kv || {},
      collections: active?.seed?.collections || {},
    };
  }

  async function refreshDataDrawer() {
    if (!dataDrawerEl) return;
    dataDrawerEl.replaceChildren(make("span", "rebot-card-meta", "Loading business records…"));
    try {
      let db = null;
      if (globalThis.RecodeBrowserOS?.isStandalone?.()) {
        db = loadBrowserPortableDb();
      } else {
        db = await api("GET", "/api/app-db/export");
      }
      dataDrawerEl.replaceChildren();
      const head = make("div", "rc-rt-drawer-head");
      const dbTitle = make("strong", null);
      setIco(
        dbTitle,
        "database",
        `App Records (${db.slug})`,
        14,
      );
      const barBtns = make("div", "ft-nav-btns");
      barBtns.append(icoBtn("refresh", "Refresh", "button quiet btn-xs", () => refreshDataDrawer()));
      head.append(dbTitle, barBtns);
      dataDrawerEl.append(head);

      const colsObj = db.collections && typeof db.collections === "object" ? db.collections : {};
      const colEntries = Array.isArray(colsObj)
        ? colsObj.map((c) => [c.name, c.sample || []])
        : Object.entries(colsObj);
      const kvKeys = Object.keys(db.kv || {});
      if (colEntries.length === 0 && kvKeys.length === 0) {
        dataDrawerEl.append(
          make(
            "div",
            "rebot-card-meta",
            "No records yet — entries added in your preview or live published site appear here for 1-click CSV export.",
          ),
        );
        return;
      }
      for (const [colName, rows] of colEntries) {
        const list = Array.isArray(rows) ? rows : [];
        const line = make("div", "rc-db-col-row");
        const csvBtn = icoBtn("copy", "Export CSV", "button primary btn-xs", () => {
          globalThis.RecodeBusinessStarters?.downloadCsv?.(
            `${db.slug}-${colName}.csv`,
            list,
          );
        });
        line.append(
          make("strong", null, `${colName} (${list.length} record${list.length === 1 ? "" : "s"})`),
          make("code", "rc-rt-msg", JSON.stringify(list.slice(-2))),
          csvBtn,
        );
        dataDrawerEl.append(line);
      }
      if (kvKeys.length > 0) {
        dataDrawerEl.append(make("code", "rc-rt-msg", `Settings KV: ${JSON.stringify(db.kv)}`));
      }
    } catch (e) {
      dataDrawerEl.replaceChildren(make("span", "rebot-card-meta", e.message));
    }
  }

  function reloadPreview() {
    if (!previewFrame || !splitDock || splitDock.hidden) return;
    runtimeErrors = [];
    renderRuntimeState();
    void api("DELETE", "/api/runtime/telemetry").catch(() => {});
    if (globalThis.RecodeBrowserOS?.isStandalone?.()) {
      void api("GET", "/api/apps/preview").then((r) => { if (r?.preview_url) loadPreviewFrame(r.preview_url); }).catch(() => {});
      return;
    }
    loadPreviewFrame((activePreviewUrl || "/app-preview/").split("?")[0]);
    void refreshDevServers({ autoAttachIfDefault: false });
  }

  function closeLivePreviewDock() {
    document.getElementById("workspace-views")?.classList.remove("has-live-app-dock");
    if (splitDock) splitDock.hidden = true;
    tapMode = false;
  }

  function listenPreviewMessages() {
    window.addEventListener("message", (ev) => {
      if (!ev.data || typeof ev.data !== "object") return;
      if (!globalThis.RecodePreviewOrigin.isFromFrame(ev, previewFrame)) return;
      if (ev.data.type === "recode-runtime-error" && ev.data.entry) {
        const entry = ev.data.entry;
        const prev = runtimeErrors[runtimeErrors.length - 1];
        if (!prev || prev.message !== entry.message || prev.kind !== entry.kind) {
          runtimeErrors.push(entry);
          if (runtimeErrors.length > 40) runtimeErrors.shift();
          renderRuntimeState();
        }
        return;
      }
      if (ev.data.type !== "recode-element-picked") return;
      tapMode = false;
      document.getElementById("app-tap-edit-btn")?.classList.remove("is-open");
      previewFrame?.contentWindow?.postMessage({ type: "recode-tap-mode", enabled: false }, "*");

      const selector = String(ev.data.selector || "element");
      const text = String(ev.data.text || "").trim();
      const promptBox = document.getElementById("prompt");
      if (promptBox) {
        const label = text ? `\`${selector}\` ("${text}")` : `\`${selector}\``;
        promptBox.value = `Update ${label}: `;
        promptBox.dispatchEvent(new Event("input", { bubbles: true }));
        promptBox.focus();
      }
    });
  }

  // After a turn that wrote a web page, the latest-turn bar offers to open it beside the chat.
  function offerPreview(target) {
    const offer = document.getElementById("receipt-preview");
    if (!offer) return;
    offer.hidden = !target;
    if (!target) return;
    offer.dataset.target = target;
    if (offer.dataset.bound) return;
    offer.dataset.bound = "1";
    offer.addEventListener("click", (event) => {
      // The button sits in the bar's <summary>: a plain click would also fold the details open.
      event.preventDefault();
      event.stopPropagation();
      globalThis.RecodeAppCreator.openPreview(offer.dataset.target);
    });
  }

  function mountTopbarPreviewButton() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("app-new-trigger")) return;
    const newB = icoBtn("new-app", "New App", "button quiet theme-trigger", () => openNewAppModal(), "Create a new app from an idea with live Split Preview");
    newB.id = "app-new-trigger";
    actions.insertBefore(newB, actions.firstChild);
  }

  function boot() {
    mountTopbarPreviewButton();
    listenPreviewMessages();
    globalThis.RecodeAppCreator = {
      openNewApp: openNewAppModal,
      openPreview: openLivePreviewDock,
      offerPreview,
      reloadPreview,
      closePreview: closeLivePreviewDock,
      getRuntimeErrors: () => runtimeErrors.slice(),
    };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();
