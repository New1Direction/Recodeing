"use strict";
// Recodeing "Walk Away" Edition — Hero Control Plane UI.
// P0: Zero-config CLI detection + worktree lifecycle + 1-click Finish Line
// P1: Walk Away Composer (single/batch/race) + Hard Spend Cap + Egress Profile + Fuse Banner & Resume
// P2: Live orbd/gate telemetry pill + Inspectable Audit Drawer + Scoped Overrides
// P3: Pressings Proof Cards + Climb Race comparison + Copy Retina PNG
// P4: Frame-paced rAF SSE batch coalescing + bounded client ring buffers + virtualized views

(function (root) {
  const MAX_CLIENT_LINES = 2000;
  const CAP_PRESETS = [1, 5, 10, 25];

  const state = {
    rootEl: null,
    getToken: () => "",
    providers: null,
    runs: new Map(),
    transcripts: new Map(),
    audits: new Map(),
    diffs: new Map(),
    selectedRunId: null,
    activeTab: "proof",
    drawerOpen: false,
    drawerFilter: "ALL",
    drawerQuery: "",
    capUsd: 5,
    egressProfile: "offline",
    customAllowlist: "",
    provider: "",
    model: "",
    raceMode: false,
    raceProviderB: "codex",
    raceModelB: "gpt-5.2-codex",
    pendingEvents: [],
    rafPending: false,
    sseAbort: null,
  };

  function authHeaders(json) {
    const h = { Authorization: `Bearer ${state.getToken()}` };
    if (json) h["Content-Type"] = "application/json";
    return h;
  }

  async function apiJson(path, opts) {
    const resp = await fetch(path, {
      ...opts,
      headers: { ...authHeaders(Boolean(opts && opts.body)), ...(opts && opts.headers) },
    });
    const data = await resp.json().catch(() => ({}));
    if (!resp.ok) return { error: data.error || `HTTP ${resp.status}`, ...data };
    return data;
  }

  function esc(s) {
    return String(s == null ? "" : s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  async function refreshProviders(force) {
    const data = force
      ? await apiJson("/api/providers/detect/refresh", { method: "POST" })
      : await apiJson("/api/providers/detect", { method: "GET" });
    if (data && Array.isArray(data.providers)) {
      state.providers = data;
      if (!state.provider) state.provider = data.recommended_provider || "claude";
      if (!state.model) state.model = data.recommended_model || "claude-sonnet-4-5";
      renderProviderStrip();
      renderComposerSelectors();
    }
  }

  async function loadRuns() {
    const data = await apiJson("/api/walkaway/runs", { method: "GET" });
    if (!data || !Array.isArray(data.runs)) return;
    state.runs.clear();
    for (const run of data.runs) state.runs.set(run.id, run);
    if (!state.selectedRunId && data.runs.length > 0) {
      state.selectedRunId = data.runs[0].id;
    }
    updateGlobalBadges();
    renderRunsList();
    if (state.selectedRunId) await selectRun(state.selectedRunId);
    else renderSelectedRun();
  }

  async function selectRun(runId) {
    state.selectedRunId = runId;
    renderRunsList();
    const detail = await apiJson(`/api/walkaway/runs/${encodeURIComponent(runId)}`, { method: "GET" });
    if (detail && detail.run) {
      state.runs.set(runId, detail.run);
      state.transcripts.set(runId, (detail.transcript || []).slice(-MAX_CLIENT_LINES));
      state.audits.set(runId, detail.audit || []);
    }
    if (state.activeTab === "diff") {
      const diff = await apiJson(`/api/walkaway/runs/${encodeURIComponent(runId)}/diff`, { method: "GET" });
      if (diff && !diff.error) state.diffs.set(runId, diff);
    }
    renderSelectedRun();
  }

  function startSseStream() {
    if (state.sseAbort) state.sseAbort.abort();
    const ctrl = new AbortController();
    state.sseAbort = ctrl;

    (async () => {
      try {
        const resp = await fetch("/api/walkaway/stream", {
          headers: authHeaders(false),
          signal: ctrl.signal,
        });
        if (!resp.ok || !resp.body) return;
        const reader = resp.body.getReader();
        const decoder = new TextDecoder();
        let buffer = "";
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
          buffer += decoder.decode(value, { stream: true });
          const frames = buffer.split("\n\n");
          buffer = frames.pop() || "";
          for (const frame of frames) {
            const dataLine = frame
              .split("\n")
              .find((l) => l.startsWith("data:"));
            if (!dataLine) continue;
            try {
              const payload = JSON.parse(dataLine.slice(5).trim());
              if (payload.resync) loadRuns();
              if (Array.isArray(payload.events)) {
                state.pendingEvents.push(...payload.events);
                scheduleFrameFlush();
              }
            } catch {}
          }
        }
      } catch {}
    })();
  }

  /** P4 frame-paced UI state coalescing (16ms rAF batching) for 10+ concurrent streams. */
  function scheduleFrameFlush() {
    if (state.rafPending) return;
    state.rafPending = true;
    requestAnimationFrame(() => {
      state.rafPending = false;
      const batch = state.pendingEvents.splice(0, state.pendingEvents.length);
      if (batch.length === 0) return;
      const drawer = window.RecodeWalkAwayDrawer;
      const coalesced = drawer.coalesceEventBatch(batch);
      let listDirty = false;
      let selectedDirty = false;

      for (const ev of coalesced.spendTicks) {
        const run = state.runs.get(ev.run_id);
        if (run) {
          run.fuse = ev.fuse;
          listDirty = true;
          if (ev.run_id === state.selectedRunId) selectedDirty = true;
        }
      }

      for (const [runId, chunks] of coalesced.outputByRun.entries()) {
        let lines = state.transcripts.get(runId);
        if (!lines) {
          lines = [];
          state.transcripts.set(runId, lines);
        }
        for (const c of chunks) {
          lines.push({ seq: c.seq, timestamp_ms: c.timestamp_ms, stream: c.stream, text: c.text });
        }
        if (lines.length > MAX_CLIENT_LINES) {
          lines.splice(0, lines.length - MAX_CLIENT_LINES);
        }
        if (runId === state.selectedRunId && state.activeTab === "logs") selectedDirty = true;
      }

      for (const ev of coalesced.critical) {
        const run = state.runs.get(ev.run_id);
        if (!run) {
          loadRuns();
          continue;
        }
        if (ev.type === "state_changed") {
          run.state = ev.to;
          listDirty = true;
        } else if (ev.type === "fuse_tripped") {
          run.state = "FUSE_BLOWN";
          run.fuse = ev.fuse;
          run.checkpoint = ev.checkpoint;
          listDirty = true;
        } else if (ev.type === "cap_bumped") {
          run.fuse = ev.fuse;
          listDirty = true;
        } else if (ev.type === "egress_event") {
          run.egress_allowed = ev.allowed_total;
          run.egress_blocked = ev.blocked_total;
          const arr = state.audits.get(ev.run_id) || [];
          arr.push(ev.entry);
          state.audits.set(ev.run_id, arr.slice(-2000));
          listDirty = true;
        } else if (ev.type === "gate_event") {
          run.gate_blocked = ev.gate_blocked_total;
          const arr = state.audits.get(ev.run_id) || [];
          arr.push(ev.entry);
          state.audits.set(ev.run_id, arr.slice(-2000));
          listDirty = true;
        } else if (ev.type === "proof_card_ready") {
          run.proof_card = ev.proof_card;
        } else if (ev.type === "race_scored") {
          run.race = ev.race;
        }
        if (ev.run_id === state.selectedRunId) selectedDirty = true;
      }

      if (listDirty) {
        updateGlobalBadges();
        renderRunsList();
      }
      if (selectedDirty) renderSelectedRun();
    });
  }

  function updateGlobalBadges() {
    const all = Array.from(state.runs.values());
    const active = all.filter((r) => r.state === "RUNNING" || r.state === "RESUMED" || r.state === "FUSE_BLOWN");
    const blown = all.filter((r) => r.state === "FUSE_BLOWN");
    const badge = document.getElementById("rail-walkaway-badge");
    if (badge) {
      badge.textContent = String(active.length || all.length);
      badge.hidden = all.length === 0;
    }
    const hud = document.getElementById("wa-topbar-hud");
    if (hud) {
      hud.hidden = active.length === 0;
      hud.classList.toggle("tripped", blown.length > 0);
      hud.textContent = blown.length > 0
        ? `⚡ ${blown.length} SPEND FUSE TRIPPED`
        : `⚡ Walk Away: ${active.length} bounded`;
    }
  }

  function renderShell() {
    state.rootEl.innerHTML = `
      <div class="wa-root">
        <div class="wa-provider-strip" id="wa-provider-strip"></div>
        <div class="wa-workspace">
          <aside class="wa-left">
            <form class="wa-composer" id="wa-composer">
              <div class="wa-composer-title">
                <span>Walk Away Composer</span>
                <label style="display:inline-flex;align-items:center;gap:5px;font-size:11px;color:#e2e8f0;text-transform:none;">
                  <input type="checkbox" id="wa-race-toggle" /> Race Mode (2x Climb)
                </label>
              </div>
              <textarea class="wa-textarea" id="wa-prompt" placeholder="Enter one task — or one task per line to launch parallel isolated Git worktrees…"></textarea>
              <div class="wa-control-group">
                <span class="wa-label">Hard Spend Cap (recode-kernel)</span>
                <div class="wa-pills" id="wa-cap-pills">
                  ${CAP_PRESETS.map((v) => `<button type="button" class="wa-pill-btn ${v === state.capUsd ? "selected" : ""}" data-cap="${v}">$${v}</button>`).join("")}
                  <input class="wa-input" id="wa-cap-custom" type="number" step="0.05" min="0.05" placeholder="Custom $" style="width:92px;" />
                </div>
              </div>
              <div class="wa-control-group">
                <span class="wa-label">Egress Profile (orbd)</span>
                <select class="wa-select" id="wa-egress-select">
                  <option value="offline">Offline (Zero Egress)</option>
                  <option value="docs_registries">Docs &amp; Registries</option>
                  <option value="project_allowlist">Project Allowlist</option>
                  <option value="custom">Custom Allowlist</option>
                </select>
                <input class="wa-input" id="wa-custom-hosts" type="text" placeholder="Custom hosts (comma-separated, e.g. api.stripe.com)" hidden />
              </div>
              <div class="wa-row" id="wa-model-row"></div>
              <div class="wa-row" id="wa-race-arm-b" hidden>
                <span class="wa-label">Arm B:</span>
                <select class="wa-select" id="wa-race-provider-b">
                  <option value="codex">codex</option>
                  <option value="claude">claude</option>
                  <option value="opencode">opencode</option>
                </select>
                <input class="wa-input" id="wa-race-model-b" value="${esc(state.raceModelB)}" style="flex:1;" />
              </div>
              <button type="submit" class="wa-launch-btn" id="wa-launch-btn">Launch Bounded Worktree Run</button>
              <details class="wa-muted" style="margin-top:2px;">
                <summary style="cursor:pointer;user-select:none;">Quick Demo Presets (offline fixtures)</summary>
                <div class="wa-pills" style="margin-top:6px;">
                  <button type="button" class="wa-btn warn" data-demo="fuse">Fuse Trip ($0.10)</button>
                  <button type="button" class="wa-btn" data-demo="egress">orbd Block + Gate</button>
                  <button type="button" class="wa-btn primary" data-demo="race">2x Climb Race</button>
                  <button type="button" class="wa-btn" data-demo="load">10-Stream Load</button>
                </div>
              </details>
              <div class="wa-muted" id="wa-launch-error" style="color:#fca5a5;"></div>
            </form>
            <div class="wa-runs-list" id="wa-runs-list"></div>
          </aside>
          <section class="wa-main">
            <div id="wa-detail-host" style="display:flex;flex-direction:column;height:100%;min-height:0;"></div>
            <aside class="wa-drawer" id="wa-audit-drawer" hidden></aside>
          </section>
        </div>
      </div>
    `;

    const capCustom = state.rootEl.querySelector("#wa-cap-custom");
    state.rootEl.querySelectorAll("[data-cap]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.capUsd = Number(btn.getAttribute("data-cap"));
        capCustom.value = "";
        state.rootEl.querySelectorAll("[data-cap]").forEach((b) => b.classList.toggle("selected", b === btn));
      });
    });
    capCustom.addEventListener("input", () => {
      const val = parseFloat(capCustom.value);
      if (Number.isFinite(val) && val > 0) {
        state.capUsd = val;
        state.rootEl.querySelectorAll("[data-cap]").forEach((b) => b.classList.remove("selected"));
      }
    });

    const egressSel = state.rootEl.querySelector("#wa-egress-select");
    const customHosts = state.rootEl.querySelector("#wa-custom-hosts");
    egressSel.addEventListener("change", () => {
      state.egressProfile = egressSel.value;
      customHosts.hidden = state.egressProfile !== "custom" && state.egressProfile !== "project_allowlist";
    });
    customHosts.addEventListener("input", () => {
      state.customAllowlist = customHosts.value;
    });

    const raceToggle = state.rootEl.querySelector("#wa-race-toggle");
    const raceArmB = state.rootEl.querySelector("#wa-race-arm-b");
    raceToggle.addEventListener("change", () => {
      state.raceMode = raceToggle.checked;
      raceArmB.hidden = !state.raceMode;
    });

    const form = state.rootEl.querySelector("#wa-composer");
    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      await submitLaunch();
    });
    state.rootEl.querySelectorAll("[data-demo]").forEach((btn) => {
      btn.addEventListener("click", () => launchDemoPreset(btn.getAttribute("data-demo")));
    });
  }

  async function launchDemoPreset(kind) {
    const errEl = state.rootEl.querySelector("#wa-launch-error");
    errEl.textContent = "";
    const payloads = {
      fuse: {
        prompt: "Refactor retry middleware safely",
        spend_cap_usd: 0.1,
        egress_profile: "offline",
        provider: "fixture",
        model: "demo-loop",
        fixture: { scenario: "runaway_loop", total_steps: 5, step_cost_micro_usd: 30000, step_delay_ms: 420 },
      },
      egress: {
        prompt: "Audit dependencies with strict orbd containment",
        spend_cap_usd: 1.0,
        egress_profile: "docs_registries",
        provider: "fixture",
        model: "demo-egress",
        fixture: {
          scenario: "egress_probe",
          total_steps: 2,
          step_cost_micro_usd: 10000,
          step_delay_ms: 350,
          probe_urls: ["https://docs.rs", "https://blocked-tracker.invalid/ping"],
          gated_command: "rm -rf /tmp/recode-demo-blocked",
        },
      },
      race: {
        prompt: "Implement token-bucket rate limiter",
        spend_cap_usd: 2.0,
        egress_profile: "offline",
        race_mode: true,
        race_arms: [
          {
            provider: "claude",
            model: "claude-sonnet-4-5",
            fixture: { scenario: "race_arm", total_steps: 3, step_cost_micro_usd: 25000, step_delay_ms: 280, climb_score_hint: 95.5 },
          },
          {
            provider: "codex",
            model: "gpt-5.2-codex",
            fixture: { scenario: "race_arm", total_steps: 3, step_cost_micro_usd: 40000, step_delay_ms: 420, climb_score_hint: 83.0 },
          },
        ],
      },
      load: {
        tasks: Array.from({ length: 10 }, (_, i) => `Parallel bounded stream #${i + 1}`),
        spend_cap_usd: 5.0,
        egress_profile: "offline",
        provider: "fixture",
        model: "demo-load",
        fixture: { scenario: "stream_load", total_steps: 4, step_cost_micro_usd: 5000, step_delay_ms: 120, stream_chunks: 160 },
      },
    };
    const body = payloads[kind];
    if (!body) return;
    const res = await apiJson("/api/walkaway/launch", { method: "POST", body: JSON.stringify(body) });
    if (res.error) {
      errEl.textContent = res.error;
      return;
    }
    if (Array.isArray(res.runs) && res.runs.length > 0) {
      for (const r of res.runs) state.runs.set(r.id, r);
      state.selectedRunId = res.runs[0].id;
      updateGlobalBadges();
      renderRunsList();
      await selectRun(state.selectedRunId);
    }
  }

  function renderProviderStrip() {
    const el = state.rootEl && state.rootEl.querySelector("#wa-provider-strip");
    if (!el) return;
    const report = state.providers;
    if (!report) {
      el.innerHTML = `<span class="wa-muted">Detecting local claude / codex / opencode CLIs…</span>`;
      return;
    }
    el.innerHTML = `
      <div class="wa-provider-chips">
        <span class="wa-label">Zero-Config Local CLIs:</span>
        ${report.providers
          .map(
            (p) =>
              `<span class="wa-chip ${p.ready ? "ready" : ""}" title="${esc(p.binary_path || "not installed")} · ${esc(p.auth_source)}">
                <span class="wa-chip-dot"></span>${esc(p.label)} ${p.ready ? "Ready" : p.installed ? "Installed" : "Missing"}
              </span>`
          )
          .join("")}
        <span class="wa-chip ${report.gh_authenticated ? "ready" : ""}">
          <span class="wa-chip-dot"></span>git/gh ${report.gh_authenticated ? "PR Ready" : report.git_available ? "Local Commit" : "Missing"}
        </span>
      </div>
      <button type="button" class="wa-btn" id="wa-refresh-detect">Refresh Detection</button>
    `;
    const btn = el.querySelector("#wa-refresh-detect");
    if (btn) btn.addEventListener("click", () => refreshProviders(true));
  }

  function renderComposerSelectors() {
    const row = state.rootEl && state.rootEl.querySelector("#wa-model-row");
    if (!row) return;
    const providers = (state.providers && state.providers.providers) || [
      { id: "claude", default_model: "claude-sonnet-4-5" },
      { id: "codex", default_model: "gpt-5.2-codex" },
      { id: "opencode", default_model: "opencode/default" },
    ];
    row.innerHTML = `
      <select class="wa-select" id="wa-provider-sel">
        ${providers.map((p) => `<option value="${esc(p.id)}" ${p.id === state.provider ? "selected" : ""}>${esc(p.id)}</option>`).join("")}
      </select>
      <input class="wa-input" id="wa-model-input" value="${esc(state.model)}" style="flex:1;" placeholder="Model ID" />
    `;
    const ps = row.querySelector("#wa-provider-sel");
    const mi = row.querySelector("#wa-model-input");
    ps.addEventListener("change", () => {
      state.provider = ps.value;
      const found = providers.find((p) => p.id === state.provider);
      if (found) {
        state.model = found.default_model;
        mi.value = state.model;
      }
    });
    mi.addEventListener("input", () => {
      state.model = mi.value;
    });
  }

  async function submitLaunch() {
    const errEl = state.rootEl.querySelector("#wa-launch-error");
    const promptEl = state.rootEl.querySelector("#wa-prompt");
    const lines = (promptEl.value || "")
      .split("\n")
      .map((s) => s.trim())
      .filter(Boolean);
    if (lines.length === 0) {
      errEl.textContent = "Enter at least one task prompt.";
      return;
    }
    errEl.textContent = "";
    const customHosts = (state.customAllowlist || "")
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);

    const raceArmBProvider = state.rootEl.querySelector("#wa-race-provider-b");
    const raceArmBModel = state.rootEl.querySelector("#wa-race-model-b");
    const body = {
      tasks: lines,
      spend_cap_usd: state.capUsd,
      egress_profile: state.egressProfile,
      custom_allowlist: customHosts,
      provider: state.provider,
      model: state.model,
      race_mode: state.raceMode,
      race_arms: state.raceMode
        ? [
            { provider: state.provider, model: state.model },
            {
              provider: raceArmBProvider ? raceArmBProvider.value : state.raceProviderB,
              model: raceArmBModel ? raceArmBModel.value : state.raceModelB,
            },
          ]
        : [],
    };
    const res = await apiJson("/api/walkaway/launch", {
      method: "POST",
      body: JSON.stringify(body),
    });
    if (res.error) {
      errEl.textContent = res.error;
      return;
    }
    promptEl.value = "";
    if (Array.isArray(res.runs) && res.runs.length > 0) {
      for (const r of res.runs) state.runs.set(r.id, r);
      state.selectedRunId = res.runs[0].id;
      updateGlobalBadges();
      renderRunsList();
      await selectRun(state.selectedRunId);
    }
  }

  function renderRunsList() {
    const el = state.rootEl && state.rootEl.querySelector("#wa-runs-list");
    if (!el) return;
    const drawer = window.RecodeWalkAwayDrawer;
    const runs = Array.from(state.runs.values()).sort((a, b) => (b.updated_ms || 0) - (a.updated_ms || 0));
    if (runs.length === 0) {
      el.innerHTML = `<div class="wa-muted" style="padding:12px;">No Walk Away worktree runs yet. Set a hard spend cap, pick an orbd egress profile, and launch 1–10 parallel tasks.</div>`;
      return;
    }
    el.innerHTML = runs
      .map((r) => {
        const selected = r.id === state.selectedRunId ? "selected" : "";
        const blown = r.state === "FUSE_BLOWN" ? "blown" : "";
        return `<button type="button" class="wa-run-item ${selected} ${blown}" data-run-id="${esc(r.id)}">
          <div class="wa-run-item-top">
            <span class="wa-run-title">${esc(r.title)}</span>
            <span class="wa-state-tag ${esc(r.state)}">${esc(r.state)}</span>
          </div>
          <div class="wa-muted">${esc(drawer.formatFuseHeader(r.fuse))}</div>
          <div class="wa-muted">${esc(drawer.formatEgressPill(r))} · ${esc(r.branch)}</div>
        </button>`;
      })
      .join("");
    el.querySelectorAll("[data-run-id]").forEach((btn) => {
      btn.addEventListener("click", () => selectRun(btn.getAttribute("data-run-id")));
    });
  }

  function renderSelectedRun() {
    const host = state.rootEl && state.rootEl.querySelector("#wa-detail-host");
    const drawerEl = state.rootEl && state.rootEl.querySelector("#wa-audit-drawer");
    if (!host) return;
    const drawer = window.RecodeWalkAwayDrawer;
    const proof = window.RecodeWalkAwayProof;
    const run = state.selectedRunId ? state.runs.get(state.selectedRunId) : null;

    if (!run) {
      host.innerHTML = `<div style="padding:32px;" class="wa-muted">Select a bounded Walk Away run or launch a new batch on the left.</div>`;
      if (drawerEl) drawerEl.hidden = true;
      return;
    }

    const fuse = run.fuse || {};
    const pct = fuse.cap_micro_usd > 0 && typeof fuse.spent_micro_usd === "number"
      ? Math.min(100, Math.round((fuse.spent_micro_usd / fuse.cap_micro_usd) * 100))
      : 0;
    const tripped = run.state === "FUSE_BLOWN" || fuse.tripped;

    host.innerHTML = `
      <header class="wa-run-header">
        <div class="wa-header-top">
          <div>
            <div class="wa-row">
              <strong style="font-size:16px;">${esc(run.title)}</strong>
              <span class="wa-state-tag ${esc(run.state)}">${esc(run.state)}</span>
            </div>
            <div class="wa-muted">Worktree branch <code>${esc(run.branch)}</code> · ${esc(run.provider)}/${esc(run.model)}</div>
          </div>
          <div class="wa-row">
            <button type="button" class="wa-egress-pill ${(run.egress_blocked || 0) > 0 || (run.gate_blocked || 0) > 0 ? "has-blocks" : ""}" id="wa-open-audit">
              ${esc(drawer.formatEgressPill(run))}
            </button>
            <button type="button" class="wa-btn danger" id="wa-archive-run">Archive &amp; Prune</button>
          </div>
        </div>
        <div class="wa-fuse-chrome ${tripped ? "tripped" : ""}">
          <span class="wa-fuse-readout">${esc(drawer.formatFuseHeader(fuse))}</span>
          <div class="wa-fuse-bar-wrap"><div class="wa-fuse-bar-fill" style="width:${pct}%"></div></div>
          ${drawer.renderSparklineSvg(fuse.spend_ticks_micro_usd, fuse.cap_micro_usd, tripped)}
        </div>
      </header>
      ${
        tripped
          ? `<div class="wa-fuse-banner" role="alert">
              <div>
                <h3>SPEND FUSE TRIPPED — CLEAN KERNEL HALT</h3>
                <p>Exact spend: <strong>${esc(drawer.formatMicroUsd(fuse.spent_micro_usd))}</strong> / ${esc(drawer.formatMicroUsd(fuse.cap_micro_usd))} · Last tool call: <code>${esc(run.last_tool_call || "none")}</code> · Checkpoint saved in recode-store.</p>
              </div>
              <div class="wa-row">
                <button type="button" class="wa-btn warn" data-bump-usd="2">Bump +$2 &amp; Resume</button>
                <button type="button" class="wa-btn warn" data-bump-usd="5">Bump +$5 &amp; Resume</button>
                <input class="wa-input" id="wa-custom-bump" type="number" step="0.05" min="0.05" placeholder="New cap $" style="width:94px;" />
                <button type="button" class="wa-btn primary" id="wa-custom-bump-btn">Resume</button>
              </div>
            </div>`
          : ""
      }
      <div class="wa-tabs">
        <button type="button" class="wa-tab-btn ${state.activeTab === "proof" ? "active" : ""}" data-tab="proof">Proof Card &amp; Finish Line</button>
        <button type="button" class="wa-tab-btn ${state.activeTab === "diff" ? "active" : ""}" data-tab="diff">Inline Diff</button>
        <button type="button" class="wa-tab-btn ${state.activeTab === "logs" ? "active" : ""}" data-tab="logs">Live Stream (${(state.transcripts.get(run.id) || []).length})</button>
      </div>
      <div class="wa-body" id="wa-tab-body"></div>
    `;

    host.querySelector("#wa-open-audit").addEventListener("click", () => {
      state.drawerOpen = !state.drawerOpen;
      renderAuditDrawer(run);
    });
    host.querySelector("#wa-archive-run").addEventListener("click", async () => {
      await apiJson(`/api/walkaway/runs/${encodeURIComponent(run.id)}`, { method: "DELETE" });
      state.runs.delete(run.id);
      state.selectedRunId = state.runs.keys().next().value || null;
      updateGlobalBadges();
      renderRunsList();
      renderSelectedRun();
    });

    host.querySelectorAll("[data-bump-usd]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const delta = Number(btn.getAttribute("data-bump-usd"));
        const res = await apiJson(`/api/walkaway/runs/${encodeURIComponent(run.id)}/resume`, {
          method: "POST",
          body: JSON.stringify({ bump_delta_usd: delta }),
        });
        if (res.run) {
          state.runs.set(run.id, res.run);
          renderRunsList();
          renderSelectedRun();
        }
      });
    });

    const customBumpBtn = host.querySelector("#wa-custom-bump-btn");
    if (customBumpBtn) {
      customBumpBtn.addEventListener("click", async () => {
        const val = parseFloat((host.querySelector("#wa-custom-bump") || {}).value);
        if (!Number.isFinite(val) || val <= 0) return;
        const res = await apiJson(`/api/walkaway/runs/${encodeURIComponent(run.id)}/resume`, {
          method: "POST",
          body: JSON.stringify({ new_cap_usd: val }),
        });
        if (res.run) {
          state.runs.set(run.id, res.run);
          renderRunsList();
          renderSelectedRun();
        }
      });
    }

    host.querySelectorAll("[data-tab]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        state.activeTab = btn.getAttribute("data-tab");
        if (state.activeTab === "diff") {
          const diff = await apiJson(`/api/walkaway/runs/${encodeURIComponent(run.id)}/diff`, { method: "GET" });
          if (diff && !diff.error) state.diffs.set(run.id, diff);
        }
        renderSelectedRun();
      });
    });

    const body = host.querySelector("#wa-tab-body");
    if (state.activeTab === "proof") {
      proof.renderProofCardPanel(body, run, authHeaders(false), {
        onFinish: (id, payload) =>
          apiJson(`/api/walkaway/runs/${encodeURIComponent(id)}/finish`, {
            method: "POST",
            body: JSON.stringify(payload),
          }),
        onPickWinner: async (winnerId) => {
          const res = await apiJson(`/api/walkaway/runs/${encodeURIComponent(winnerId)}/pick-winner`, {
            method: "POST",
          });
          if (res.run) await loadRuns();
        },
      });
    } else if (state.activeTab === "diff") {
      const diff = state.diffs.get(run.id);
      const lines = diff && diff.diff_text ? diff.diff_text.split("\n") : ["No worktree diff recorded yet."];
      proof.mountVirtualizedLines(body, lines, (line) =>
        line.startsWith("+") && !line.startsWith("+++")
          ? "diff-add"
          : line.startsWith("-") && !line.startsWith("---")
          ? "diff-del"
          : line.startsWith("@@")
          ? "diff-hunk"
          : ""
      );
    } else {
      const lines = state.transcripts.get(run.id) || [];
      proof.mountVirtualizedLines(body, lines, (l) => (l && l.stream ? l.stream : ""));
    }

    renderAuditDrawer(run);
  }

  function renderAuditDrawer(run) {
    const drawerEl = state.rootEl && state.rootEl.querySelector("#wa-audit-drawer");
    if (!drawerEl || !window.RecodeWalkAwayDrawer) return;
    window.RecodeWalkAwayDrawer.renderDrawer(
      drawerEl,
      {
        open: state.drawerOpen,
        run,
        entries: state.audits.get(run.id) || [],
        filter: state.drawerFilter,
        query: state.drawerQuery,
      },
      {
        onClose: () => {
          state.drawerOpen = false;
          renderAuditDrawer(run);
        },
        onFilter: (f) => {
          state.drawerFilter = f;
          renderAuditDrawer(run);
        },
        onQuery: (q) => {
          state.drawerQuery = q;
          renderAuditDrawer(run);
        },
        onOverride: async ({ source, target, scope }) => {
          const res = await apiJson(`/api/walkaway/runs/${encodeURIComponent(run.id)}/override`, {
            method: "POST",
            body: JSON.stringify({ source, target, scope }),
          });
          if (res.run) {
            state.runs.set(run.id, res.run);
            await selectRun(run.id);
          }
        },
      }
    );
  }

  function mount(rootEl, getToken) {
    state.rootEl = rootEl;
    state.getToken = getToken;
    renderShell();
    refreshProviders(false);
    loadRuns();
    startSseStream();
  }

  function onShow() {
    refreshProviders(false);
    loadRuns();
  }

  root.RecodeWalkAwayApp = { mount, onShow };
})(typeof globalThis !== "undefined" ? globalThis : this);
