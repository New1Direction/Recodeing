"use strict";
// Recodeing "Walk Away" Edition — Fleet Grid, Glass Composer & Run Inspector Controller.
// Zero inline style attributes (strict style-src 'self' CSP), DOM-preserving SSE updates,
// ⌘⏎ launch shortcut, and 16ms rAF frame-paced coalescing across 10+ concurrent streams.

(function (root) {
  const MAX_CLIENT_LINES = 2000;
  const CAP_PRESETS = [1, 5, 10, 25];
  const EGRESS_PROFILES = [
    { id: "offline", label: "Offline" },
    { id: "docs_registries", label: "Docs & Regs" },
    { id: "project_allowlist", label: "Project" },
    { id: "custom", label: "Custom" },
  ];

  const state = {
    rootEl: null,
    getToken: () => "",
    providers: null,
    runs: new Map(),
    transcripts: new Map(),
    audits: new Map(),
    diffs: new Map(),
    viewMode: "fleet",
    fleetFilter: "all",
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
    raceModelB: "gpt-5.2-codex",
    pendingEvents: [],
    rafPending: false,
    sseAbort: null,
    toastTimer: 0,
  };

  const D = () => window.RecodeWalkAwayDrawer;
  const P = () => window.RecodeWalkAwayProof;
  const q = (sel) => state.rootEl && state.rootEl.querySelector(sel);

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

  function showToast(msg) {
    const el = q("#wa-toast");
    if (!el) return;
    el.textContent = msg;
    el.hidden = false;
    clearTimeout(state.toastTimer);
    state.toastTimer = setTimeout(() => {
      el.hidden = true;
    }, 2800);
  }

  function updateLaunchButtonLabel() {
    const promptEl = q("#wa-prompt");
    const launchBtn = q("#wa-launch-btn");
    if (!promptEl || !launchBtn) return;
    const n = promptEl.value.split("\n").map((s) => s.trim()).filter(Boolean).length;
    const suffix = state.raceMode ? " (2× Race)" : n > 1 ? ` ${n} Worktrees` : "";
    launchBtn.innerHTML = `Launch${suffix} <span class="wa-kbd">⌘⏎</span>`;
  }

  async function refreshProviders(force) {
    const data = force
      ? await apiJson("/api/providers/detect/refresh", { method: "POST" })
      : await apiJson("/api/providers/detect", { method: "GET" });
    if (data && Array.isArray(data.providers)) {
      state.providers = data;
      if (!state.provider) state.provider = data.recommended_provider || "claude";
      if (!state.model) state.model = data.recommended_model || "claude-sonnet-4-5";
      renderCliDots();
      renderProviderSelect();
      if (force) showToast("Refreshed local CLI detection");
    }
  }

  async function loadRuns() {
    const data = await apiJson("/api/walkaway/runs", { method: "GET" });
    if (!data || !Array.isArray(data.runs)) return;
    state.runs.clear();
    for (const r of data.runs) state.runs.set(r.id, r);
    if (!state.selectedRunId && data.runs.length > 0) state.selectedRunId = data.runs[0].id;
    updateGlobalBadges();
    renderCommandBarState();
    if (state.viewMode === "fleet") renderFleetGrid();
    else if (state.selectedRunId && state.runs.has(state.selectedRunId)) await selectRun(state.selectedRunId, false);
    else setViewMode("fleet");
  }

  async function selectRun(runId, switchToInspector) {
    state.selectedRunId = runId;
    if (switchToInspector !== false) {
      state.viewMode = "inspector";
      renderViewVisibility();
    }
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
    renderCommandBarState();
    renderInspector();
  }

  function setViewMode(mode) {
    state.viewMode = mode;
    renderViewVisibility();
    if (mode === "fleet") renderFleetGrid();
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
        let buf = "";
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
          buf += decoder.decode(value, { stream: true });
          const frames = buf.split("\n\n");
          buf = frames.pop() || "";
          for (const frame of frames) {
            const line = frame.split("\n").find((l) => l.startsWith("data:"));
            if (!line) continue;
            try {
              const payload = JSON.parse(line.slice(5).trim());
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

  /** P4 frame-paced UI state coalescing (16ms rAF batching) with targeted DOM patching. */
  function scheduleFrameFlush() {
    if (state.rafPending) return;
    state.rafPending = true;
    requestAnimationFrame(() => {
      state.rafPending = false;
      const batch = state.pendingEvents.splice(0, state.pendingEvents.length);
      if (batch.length === 0) return;
      const coalesced = D().coalesceEventBatch(batch);
      let structuralChange = false;
      let metricsChanged = false;
      let logsChanged = false;
      let needResync = false;
      const dirtyMetricIds = new Set();

      for (const ev of coalesced.spendTicks) {
        const run = state.runs.get(ev.run_id);
        if (run) {
          run.fuse = ev.fuse;
          metricsChanged = true;
          dirtyMetricIds.add(ev.run_id);
        }
      }

      for (const [runId, chunks] of coalesced.outputByRun.entries()) {
        let lines = state.transcripts.get(runId);
        if (!lines) {
          lines = [];
          state.transcripts.set(runId, lines);
        }
        for (const c of chunks) lines.push({ seq: c.seq, timestamp_ms: c.timestamp_ms, stream: c.stream, text: c.text });
        if (lines.length > MAX_CLIENT_LINES) lines.splice(0, lines.length - MAX_CLIENT_LINES);
        if (runId === state.selectedRunId && state.viewMode === "inspector" && state.activeTab === "logs") {
          logsChanged = true;
        }
      }

      for (const ev of coalesced.critical) {
        const run = state.runs.get(ev.run_id);
        if (!run) {
          needResync = true;
          continue;
        }
        if (ev.type === "state_changed") {
          run.state = ev.to;
          structuralChange = true;
        } else if (ev.type === "fuse_tripped") {
          run.state = "FUSE_BLOWN";
          run.fuse = ev.fuse;
          run.checkpoint = ev.checkpoint;
          structuralChange = true;
        } else if (ev.type === "cap_bumped") {
          const prevSpent = (run.fuse && run.fuse.spent_micro_usd) || 0;
          run.fuse = ev.fuse;
          if (run.fuse && prevSpent > (run.fuse.spent_micro_usd || 0)) {
            run.fuse.spent_micro_usd = prevSpent;
          }
          structuralChange = true;
        } else if (ev.type === "egress_event" || ev.type === "gate_event") {
          if (ev.type === "egress_event") {
            run.egress_allowed = ev.allowed_total;
            run.egress_blocked = ev.blocked_total;
          } else {
            run.gate_blocked = ev.gate_blocked_total;
          }
          const arr = state.audits.get(ev.run_id) || [];
          arr.push(ev.entry);
          state.audits.set(ev.run_id, arr.slice(-2000));
          metricsChanged = true;
          dirtyMetricIds.add(ev.run_id);
        } else if (ev.type === "proof_card_ready") {
          run.proof_card = ev.proof_card;
          if (run.fuse && ev.proof_card) {
            if (typeof ev.proof_card.spent_micro_usd === "number") {
              run.fuse.spent_micro_usd = Math.max(run.fuse.spent_micro_usd || 0, ev.proof_card.spent_micro_usd);
            }
            if (typeof ev.proof_card.cap_micro_usd === "number") {
              run.fuse.cap_micro_usd = Math.max(run.fuse.cap_micro_usd || 0, ev.proof_card.cap_micro_usd);
            }
          }
          structuralChange = true;
        } else if (ev.type === "race_scored") {
          run.race = ev.race;
          structuralChange = true;
        }
      }

      if (needResync) loadRuns();
      if (structuralChange || metricsChanged) {
        updateGlobalBadges();
        renderCommandBarState();
      }
      if (state.viewMode === "fleet") {
        if (structuralChange) renderFleetGrid();
        else if (metricsChanged) patchFleetGridMetrics(dirtyMetricIds);
      } else if (state.viewMode === "inspector") {
        if (structuralChange) renderInspector();
        else if (metricsChanged) patchInspectorLiveChrome();
        else if (logsChanged) renderInspectorTabBody();
      }
      if (state.drawerOpen && state.selectedRunId) {
        renderAuditDrawer(state.runs.get(state.selectedRunId));
      }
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
      const label = blown.length > 0 ? `${blown.length} Fuse Tripped` : `Background: ${active.length} running`;
      if (typeof globalThis.rcSetIconText === "function") {
        globalThis.rcSetIconText(hud, blown.length > 0 ? "alert" : "layers", label, 13);
      } else {
        hud.textContent = label;
      }
    }
  }

  function bindShellEvents() {
    q("#wa-mode-fleet").addEventListener("click", () => setViewMode("fleet"));
    q("#wa-mode-inspector").addEventListener("click", () => {
      if (!state.selectedRunId && state.runs.size > 0) state.selectedRunId = state.runs.keys().next().value;
      if (state.selectedRunId) selectRun(state.selectedRunId, true);
      else showToast("Launch a run first to inspect it");
    });
    q("#wa-refresh-cli").addEventListener("click", () => refreshProviders(true));

    const demoMenu = q("#wa-demo-menu");
    q("#wa-demo-trigger").addEventListener("click", (ev) => {
      ev.stopPropagation();
      demoMenu.hidden = !demoMenu.hidden;
    });
    document.addEventListener("click", () => {
      if (demoMenu) demoMenu.hidden = true;
    });
    demoMenu.querySelectorAll("[data-demo]").forEach((btn) => {
      btn.addEventListener("click", () => {
        demoMenu.hidden = true;
        launchDemoPreset(btn.getAttribute("data-demo"));
      });
    });

    q("#wa-toggle-composer").addEventListener("click", () => {
      setViewMode("fleet");
      const canvas = q("#wa-canvas");
      if (canvas) canvas.scrollTop = 0;
      const prompt = q("#wa-prompt");
      if (prompt) prompt.focus();
    });

    const promptEl = q("#wa-prompt");
    promptEl.addEventListener("input", updateLaunchButtonLabel);
    promptEl.addEventListener("keydown", (ev) => {
      if ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter") {
        ev.preventDefault();
        submitLaunch();
      }
    });

    const capCustom = q("#wa-cap-custom");
    state.rootEl.querySelectorAll("[data-cap]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.capUsd = Number(btn.getAttribute("data-cap"));
        capCustom.value = "";
        state.rootEl.querySelectorAll("[data-cap]").forEach((b) => b.classList.toggle("active", b === btn));
      });
    });
    capCustom.addEventListener("input", () => {
      const val = parseFloat(capCustom.value);
      if (Number.isFinite(val) && val > 0) {
        state.capUsd = val;
        state.rootEl.querySelectorAll("[data-cap]").forEach((b) => b.classList.remove("active"));
      }
    });

    state.rootEl.querySelectorAll("[data-egress]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.egressProfile = btn.getAttribute("data-egress");
        state.rootEl.querySelectorAll("[data-egress]").forEach((b) => b.classList.toggle("active", b === btn));
        q("#wa-extra-hosts").hidden =
          state.egressProfile !== "custom" && state.egressProfile !== "project_allowlist";
      });
    });
    q("#wa-custom-hosts").addEventListener("input", (ev) => {
      state.customAllowlist = ev.target.value;
    });

    const racePill = q("#wa-race-pill");
    racePill.addEventListener("click", () => {
      state.raceMode = !state.raceMode;
      racePill.classList.toggle("active", state.raceMode);
      q("#wa-extra-race").hidden = !state.raceMode;
      updateLaunchButtonLabel();
    });
    q("#wa-model-input").addEventListener("input", (ev) => {
      state.model = ev.target.value;
    });
    q("#wa-composer").addEventListener("submit", (ev) => {
      ev.preventDefault();
      submitLaunch();
    });

    q("#wa-fleet-filters").querySelectorAll("[data-ff]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.fleetFilter = btn.getAttribute("data-ff");
        q("#wa-fleet-filters")
          .querySelectorAll("[data-ff]")
          .forEach((b) => b.classList.toggle("active", b === btn));
        renderFleetGrid();
      });
    });

    q("#wa-drawer-backdrop").addEventListener("click", () => {
      state.drawerOpen = false;
      renderAuditDrawer(state.runs.get(state.selectedRunId));
    });
    document.addEventListener("keydown", (ev) => {
      if (ev.key !== "Escape") return;
      if (demoMenu && !demoMenu.hidden) demoMenu.hidden = true;
      if (state.drawerOpen) {
        state.drawerOpen = false;
        renderAuditDrawer(state.runs.get(state.selectedRunId));
      }
    });
  }

  function renderViewVisibility() {
    const fleetPane = q("#wa-fleet-pane");
    const inspPane = q("#wa-inspector-pane");
    if (fleetPane) fleetPane.hidden = state.viewMode !== "fleet";
    if (inspPane) inspPane.hidden = state.viewMode !== "inspector";
    renderCommandBarState();
  }

  function renderCommandBarState() {
    const fleetBtn = q("#wa-mode-fleet");
    const inspBtn = q("#wa-mode-inspector");
    if (fleetBtn) {
      fleetBtn.textContent = state.runs.size ? `Fleet (${state.runs.size})` : "Fleet";
      fleetBtn.classList.toggle("active", state.viewMode === "fleet");
    }
    if (inspBtn) inspBtn.classList.toggle("active", state.viewMode === "inspector");
  }

  function renderCliDots() {
    const el = q("#wa-cli-dots");
    if (!el || !state.providers) return;
    const esc = D().esc;
    const pills = state.providers.providers.map(
      (p) =>
        `<span class="wa-cli-pill ${p.ready ? "ready" : ""}" title="${esc(p.binary_path || "not installed")} · ${esc(p.auth_source)}"><span class="wa-dot"></span>${esc(p.id)}</span>`
    );
    pills.push(
      `<span class="wa-cli-pill ${state.providers.gh_authenticated ? "ready" : ""}" title="Local git/gh auth"><span class="wa-dot"></span>gh</span>`
    );
    el.innerHTML = pills.join("");
  }

  function renderProviderSelect() {
    const sel = q("#wa-provider-sel");
    const modelInput = q("#wa-model-input");
    if (!sel) return;
    const esc = D().esc;
    const list = (state.providers && state.providers.providers) || [
      { id: "claude", default_model: "claude-sonnet-4-5" },
      { id: "codex", default_model: "gpt-5.2-codex" },
      { id: "opencode", default_model: "opencode/default" },
    ];
    sel.innerHTML = list
      .map((p) => `<option value="${esc(p.id)}" ${p.id === state.provider ? "selected" : ""}>${esc(p.id)}</option>`)
      .join("");
    if (modelInput && !modelInput.value) modelInput.value = state.model;
    sel.onchange = () => {
      state.provider = sel.value;
      const found = list.find((p) => p.id === state.provider);
      if (found) {
        state.model = found.default_model;
        if (modelInput) modelInput.value = state.model;
      }
    };
  }

  async function submitLaunch() {
    const errEl = q("#wa-launch-error");
    const promptEl = q("#wa-prompt");
    const lines = (promptEl.value || "").split("\n").map((s) => s.trim()).filter(Boolean);
    if (lines.length === 0) {
      errEl.textContent = "Enter at least one task prompt to spawn an isolated worktree.";
      return;
    }
    errEl.textContent = "";
    const customHosts = (state.customAllowlist || "").split(",").map((s) => s.trim()).filter(Boolean);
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
            { provider: q("#wa-race-provider-b").value, model: q("#wa-race-model-b").value },
          ]
        : [],
    };
    const res = await apiJson("/api/walkaway/launch", { method: "POST", body: JSON.stringify(body) });
    if (res.error) {
      errEl.textContent = res.error;
      return;
    }
    promptEl.value = "";
    updateLaunchButtonLabel();
    if (Array.isArray(res.runs) && res.runs.length > 0) {
      for (const r of res.runs) state.runs.set(r.id, r);
      updateGlobalBadges();
      renderCommandBarState();
      showToast(`Launched ${res.runs.length} bounded worktree run${res.runs.length > 1 ? "s" : ""}`);
      if (res.runs.length === 1) await selectRun(res.runs[0].id, true);
      else renderFleetGrid();
    }
  }

  async function launchDemoPreset(kind) {
    const body = D().DEMO_PRESETS[kind];
    if (!body) return;
    const res = await apiJson("/api/walkaway/launch", { method: "POST", body: JSON.stringify(body) });
    if (res.error) return showToast(`Launch error: ${res.error}`);
    if (Array.isArray(res.runs) && res.runs.length > 0) {
      for (const r of res.runs) state.runs.set(r.id, r);
      updateGlobalBadges();
      renderCommandBarState();
      if (kind === "load") {
        setViewMode("fleet");
        showToast("Launched 10 parallel worktree streams");
      } else {
        await selectRun(res.runs[0].id, true);
      }
    }
  }

  function renderFleetGrid() {
    const statsEl = q("#wa-fleet-stats");
    const gridEl = q("#wa-fleet-grid");
    if (!gridEl) return;
    const all = Array.from(state.runs.values()).sort((a, b) => (b.updated_ms || 0) - (a.updated_ms || 0));
    if (statsEl) statsEl.innerHTML = D().renderFleetStatsHtml(all);

    const filtered = all.filter((r) => {
      if (state.fleetFilter === "attention") return r.state === "FUSE_BLOWN" || r.state === "FAILED";
      if (state.fleetFilter === "running") return r.state === "RUNNING" || r.state === "RESUMED";
      if (state.fleetFilter === "completed") return r.state === "COMPLETED";
      return true;
    });

    if (filtered.length === 0) {
      gridEl.innerHTML = `<div class="wa-empty">
        <strong>${all.length === 0 ? "Launch bounded agents and walk away" : "No runs match this filter"}</strong>
        <span>${all.length === 0 ? "Each task gets an isolated Git worktree, a hard recode-kernel spend fuse, an orbd egress boundary, and a shareable Proof Card." : "Switch filters above or start a new run."}</span>
      </div>`;
      return;
    }

    gridEl.innerHTML = filtered.map((r) => D().renderFleetCardHtml(r)).join("");
    gridEl.querySelectorAll("[data-open-run]").forEach((card) => {
      card.addEventListener("click", (ev) => {
        if (ev.target.closest("button")) return;
        selectRun(card.getAttribute("data-open-run"), true);
      });
    });
    gridEl.querySelectorAll("[data-card-audit]").forEach((btn) => {
      btn.addEventListener("click", async (ev) => {
        ev.stopPropagation();
        state.drawerOpen = true;
        await selectRun(btn.getAttribute("data-card-audit"), true);
        renderAuditDrawer(state.runs.get(state.selectedRunId));
      });
    });
    gridEl.querySelectorAll("[data-quick-bump]").forEach((btn) => {
      btn.addEventListener("click", async (ev) => {
        ev.stopPropagation();
        await bumpRun(btn.getAttribute("data-quick-bump"), { bump_delta_usd: 2 });
      });
    });
  }

  /** Targeted Fleet Card DOM patch on SSE ticks — avoids rebuilding the entire grid at 40Hz. */
  function patchFleetGridMetrics(runIds) {
    const gridEl = q("#wa-fleet-grid");
    const statsEl = q("#wa-fleet-stats");
    if (!gridEl) return;
    if (statsEl) statsEl.innerHTML = D().renderFleetStatsHtml(Array.from(state.runs.values()));
    for (const id of runIds) {
      const run = state.runs.get(id);
      const card = gridEl.querySelector(`[data-open-run="${CSS.escape(id)}"]`);
      if (!run || !card) continue;
      const fuse = run.fuse || {};
      const blown = run.state === "FUSE_BLOWN";
      const numEl = card.querySelector('[data-role="card-fuse-num"]');
      const barEl = card.querySelector('[data-role="card-fuse-bar"]');
      const sparkEl = card.querySelector('[data-role="card-fuse-spark"]');
      const egrEl = card.querySelector('[data-role="card-egress"]');
      if (numEl) numEl.innerHTML = `${D().esc(D().formatMicroUsd(fuse.spent_micro_usd))} <span class="wa-fuse-cap">/ ${D().esc(D().formatMicroUsd(fuse.cap_micro_usd))}</span>`;
      if (barEl) barEl.value = D().spendPct(fuse);
      if (sparkEl) sparkEl.innerHTML = D().renderSparklineSvg(fuse.spend_ticks_micro_usd, fuse.cap_micro_usd, blown);
      if (egrEl) {
        egrEl.textContent = D().formatEgressPill(run);
        egrEl.classList.toggle("alert", (run.egress_blocked || 0) > 0 || (run.gate_blocked || 0) > 0);
      }
    }
  }

  async function bumpRun(runId, payload) {
    const res = await apiJson(`/api/walkaway/runs/${encodeURIComponent(runId)}/resume`, {
      method: "POST",
      body: JSON.stringify(payload),
    });
    if (res.error) return showToast(`Resume refused: ${res.error}`);
    if (res.run) {
      const prev = state.runs.get(runId);
      if (prev && prev.fuse && res.run.fuse) {
        if ((prev.fuse.spent_micro_usd || 0) > (res.run.fuse.spent_micro_usd || 0)) {
          res.run.fuse.spent_micro_usd = prev.fuse.spent_micro_usd;
        }
        if ((prev.fuse.spend_ticks_micro_usd || []).length > (res.run.fuse.spend_ticks_micro_usd || []).length) {
          res.run.fuse.spend_ticks_micro_usd = prev.fuse.spend_ticks_micro_usd;
        }
      }
      if (prev && prev.state === "COMPLETED") {
        res.run.state = "COMPLETED";
        res.run.proof_card = prev.proof_card || res.run.proof_card;
      }
      state.runs.set(runId, res.run);
      showToast("Hard cap raised — resuming worktree from checkpoint");
      if (state.viewMode === "fleet") renderFleetGrid();
      else renderInspector();
    }
  }

  function renderInspector() {
    const pane = q("#wa-inspector-pane");
    if (!pane) return;
    const run = state.selectedRunId ? state.runs.get(state.selectedRunId) : null;
    if (!run) {
      pane.innerHTML = `<div class="wa-empty"><strong>No run selected</strong><button type="button" class="wa-btn" id="wa-empty-back">← Back to Fleet</button></div>`;
      pane.querySelector("#wa-empty-back").addEventListener("click", () => setViewMode("fleet"));
      return;
    }

    pane.innerHTML = P().renderInspectorHtml(run, state.activeTab, (state.transcripts.get(run.id) || []).length);
    pane.querySelector("#wa-back-fleet").addEventListener("click", () => setViewMode("fleet"));
    pane.querySelector("#wa-open-audit").addEventListener("click", () => {
      state.drawerOpen = !state.drawerOpen;
      renderAuditDrawer(run);
    });
    pane.querySelector("#wa-archive-run").addEventListener("click", async () => {
      await apiJson(`/api/walkaway/runs/${encodeURIComponent(run.id)}`, { method: "DELETE" });
      state.runs.delete(run.id);
      state.selectedRunId = state.runs.keys().next().value || null;
      updateGlobalBadges();
      setViewMode("fleet");
      showToast("Archived run & pruned isolated Git worktree");
    });

    pane.querySelectorAll("[data-bump-usd]").forEach((btn) => {
      btn.addEventListener("click", () => bumpRun(run.id, { bump_delta_usd: Number(btn.getAttribute("data-bump-usd")) }));
    });
    const customBtn = pane.querySelector("#wa-custom-bump-btn");
    if (customBtn) {
      customBtn.addEventListener("click", () => {
        const val = parseFloat((pane.querySelector("#wa-custom-bump") || {}).value);
        if (Number.isFinite(val) && val > 0) bumpRun(run.id, { new_cap_usd: val });
      });
    }

    pane.querySelectorAll("[data-tab]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        state.activeTab = btn.getAttribute("data-tab");
        if (state.activeTab === "diff") {
          const diff = await apiJson(`/api/walkaway/runs/${encodeURIComponent(run.id)}/diff`, { method: "GET" });
          if (diff && !diff.error) state.diffs.set(run.id, diff);
        }
        pane.querySelectorAll("[data-tab]").forEach((b) => b.classList.toggle("active", b === btn));
        renderInspectorTabBody();
      });
    });

    renderInspectorTabBody();
    renderAuditDrawer(run);
  }

  /** Targeted DOM patch on SSE ticks — preserves all input focus and scroll positions. */
  function patchInspectorLiveChrome() {
    const pane = q("#wa-inspector-pane");
    const run = state.selectedRunId ? state.runs.get(state.selectedRunId) : null;
    if (!pane || !run) return;
    const fuse = run.fuse || {};
    const tripped = run.state === "FUSE_BLOWN" || fuse.tripped;
    const fuseText = pane.querySelector('[data-role="insp-fuse-text"]');
    const fuseBar = pane.querySelector('[data-role="insp-fuse-bar"]');
    const fuseSpark = pane.querySelector('[data-role="insp-fuse-spark"]');
    const egressBtn = pane.querySelector('[data-role="insp-egress"]');
    if (fuseText) fuseText.textContent = D().formatFuseHeader(fuse);
    if (fuseBar) fuseBar.value = D().spendPct(fuse);
    if (fuseSpark) fuseSpark.innerHTML = D().renderSparklineSvg(fuse.spend_ticks_micro_usd, fuse.cap_micro_usd, tripped);
    if (egressBtn) {
      egressBtn.textContent = D().formatEgressPill(run);
      egressBtn.classList.toggle("alert", (run.egress_blocked || 0) > 0 || (run.gate_blocked || 0) > 0);
    }
  }

  function renderInspectorTabBody() {
    const body = q("#wa-tab-body");
    const run = state.selectedRunId ? state.runs.get(state.selectedRunId) : null;
    if (!body || !run) return;
    if (state.activeTab === "proof") {
      P().renderProofCardPanel(body, run, authHeaders(false), {
        onToast: showToast,
        onFinish: (id, payload) =>
          apiJson(`/api/walkaway/runs/${encodeURIComponent(id)}/finish`, {
            method: "POST",
            body: JSON.stringify(payload),
          }),
        onPickWinner: async (winnerId) => {
          const res = await apiJson(`/api/walkaway/runs/${encodeURIComponent(winnerId)}/pick-winner`, {
            method: "POST",
          });
          if (res.run) {
            showToast("Winner kept & losing worktree pruned");
            await loadRuns();
          }
        },
      });
    } else if (state.activeTab === "diff") {
      const diff = state.diffs.get(run.id);
      const lines = diff && diff.diff_text ? diff.diff_text.split("\n") : ["No worktree diff recorded yet."];
      P().mountVirtualizedLines(body, lines, (line) =>
        line.startsWith("+") && !line.startsWith("+++")
          ? "diff-add"
          : line.startsWith("-") && !line.startsWith("---")
          ? "diff-del"
          : line.startsWith("@@")
          ? "diff-hunk"
          : ""
      );
    } else {
      P().mountVirtualizedLines(body, state.transcripts.get(run.id) || [], (l) => (l && l.stream ? l.stream : ""));
    }
  }

  function renderAuditDrawer(run) {
    const drawerEl = q("#wa-audit-drawer");
    const backdrop = q("#wa-drawer-backdrop");
    if (!drawerEl || !D()) return;
    if (backdrop) backdrop.hidden = !state.drawerOpen || !run;
    D().renderDrawer(
      drawerEl,
      {
        open: state.drawerOpen,
        run,
        entries: (run && state.audits.get(run.id)) || [],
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
        onQuery: (qry) => {
          state.drawerQuery = qry;
          renderAuditDrawer(run);
        },
        onOverride: async ({ source, target, scope }) => {
          const res = await apiJson(`/api/walkaway/runs/${encodeURIComponent(run.id)}/override`, {
            method: "POST",
            body: JSON.stringify({ source, target, scope }),
          });
          if (res.run) {
            state.runs.set(run.id, res.run);
            showToast(`Applied ${scope.replace(/_/g, " ")} override for ${target}`);
            await selectRun(run.id, false);
          }
        },
      }
    );
  }

  function mount(rootEl, getToken) {
    state.rootEl = rootEl;
    state.getToken = getToken;
    state.rootEl.innerHTML = D().renderShellHtml({
      capPresets: CAP_PRESETS,
      egressProfiles: EGRESS_PROFILES,
      capUsd: state.capUsd,
      egressProfile: state.egressProfile,
      raceModelB: state.raceModelB,
    });
    bindShellEvents();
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
