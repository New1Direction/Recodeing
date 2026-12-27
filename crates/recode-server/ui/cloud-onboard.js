"use strict";
// 1-click "+ Add Project" (GitHub clone / local attach) and "Phone Push Alerts" (ntfy / Discord /
// Slack + Test Ping) panels & sheets for Rebot Home. Pure DOM nodes only.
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
    if (!res.ok) throw new Error(data.error || data.message || `Request failed (${res.status})`);
    return data;
  }

  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function btn(label, cls, onClick, ariaLabel) {
    const el = make("button", cls || "button quiet", label);
    el.type = "button";
    if (ariaLabel) el.setAttribute("aria-label", ariaLabel);
    if (onClick) el.addEventListener("click", () => onClick(el));
    return el;
  }

  function inputEl(placeholder, opts = {}) {
    const el = make("input", "rebot-input");
    el.type = opts.type || "text";
    el.placeholder = placeholder;
    if (opts.value) el.value = opts.value;
    if (opts.required) el.required = true;
    el.setAttribute("aria-label", opts.label || placeholder);
    return el;
  }

  function selectEl(options, value, ariaLabel) {
    const sel = make("select", "rebot-input");
    sel.setAttribute("aria-label", ariaLabel);
    for (const [val, text] of options) {
      const opt = make("option", null, text);
      opt.value = val;
      if (val === value) opt.selected = true;
      sel.append(opt);
    }
    return sel;
  }

  function generatePrivateNtfyUrl() {
    const bytes = new Uint8Array(8);
    if (globalThis.crypto?.getRandomValues) {
      globalThis.crypto.getRandomValues(bytes);
    } else {
      for (let i = 0; i < bytes.length; i += 1) bytes[i] = Math.floor(Math.random() * 256);
    }
    const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
    return `https://ntfy.sh/recode-${hex}`;
  }

  function openSheet(title, content) {
    document.querySelector(".rebot-sheet")?.remove();
    const wrap = make("div", "rebot-sheet");
    const card = make("div", "rebot-sheet-card");
    const head = make("div", "rebot-sheet-head");
    const close = () => wrap.remove();
    const closeBtn = btn("✕", "button quiet", close, "Close");
    head.append(make("h3", null, title), closeBtn);
    card.append(head, content);
    wrap.append(card);
    wrap.addEventListener("click", (ev) => { if (ev.target === wrap) close(); });
    document.body.append(wrap);
    card.querySelector("input, select, button")?.focus?.();
    return close;
  }

  function formatShipMode(mode) {
    if (mode === "auto_deploy") return "Auto-Deploy";
    if (mode === "staged_promote") return "Staged → 1-Tap";
    return "PR";
  }

  // A project whose workers have no cap says so, instead of showing one that nobody set.
  function formatSpendCap(usd) {
    if (usd === null || usd === undefined) return "No spend cap";
    const { text, micro } = globalThis.RecodeDollars;
    return `${text(micro(usd), "exact").replace(/\.00$/, "")} cap`;
  }

  function openAddProjectModal(projectsData, onRefresh) {
    const form = make("form", "rebot-form");
    const repoIn = inputEl("owner/repo or https://github.com/you/app", {
      required: true,
      label: "GitHub repository or local folder path",
    });
    const nameIn = inputEl("Display name (optional — defaults to repo name)", {
      label: "Project display name",
    });
    const capSel = selectEl(
      [
        ["2", "$2.00 hard spend cap / task"],
        ["5", "$5.00 hard spend cap / task (Recommended)"],
        ["10", "$10.00 hard spend cap / task"],
        ["25", "$25.00 hard spend cap / task"],
      ],
      "5",
      "Hard spend cap per task",
    );
    const modeSel = selectEl(
      [
        ["pr_only", "Ship via Pull Request (Safe default)"],
        ["staged_promote", "Staged Preview → 1-Tap Promote"],
        ["auto_deploy", "Auto-Deploy after checks pass"],
      ],
      "pr_only",
      "Delivery mode",
    );

    const ghNote = make(
      "div",
      "rebot-card-meta",
      projectsData?.gh_authenticated
        ? `GitHub CLI signed in${projectsData.gh_user ? ` as ${projectsData.gh_user}` : ""} — both public and private repos clone in 1 tap.`
        : "Public GitHub repos clone immediately. For private repos, run `gh auth login` once on your box.",
    );
    const err = make("div", "rebot-card-meta");
    err.style.color = "var(--coral)";
    err.hidden = true;
    const submit = btn("Clone & Add Project", "button primary", null, "Clone and add project");
    submit.type = "submit";

    let closeFn = () => {};
    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      err.hidden = true;
      submit.disabled = true;
      submit.setAttribute("aria-busy", "true");
      submit.textContent = "Cloning & setting up…";
      try {
        const res = await api("POST", "/api/bots/cloud/projects", {
          repo: repoIn.value.trim(),
          name: nameIn.value.trim() || undefined,
          spend_cap_usd: Number(capSel.value),
          delivery_mode: modeSel.value,
          switch_active: true,
        });
        closeFn();
        const projName = res?.project?.name || nameIn.value.trim() || repoIn.value.trim();
        const wsName = document.getElementById("workspace-name");
        if (wsName) wsName.textContent = projName;
        globalThis.RecodeAgentReady?.showOutcome?.("Project added & active", projName);
        await onRefresh?.();
      } catch (e) {
        err.textContent = e.message;
        err.hidden = false;
      } finally {
        submit.disabled = false;
        submit.removeAttribute("aria-busy");
        submit.textContent = "Clone & Add Project";
      }
    });

    form.append(repoIn, nameIn, capSel, modeSel, ghNote, err, submit);
    closeFn = openSheet("Add Project", form);
  }

  function openPhoneAlertsModal(alertsData, onRefresh) {
    const form = make("form", "rebot-form");
    const fmtSel = selectEl(
      [
        ["ntfy", "iPhone / Android Push (ntfy — free, works on lock screen)"],
        ["discord", "Discord Webhook"],
        ["slack", "Slack Webhook"],
        ["generic_json", "Generic JSON Webhook"],
      ],
      alertsData?.format || "ntfy",
      "Notification channel",
    );

    const urlPlaceholder = alertsData?.masked_url
      ? `Saved: ${alertsData.masked_url} (leave blank to keep)`
      : "https://ntfy.sh/recode-your-private-topic";
    const urlIn = inputEl(urlPlaceholder, {
      label: "Push alert topic or webhook URL",
    });

    const genBtn = btn("Generate Private ntfy Topic", "button quiet", () => {
      const topicUrl = generatePrivateNtfyUrl();
      urlIn.value = topicUrl;
      fmtSel.value = "ntfy";
      updateHint();
      globalThis.RecodeAgentReady?.showOutcome?.(
        "Generated private topic",
        "Subscribe to this topic in the free ntfy app, then tap Save Alerts.",
      );
    }, "Generate a random private ntfy topic URL");

    const tokenIn = inputEl(
      alertsData?.has_token ? "Bearer token saved (leave blank to keep)" : "Optional Bearer token (self-hosted ntfy)",
      { type: "password", label: "Optional webhook bearer token" },
    );

    const defaultDash =
      alertsData?.dashboard_url ||
      (location.protocol === "https:" ? location.origin : "");
    const dashIn = inputEl("Click-through link (optional, e.g. https://box.tail.ts.net)", {
      value: defaultDash,
      label: "Dashboard link opened when tapping an alert",
    });

    const hint = make("div", "rebot-card-meta");
    function updateHint() {
      const f = fmtSel.value;
      genBtn.hidden = f !== "ntfy";
      if (f === "ntfy") {
        const topic = urlIn.value.trim().split("/").pop();
        hint.textContent = topic && urlIn.value.includes("ntfy.sh/")
          ? `Install the free ntfy app on iPhone/Android, tap "+", and subscribe to: ${topic}`
          : "Install the free ntfy app on iPhone/Android, generate a private topic above, save, and tap Send Test Ping.";
      } else if (f === "discord") {
        hint.textContent = "Discord: Server Settings → Integrations → Webhooks → Copy Webhook URL.";
      } else if (f === "slack") {
        hint.textContent = "Slack: Incoming Webhooks → copy your https://hooks.slack.com/services/... URL.";
      } else {
        hint.textContent = "Sends JSON POST payloads with title, body, event_kind, and dashboard url.";
      }
    }
    fmtSel.addEventListener("change", updateHint);
    urlIn.addEventListener("input", updateHint);
    updateHint();

    const statusMsg = make("div", "rebot-card-meta");
    statusMsg.hidden = true;

    const actions = make("div", "rebot-card-actions");
    const saveBtn = btn("Save Alerts", "button primary", null, "Save phone alert settings");
    saveBtn.type = "submit";
    const testBtn = btn("Send Test Ping", "button quiet", async (b) => {
      statusMsg.hidden = true;
      b.disabled = true;
      b.setAttribute("aria-busy", "true");
      try {
        const res = await api("POST", "/api/bots/cloud/alerts/test", {
          format: fmtSel.value,
          dashboard_url: dashIn.value.trim() || undefined,
        });
        statusMsg.style.color = "var(--mint)";
        statusMsg.textContent = res.message || "Test alert sent!";
        statusMsg.hidden = false;
        globalThis.RecodeAgentReady?.showOutcome?.("Test alert sent", res.message || "Check your phone!");
      } catch (e) {
        statusMsg.style.color = "var(--coral)";
        statusMsg.textContent = e.message;
        statusMsg.hidden = false;
      } finally {
        b.disabled = false;
        b.removeAttribute("aria-busy");
      }
    }, "Send a test push notification to your phone now");
    actions.append(saveBtn, testBtn);

    let closeFn = () => {};
    if (alertsData?.configured) {
      actions.append(btn("Turn Off", "button quiet", async (b) => {
        b.disabled = true;
        b.setAttribute("aria-busy", "true");
        try {
          await api("POST", "/api/bots/cloud/alerts", { disable: true });
          closeFn();
          globalThis.RecodeAgentReady?.showOutcome?.("Phone alerts turned off");
          await onRefresh?.();
        } finally {
          b.disabled = false;
          b.removeAttribute("aria-busy");
        }
      }, "Disable phone push alerts"));
    }

    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      statusMsg.hidden = true;
      saveBtn.disabled = true;
      saveBtn.setAttribute("aria-busy", "true");
      try {
        const res = await api("POST", "/api/bots/cloud/alerts", {
          format: fmtSel.value,
          url: urlIn.value.trim() || undefined,
          token: tokenIn.value.trim() || undefined,
          dashboard_url: dashIn.value.trim() || undefined,
        });
        statusMsg.style.color = "var(--mint)";
        statusMsg.textContent = `Saved (${res.masked_url || "configured"}). Tap "Send Test Ping" to confirm delivery.`;
        statusMsg.hidden = false;
        urlIn.value = "";
        urlIn.placeholder = res.masked_url ? `Saved: ${res.masked_url} (leave blank to keep)` : urlIn.placeholder;
        globalThis.RecodeAgentReady?.showOutcome?.("Phone alerts saved", `${res.bots_wired || 1} project(s) connected.`);
        await onRefresh?.();
      } catch (e) {
        statusMsg.style.color = "var(--coral)";
        statusMsg.textContent = e.message;
        statusMsg.hidden = false;
      } finally {
        saveBtn.disabled = false;
        saveBtn.removeAttribute("aria-busy");
      }
    });

    form.append(fmtSel, urlIn, genBtn, tokenIn, dashIn, hint, statusMsg, actions);
    closeFn = openSheet("Phone Push Alerts", form);
  }

  function buildProjectsPanel(projectsData, onRefresh) {
    const sec = make("section", "rebot-panel");
    sec.id = "rebot-sec-projects";
    const head = make("div", "rebot-panel-head");
    const addBtn = btn(
      "+ Add Project",
      "button quiet",
      () => openAddProjectModal(projectsData, onRefresh),
      "Add a new project or clone GitHub repository",
    );
    head.append(make("h2", null, "Projects"), addBtn);
    const list = make("div", "rebot-list");
    const projects = Array.isArray(projectsData?.projects) ? projectsData.projects : [];
    for (const p of projects) {
      const card = make("div", "rebot-card");
      const top = make("div", "rebot-card-top");
      const pill = make("span", `bots-pill tone-${p.active ? "ok" : "run"}`, p.active ? "Active" : "Ready");
      top.append(make("strong", "rebot-card-title", p.name), pill);
      card.append(top);
      const meta = `${formatSpendCap(p.spend_cap_usd)} · ${formatShipMode(p.delivery_mode)}${p.alerts_enabled ? " · Alerts on" : ""}`;
      card.append(make("div", "rebot-card-meta", meta));
      if (!p.active) {
        const acts = make("div", "rebot-card-actions");
        acts.append(btn("Switch Here", "button quiet", async (b) => {
          b.disabled = true;
          b.setAttribute("aria-busy", "true");
          try {
            await api("POST", `/api/bots/cloud/projects/${encodeURIComponent(p.bot_id)}/activate`, {});
            const wsName = document.getElementById("workspace-name");
            if (wsName) wsName.textContent = p.name;
            globalThis.recodeProjectSwitched?.();
            globalThis.RecodeAgentReady?.showOutcome?.("Switched project", p.name);
            await onRefresh?.();
          } finally {
            b.disabled = false;
            b.removeAttribute("aria-busy");
          }
        }, `Switch active workspace to ${p.name}`));
        card.append(acts);
      }
      list.append(card);
    }
    if (!projects.length) {
      list.append(make(
        "div",
        "rebot-empty",
        "Add any GitHub repo in one tap. It is cloned, given a spend cap, and ready to build from your phone.",
      ));
    }
    sec.append(head, list);
    return sec;
  }

  function buildAlertsChip(alertsData, onRefresh) {
    const on = Boolean(alertsData?.configured);
    return btn(
      on ? "Alerts: On" : "Phone Alerts",
      `rebot-chip-btn${on ? " is-clear-on" : ""}`,
      () => openPhoneAlertsModal(alertsData, onRefresh),
      on ? "Configure Phone Push Alerts (currently on)" : "Set up Phone Push Alerts",
    );
  }

  globalThis.RecodeCloudOnboard = {
    generatePrivateNtfyUrl,
    formatShipMode,
    formatSpendCap,
    buildProjectsPanel,
    buildAlertsChip,
    openAddProject: async (onRefresh) => {
      const data = await api("GET", "/api/bots/cloud/projects").catch(() => null);
      openAddProjectModal(data, onRefresh || globalThis.RecodeRebotHome?.refresh);
    },
    openPhoneAlerts: async (onRefresh) => {
      const data = await api("GET", "/api/bots/cloud/alerts").catch(() => null);
      openPhoneAlertsModal(data, onRefresh || globalThis.RecodeRebotHome?.refresh);
    },
    sendTestPing: async () => {
      const res = await api("POST", "/api/bots/cloud/alerts/test", {});
      globalThis.RecodeAgentReady?.showOutcome?.("Test alert sent", res.message || "Check your phone!");
      return res;
    },
  };
})();
