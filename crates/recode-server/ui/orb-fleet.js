"use strict";
// The Remote agents modal, its topbar pill, and the per-thread GitHub/Linear/Webhook
// trigger manager. Pure DOM construction only.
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

  const capText = (usd) => {
    const { text, micro } = globalThis.RecodeDollars;
    return text(micro(usd), "exact");
  };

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

  function field(placeholder, opts = {}) {
    const el = make(opts.textarea ? "textarea" : "input", "rebot-input");
    if (!opts.textarea) el.type = opts.type || "text";
    if (opts.rows) el.rows = opts.rows;
    if (opts.value) el.value = opts.value;
    if (opts.required) el.required = true;
    el.placeholder = placeholder;
    el.setAttribute("aria-label", opts.label || placeholder);
    return el;
  }

  function selectEl(options, val, label) {
    const s = make("select", "rebot-input");
    s.setAttribute("aria-label", label);
    for (const [v, text] of options) {
      const o = make("option", null, text);
      o.value = v;
      if (v === val) o.selected = true;
      s.append(o);
    }
    return s;
  }

  let modalEl = null;
  let activeTab = "orbs"; // "orbs" | "triggers" | "connect"

  function closeModal() {
    if (modalEl) { modalEl.remove(); modalEl = null; }
  }

  async function refreshTopbarBadge() {
    const badge = document.getElementById("orb-fleet-badge");
    if (!badge) return;
    try {
      const st = await api("GET", "/api/orbs/status");
      const n = Number(st.active_count || 0);
      badge.hidden = n === 0;
      badge.textContent = String(n);
    } catch {}
  }

  async function openFleetModal(prefillPrompt = "", tab = "orbs") {
    activeTab = tab;
    closeModal();
    const wrap = make("div", "rebot-sheet");
    const card = make("div", "rebot-sheet-card orb-modal-card");
    const head = make("div", "rebot-sheet-head");
    const hTitle = make("h3", null, "Remote agents & triggers");
    if (typeof globalThis.rcSetIconText === "function") {
      globalThis.rcSetIconText(hTitle, "cloud", "Remote agents & triggers", 16);
    }
    head.append(
      hTitle,
      btn("Close", "button quiet btn-xs", closeModal, "Close"),
    );

    const tabs = make("div", "rebot-mode-seg orb-tabs");
    const body = make("div", "orb-modal-body");

    const drawTabs = () => {
      tabs.replaceChildren();
      for (const [id, label] of [
        ["orbs", "Agents"],
        ["triggers", "GitHub / Linear / Webhooks"],
        ["connect", "Zero-Setup Cloud Connect"],
      ]) {
        tabs.append(btn(label, `rebot-mode-opt${activeTab === id ? " is-active" : ""}`, () => {
          activeTab = id;
          drawTabs();
          void renderTab(body, prefillPrompt);
        }));
      }
    };

    drawTabs();
    card.append(head, tabs, body);
    wrap.append(card);
    wrap.addEventListener("click", (ev) => { if (ev.target === wrap) closeModal(); });
    document.body.append(wrap);
    modalEl = wrap;
    await renderTab(body, prefillPrompt);
  }

  async function renderTab(body, prefillPrompt) {
    body.replaceChildren(make("div", "rebot-empty", "Loading remote agents…"));
    try {
      const [statusRes, listRes] = await Promise.all([
        api("GET", "/api/orbs/status"),
        api("GET", "/api/orbs"),
      ]);
      body.replaceChildren();
      if (activeTab === "orbs") renderOrbsTab(body, statusRes, listRes, prefillPrompt);
      else if (activeTab === "triggers") renderTriggersTab(body, listRes);
      else renderConnectTab(body, statusRes);
    } catch (e) {
      body.replaceChildren(make("div", "rebot-empty", e.message));
    }
  }

  function renderOrbsTab(body, statusRes, listRes, prefillPrompt) {
    const drivers = statusRes.drivers || {};
    const pills = make("div", "orb-driver-strip");
    for (const [label, ok] of [
      ["Fly.io Ephemeral VM", drivers.fly?.ready],
      ["SSH Docker Host", drivers.ssh_docker?.ready],
      ["Hosted Fleet API", drivers.hosted_fleet?.ready],
      ["Local Worktree", true],
    ]) {
      pills.append(make("span", `orb-driver-pill${ok ? " is-ready" : ""}`, `${ok ? "●" : "○"} ${label}`));
    }
    body.append(pills);

    const form = make("form", "rebot-form orb-launch-form");
    const promptIn = field("Describe a self-contained task for a remote agent to run on its own isolated branch…", {
      textarea: true, rows: 3, required: true, value: prefillPrompt,
    });
    const row = make("div", "orb-form-row");
    const driverSel = selectEl([
      ["auto", "Auto-pick best cloud or local driver"],
      ["fly", "Fly.io Ephemeral Debian VM (close laptop)"],
      ["ssh_docker", "Remote SSH Docker Host (close laptop)"],
      ["hosted_fleet", "Hosted Fleet Endpoint (close laptop)"],
      ["local_orb", "Local Detached Worktree ($0 local)"],
    ], statusRes.config?.default_driver || "auto", "Remote agent execution driver");

    const capSel = selectEl([
      ["2", "$2.00 Spend Fuse"],
      ["5", "$5.00 Spend Fuse (Recommended)"],
      ["15", "$15.00 Spend Fuse"],
      ["50", "$50.00 Spend Fuse"],
    ], "5", "Hard Spend Fuse");

    const launchBtn = btn("Launch remote agent →", "button primary", null);
    launchBtn.type = "submit";
    row.append(driverSel, capSel, launchBtn);
    const err = make("div", "rebot-card-meta");
    err.style.color = "var(--coral)";
    err.hidden = true;
    form.append(promptIn, row, err);

    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      err.hidden = true;
      launchBtn.disabled = true;
      try {
        await api("POST", "/api/orbs/launch", {
          prompt: promptIn.value.trim(),
          driver: driverSel.value,
          spend_cap_usd: Number(capSel.value),
        });
        promptIn.value = "";
        await refreshTopbarBadge();
        await renderTab(body, "");
      } catch (e) {
        err.textContent = e.message;
        err.hidden = false;
      } finally {
        launchBtn.disabled = false;
      }
    });
    body.append(form);

    const orbs = Array.isArray(listRes.orbs) ? listRes.orbs : [];
    if (orbs.length === 0) {
      body.append(make("div", "rebot-empty", "No remote agents launched yet. Launch one above or attach a GitHub/Linear trigger."));
      return;
    }

    const list = make("div", "rebot-list");
    // One that may still spend is always here, however old it is: this is where it can be stopped.
    const mayRun = (o) => ["RUNNING", "PROVISIONING", "UNKNOWN"].includes(o.status);
    for (const o of orbs.filter((one, i) => i < 12 || mayRun(one))) {
      const card = make("article", "rebot-card");
      const top = make("div", "rebot-card-top");
      top.append(
        make("div", "rebot-card-title", o.title || o.id),
        make("span", "ft-chapter-pill", `${o.driver} · ${o.status}`),
      );
      const meta = make(
        "div",
        "rebot-card-meta",
        `Branch ${o.branch} · Cap ${capText(o.spend_cap_usd)} · ${o.close_laptop_safe ? "Safe to close laptop" : "Local worktree"}`,
      );
      const logBox = make("pre", "ft-lib-snippet");
      logBox.hidden = true;
      const acts = make("div", "rebot-card-actions");
      acts.append(
        btn("Logs", "button quiet btn-xs", async () => {
          if (!logBox.hidden) { logBox.hidden = true; return; }
          const res = await api("GET", `/api/orbs/${encodeURIComponent(o.id)}/logs`).catch((e) => ({ logs: e.message }));
          logBox.textContent = res.logs || "No output.";
          logBox.hidden = false;
        }),
        btn("Pull & Tour Branch", "button secondary btn-xs", async (b) => {
          b.disabled = true;
          try {
            const res = await api("POST", `/api/orbs/${encodeURIComponent(o.id)}/sync`, {});
            const tour = () => {
              closeModal();
              globalThis.RecodeFileTour?.open?.(res.tour_range || `HEAD..${o.branch}`);
            };
            if ((res.branch || o.branch) === o.branch && !res.other_branches?.length) { tour(); return; }
            // The work is not, or not only, on the branch this card names: the person has to read where.
            logBox.textContent = res.message;
            logBox.hidden = false;
            b.replaceWith(btn("Tour Branch", "button secondary btn-xs", tour));
          } catch (e) {
            logBox.textContent = e.message;
            logBox.hidden = false;
          } finally { b.disabled = false; }
        }, "Import the agent's commits into your local repo and open the 5-chapter File Tour"),
      );
      if (mayRun(o)) {
        acts.append(btn("Stop", "button secondary btn-xs", async () => {
          const res = await api("POST", `/api/orbs/${encodeURIComponent(o.id)}/stop`, {}).catch((e) => ({ message: e.message }));
          await refreshTopbarBadge();
          if (!res.message) { await renderTab(body, ""); return; }
          // It may still run, and spend: the person has to read this.
          logBox.textContent = res.message;
          logBox.hidden = false;
        }));
      }
      card.append(top, meta, acts, logBox);
      list.append(card);
    }
    body.append(list);
  }

  function renderTriggersTab(body, listRes) {
    body.append(make(
      "p",
      "rebot-card-meta",
      "Each matching GitHub issue, Linear ticket, or incoming webhook delivery starts its own remote agent on an isolated branch with a dedicated Spend Fuse.",
    ));
    const form = make("form", "rebot-form");
    const kindSel = selectEl([
      ["github_issues", "GitHub Issues (polls via `gh` CLI by label)"],
      ["linear_issues", "Linear Issues (by label or assignee)"],
      ["webhook", "Incoming Webhook URL (GitHub / Linear / CI)"],
    ], "github_issues", "Trigger source");
    const filterIn = field("Label or filter (e.g. recode or bug)", { value: "recode" });
    const addB = btn("+ Create remote agent trigger", "button primary", null);
    addB.type = "submit";
    form.append(kindSel, filterIn, addB);
    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      addB.disabled = true;
      try {
        await api("POST", "/api/orbs/triggers", {
          kind: kindSel.value,
          label_or_filter: filterIn.value.trim(),
        });
        await renderTab(body, "");
      } finally { addB.disabled = false; }
    });
    body.append(form);

    const triggers = Array.isArray(listRes.triggers) ? listRes.triggers : [];
    const list = make("div", "rebot-list");
    for (const t of triggers) {
      const card = make("article", "rebot-card");
      const top = make("div", "rebot-card-top");
      top.append(
        make("div", "rebot-card-title", `${t.kind} · ${t.label_or_filter || "any"}`),
        make("span", "ft-chapter-pill", `${capText(t.spend_cap_usd)}/agent`),
      );
      const whUrl = `${location.origin}/api/orbs/webhook/${t.webhook_token}`;
      const acts = make("div", "rebot-card-actions");
      if (t.kind !== "webhook") {
        acts.append(btn("Poll Now", "button secondary btn-xs", async (b) => {
          b.disabled = true;
          try {
            await api("POST", `/api/orbs/triggers/${encodeURIComponent(t.id)}/poll`, {});
            await renderTab(body, "");
          } finally { b.disabled = false; }
        }));
      }
      acts.append(
        btn("Copy Webhook URL", "button quiet btn-xs", async (b) => {
          try {
            await navigator.clipboard.writeText(whUrl);
            b.textContent = "Copied!";
            setTimeout(() => { b.textContent = "Copy Webhook URL"; }, 1400);
          } catch {}
        }),
        btn("Remove", "button quiet btn-xs", async () => {
          await api("DELETE", `/api/orbs/triggers/${encodeURIComponent(t.id)}`);
          await renderTab(body, "");
        }),
      );
      card.append(top, make("div", "rebot-card-meta", t.last_status || ""), acts);
      list.append(card);
    }
    body.append(list);
  }

  function renderConnectTab(body, statusRes) {
    const cfg = statusRes.config || {};
    const form = make("form", "rebot-form");
    const defSel = selectEl([
      ["auto", "Default driver: Auto-detect Cloud -> Local"],
      ["fly", "Default driver: Fly.io Ephemeral Cloud VMs"],
      ["ssh_docker", "Default driver: Remote SSH Docker Host"],
      ["hosted_fleet", "Default driver: Hosted Fleet Endpoint"],
      ["local_orb", "Default driver: Local Detached Worktree"],
    ], cfg.default_driver || "auto", "Default driver");
    const flyApp = field("Fly.io App Name for remote agents (e.g. my-recode-agents)", { value: cfg.fly_app || "" });
    const flyReg = field("Fly.io Region (e.g. iad, ord, lax, fra)", { value: cfg.fly_region || "iad" });
    const flyTok = field("Fly.io API Token (stored in 0600 lockbox, optional if `fly auth` signed in)", { type: "password" });
    const sshHost = field("Remote SSH Docker Host (e.g. ubuntu@box.tail.ts.net)", { value: cfg.ssh_host || "" });
    const image = field("Container image that has recode (see packaging/orb/Dockerfile)", { value: cfg.orb_image || "" });
    const fleetUrl = field("Hosted Fleet API URL (e.g. https://fleet.example.com)", { value: cfg.hosted_endpoint || "" });
    const fleetTok = field("Hosted Fleet Bearer Token (0600 lockbox)", { type: "password" });
    const saveB = btn("Save Zero-Setup Fleet Config", "button primary", null);
    saveB.type = "submit";

    form.append(defSel, flyApp, flyReg, flyTok, sshHost, image, fleetUrl, fleetTok, saveB);
    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      saveB.disabled = true;
      try {
        await api("POST", "/api/orbs/config", {
          default_driver: defSel.value,
          fly_app: flyApp.value,
          fly_region: flyReg.value,
          fly_api_token: flyTok.value || undefined,
          ssh_host: sshHost.value,
          orb_image: image.value,
          hosted_endpoint: fleetUrl.value,
          hosted_api_token: fleetTok.value || undefined,
        });
        activeTab = "orbs";
        await renderTab(body, "");
      } finally { saveB.disabled = false; }
    });
    body.append(form);
  }

  function mountTopbarButton() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("orb-fleet-trigger")) return;
    const b = make("button", "button quiet theme-trigger");
    b.type = "button";
    b.id = "orb-fleet-trigger";
    b.title = "Launch remote agents or set up GitHub/Linear per-thread triggers";
    const badge = make("span", "changes-badge");
    badge.id = "orb-fleet-badge";
    badge.hidden = true;
    badge.textContent = "0";
    const labelSpan = make("span", null, "Remote agents");
    if (typeof globalThis.rcSetIconText === "function") {
      globalThis.rcSetIconText(labelSpan, "cloud", "Remote agents", 13);
    }
    b.append(labelSpan, badge);
    b.addEventListener("click", () => void openFleetModal("", "orbs"));
    actions.insertBefore(b, actions.firstChild);
    void refreshTopbarBadge();
  }

  function boot() {
    mountTopbarButton();
    globalThis.RecodeOrbFleet = {
      open: (promptText, tab) => openFleetModal(promptText || "", tab || "orbs"),
      refreshBadge: refreshTopbarBadge,
    };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();
