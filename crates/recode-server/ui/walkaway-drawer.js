"use strict";
// Inspectable Egress & Gate Audit Drawer + pure telemetry, virtualization, and Fleet/Shell templates.
// Exported as UMD so Node.js unit tests can verify filtering, spend fuse math, and virtualization.

(function (root, factory) {
  if (typeof module === "object" && module.exports) module.exports = factory(require("./dollars.js"));
  else root.RecodeWalkAwayDrawer = factory(root.RecodeDollars);
})(typeof globalThis !== "undefined" ? globalThis : this, (dollars) => {
  function esc(s) {
    return String(s == null ? "" : s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  const formatMicroUsd = (micro) => dollars.text(micro);
  const formatCap = (micro) => dollars.text(micro, "exact");

  function spendPct(fuse) {
    if (!fuse || !fuse.cap_micro_usd || typeof fuse.spent_micro_usd !== "number") return 0;
    return Math.min(100, Math.round((fuse.spent_micro_usd / fuse.cap_micro_usd) * 100));
  }

  function formatFuseHeader(fuse) {
    const { spent_micro_usd: spent, cap_micro_usd: cap } = fuse || {};
    return `${formatMicroUsd(spent)} / ${formatCap(cap)} HARD CAP`;
  }

  function formatEgressPill(run) {
    if (!run) return "orbd: 0 allowed · 0 blocked";
    const base = `orbd: ${run.egress_allowed || 0} allowed · ${run.egress_blocked || 0} blocked`;
    return run.gate_blocked > 0 ? `${base} · ${run.gate_blocked} gated` : base;
  }

  function filterAuditEntries(entries, verdictFilter, query) {
    const vf = (verdictFilter || "ALL").toUpperCase();
    const q = (query || "").trim().toLowerCase();
    return (entries || []).filter((e) => {
      if (vf !== "ALL" && String(e.verdict || "").toUpperCase() !== vf) return false;
      if (!q) return true;
      const hay = `${e.source || ""} ${e.target || ""} ${e.method || ""} ${e.reason || ""}`.toLowerCase();
      return hay.includes(q);
    });
  }

  /** Pure virtualized slice calculator for P4 10+ stream transcript/diff views. */
  function computeVirtualWindow(totalItems, scrollTop, viewportHeight, rowHeight, overscan) {
    const rh = Math.max(1, rowHeight || 20);
    const ov = Math.max(0, overscan == null ? 10 : overscan);
    const visibleCount = Math.ceil((viewportHeight || 360) / rh);
    const rawStart = Math.floor((scrollTop || 0) / rh);
    const start = Math.max(0, rawStart - ov);
    const end = Math.min(totalItems, rawStart + visibleCount + ov);
    return { start, end, totalHeight: totalItems * rh, offsetY: start * rh };
  }

  /** Coalesce bursty RunEvents on a 16ms-33ms UI frame without dropping critical state events. */
  function coalesceEventBatch(events) {
    const critical = [];
    const latestSpendByRun = new Map();
    const outputByRun = new Map();
    for (const ev of events || []) {
      if (!ev || !ev.type) continue;
      if (ev.type === "spend_tick") {
        latestSpendByRun.set(ev.run_id, ev);
      } else if (ev.type === "output_chunk") {
        let arr = outputByRun.get(ev.run_id);
        if (!arr) {
          arr = [];
          outputByRun.set(ev.run_id, arr);
        }
        if (arr.length < 200) arr.push(ev);
      } else {
        critical.push(ev);
      }
    }
    return { critical, spendTicks: Array.from(latestSpendByRun.values()), outputByRun };
  }

  function renderSparklineSvg(ticks, capMicroUsd, tripped) {
    const pts = Array.isArray(ticks) ? ticks : [];
    const maxVal = Math.max(capMicroUsd || 1, ...pts, 1);
    const w = 88;
    const h = 22;
    const coords = pts.map((v, i) => {
      const x = pts.length === 1 ? w : (i / (pts.length - 1)) * w;
      const y = h - Math.min(1, Math.max(0, v / maxVal)) * (h - 4) - 2;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    });
    const stroke = tripped ? "#f59e0b" : "#4ade80";
    return `<svg width="${w}" height="${h}" viewBox="0 0 ${w} ${h}" aria-label="Spend burn sparkline">
      ${coords.length ? `<polyline fill="none" stroke="${stroke}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" points="${coords.join(" ")}" />` : ""}
    </svg>`;
  }

  const DEMO_PRESETS = {
    fuse: {
      prompt: "Refactor retry middleware safely",
      spend_cap_usd: 0.1,
      egress_profile: "offline",
      provider: "fixture",
      model: "demo-loop",
      fixture: { scenario: "runaway_loop", total_steps: 5, step_cost_micro_usd: 30000, step_delay_ms: 380 },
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
        step_delay_ms: 300,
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
          model: "sonnet",
          fixture: { scenario: "race_arm", total_steps: 3, step_cost_micro_usd: 25000, step_delay_ms: 260, climb_score_hint: 95.5 },
        },
        {
          provider: "codex",
          model: "gpt-6.2-sol",
          fixture: { scenario: "race_arm", total_steps: 3, step_cost_micro_usd: 40000, step_delay_ms: 380, climb_score_hint: 83.0 },
        },
      ],
    },
    load: {
      tasks: Array.from({ length: 10 }, (_, i) => `Parallel bounded stream #${i + 1}`),
      spend_cap_usd: 5.0,
      egress_profile: "offline",
      provider: "fixture",
      model: "demo-load",
      fixture: { scenario: "stream_load", total_steps: 4, step_cost_micro_usd: 5000, step_delay_ms: 100, stream_chunks: 160 },
    },
  };

  function renderShellHtml(cfg) {
    return `
      <div class="wa-shell">
        <header class="wa-cmdbar">
          <div class="wa-cmdbar-left">
            <div class="wa-seg" role="tablist">
              <button type="button" class="wa-seg-btn active" id="wa-mode-fleet">Fleet</button>
              <button type="button" class="wa-seg-btn" id="wa-mode-inspector">Inspector</button>
            </div>
            <div class="wa-cli-dots" id="wa-cli-dots"></div>
          </div>
          <div class="wa-cmdbar-right">
            <button type="button" class="wa-btn ghost sm" id="wa-refresh-cli" title="Re-detect local claude/codex/opencode CLIs">↻</button>
            <div class="wa-menu-wrap">
              <button type="button" class="wa-btn sm" id="wa-demo-trigger">Try Demo ▾</button>
              <div class="wa-dropdown" id="wa-demo-menu" hidden>
                <button type="button" class="wa-dropdown-item" data-demo="fuse">
                  <strong>Runaway Spend Fuse ($0.10)</strong>
                  <span>Trips cleanly at $0.09, then bumps &amp; resumes</span>
                </button>
                <button type="button" class="wa-dropdown-item" data-demo="egress">
                  <strong>orbd Egress Block + Gate</strong>
                  <span>Live 403 block, gate clip &amp; Audit Drawer override</span>
                </button>
                <button type="button" class="wa-dropdown-item" data-demo="race">
                  <strong>2× Climb Model Race</strong>
                  <span>Parallel worktrees scored + retina Proof Card</span>
                </button>
                <button type="button" class="wa-dropdown-item" data-demo="load">
                  <strong>10-Stream Parallel Load</strong>
                  <span>10 simultaneous worktrees with coalesced stream</span>
                </button>
              </div>
            </div>
            <button type="button" class="wa-btn primary sm" id="wa-toggle-composer">+ New Run</button>
          </div>
        </header>

        <div class="wa-canvas" id="wa-canvas">
          <div class="wa-container">
            <section id="wa-fleet-pane">
              <form class="wa-composer-card" id="wa-composer">
                <div class="wa-composer-top">
                  <textarea class="wa-composer-prompt" id="wa-prompt" placeholder="Describe a task — or paste multiple lines to launch parallel isolated Git worktrees…"></textarea>
                </div>
                <div class="wa-composer-bar">
                  <div class="wa-composer-controls">
                    <div class="wa-ctrl-chip" aria-label="Hard spend cap">
                      <span class="wa-ctrl-prefix">Cap</span>
                      ${cfg.capPresets.map((v) => `<button type="button" class="wa-cap-btn ${v === cfg.capUsd ? "active" : ""}" data-cap="${v}">$${v}</button>`).join("")}
                      <input class="wa-inline-num" id="wa-cap-custom" type="number" step="0.05" min="0.05" placeholder="$…" aria-label="Custom USD cap" />
                    </div>
                    <div class="wa-ctrl-chip" aria-label="orbd egress profile">
                      <span class="wa-ctrl-prefix">Egress</span>
                      ${cfg.egressProfiles.map((p) => `<button type="button" class="wa-egress-btn ${p.id === cfg.egressProfile ? "active" : ""}" data-egress="${p.id}">${p.label}</button>`).join("")}
                    </div>
                    <select class="wa-select" id="wa-provider-sel" aria-label="Provider"></select>
                    <button type="button" class="wa-toggle-pill" id="wa-race-pill">2× Race</button>
                  </div>
                  <button type="submit" class="wa-btn primary" id="wa-launch-btn">Launch <span class="wa-kbd">⌘⏎</span></button>
                </div>
                <div class="wa-composer-extra" id="wa-extra-hosts" hidden>
                  <span class="wa-ctrl-prefix">Allowlist</span>
                  <input class="wa-input wa-input-grow" id="wa-custom-hosts" type="text" placeholder="Comma-separated bare hosts (e.g. api.stripe.com, docs.rs)" />
                </div>
                <div class="wa-composer-extra" id="wa-extra-race" hidden>
                  <span class="wa-ctrl-prefix">Arm A Model</span>
                  <input class="wa-input wa-input-grow" id="wa-model-input" placeholder="Model ID" />
                  <span class="wa-ctrl-prefix">Arm B</span>
                  <select class="wa-select" id="wa-race-provider-b">
                    <option value="recode">recode</option>
                    <option value="codex">codex</option>
                    <option value="claude">claude</option>
                    <option value="opencode">opencode</option>
                  </select>
                  <input class="wa-input wa-input-grow" id="wa-race-model-b" placeholder="Model ID" />
                </div>
                <div class="wa-error-banner" id="wa-launch-error"></div>
              </form>

              <div class="wa-fleet-head">
                <div class="wa-fleet-stats" id="wa-fleet-stats"></div>
                <div class="wa-seg" id="wa-fleet-filters">
                  <button type="button" class="wa-seg-btn active" data-ff="all">All</button>
                  <button type="button" class="wa-seg-btn" data-ff="attention">Needs Action</button>
                  <button type="button" class="wa-seg-btn" data-ff="running">Running</button>
                  <button type="button" class="wa-seg-btn" data-ff="completed">Completed</button>
                </div>
              </div>
              <div class="wa-fleet-grid" id="wa-fleet-grid"></div>
            </section>

            <section id="wa-inspector-pane" hidden></section>
          </div>
        </div>

        <div class="wa-drawer-backdrop" id="wa-drawer-backdrop" hidden></div>
        <aside class="wa-drawer" id="wa-audit-drawer" hidden></aside>
        <div class="wa-toast" id="wa-toast" role="status" hidden></div>
      </div>
    `;
  }

  function renderFleetStatsHtml(all) {
    const running = all.filter((r) => r.state === "RUNNING" || r.state === "RESUMED").length;
    const blown = all.filter((r) => r.state === "FUSE_BLOWN").length;
    const done = all.filter((r) => r.state === "COMPLETED").length;
    const known = all.map((r) => r.fuse && r.fuse.spent_micro_usd).filter((spent) => typeof spent === "number");
    const unknown = all.length - known.length;
    const total = unknown && !known.length ? null : known.reduce((sum, spent) => sum + spent, 0);
    return `
      <span><strong>${running}</strong> running</span>
      <span><strong>${blown}</strong> fuse tripped</span>
      <span><strong>${done}</strong> ready</span>
      <span>Total spend <strong>${esc(formatMicroUsd(total))}</strong>${unknown && known.length ? ` + ${unknown} unknown` : ""}</span>
    `;
  }

  function renderFleetCardHtml(r) {
    const fuse = r.fuse || {};
    const pct = spendPct(fuse);
    const blown = r.state === "FUSE_BLOWN";
    const canGoOn = blown && typeof fuse.spent_micro_usd === "number";
    const alertEgress = (r.egress_blocked || 0) > 0 || (r.gate_blocked || 0) > 0;
    const diffStat = r.proof_card ? `+${r.proof_card.diff_added} / -${r.proof_card.diff_removed}` : "";
    return `<article class="wa-fleet-card ${blown ? "blown" : ""}" data-open-run="${esc(r.id)}">
      <div class="wa-card-top">
        <div class="wa-card-title">${esc(r.title)}</div>
        <span class="wa-status ${esc(r.state)}">${esc(r.state.replace("_", " "))}</span>
      </div>
      <div class="wa-card-sub">
        <span>${esc(r.provider)}/${esc(r.model)}</span>
        ${r.race_id ? `<span class="wa-race-chip">2× Climb Race</span>` : ""}
        ${diffStat ? `<span class="wa-mono">${esc(diffStat)}</span>` : ""}
      </div>
      <div class="wa-fuse-row">
        <span class="wa-fuse-num" data-role="card-fuse-num">${esc(formatMicroUsd(fuse.spent_micro_usd))} <span class="wa-fuse-cap">/ ${esc(formatCap(fuse.cap_micro_usd))}</span></span>
        <progress class="wa-fuse-progress" data-role="card-fuse-bar" max="100" value="${pct}"></progress>
        <span data-role="card-fuse-spark">${renderSparklineSvg(fuse.spend_ticks_micro_usd, fuse.cap_micro_usd, blown)}</span>
      </div>
      <div class="wa-card-foot">
        <button type="button" class="wa-egress-pill ${alertEgress ? "alert" : ""}" data-card-audit="${esc(r.id)}" data-role="card-egress">${esc(formatEgressPill(r))}</button>
        ${
          canGoOn
            ? `<button type="button" class="wa-btn warn sm" data-quick-bump="${esc(r.id)}">+$2 &amp; Resume</button>`
            : `<span class="wa-muted">Inspect →</span>`
        }
      </div>
    </article>`;
  }

  /** Render Audit Drawer without clobbering search input focus during live SSE updates. */
  function renderDrawer(container, state, callbacks) {
    if (!container) return;
    container._waCallbacks = callbacks;
    if (!state.open || !state.run) {
      container.hidden = true;
      return;
    }
    container.hidden = false;
    const filters = ["ALL", "ALLOWED", "BLOCKED", "GATED"];

    if (!container.querySelector(".wa-drawer-list")) {
      container.innerHTML = `
        <div class="wa-drawer-head">
          <div>
            <strong data-role="drawer-title"></strong>
            <div class="wa-muted" data-role="drawer-sub"></div>
          </div>
          <button type="button" class="wa-btn ghost sm" data-action="close-drawer">Close</button>
        </div>
        <div class="wa-drawer-controls">
          <div class="wa-seg" data-role="drawer-filters"></div>
          <input class="wa-input wa-drawer-search" type="search" placeholder="Filter host, method, command…" data-action="search-audit" />
        </div>
        <div class="wa-drawer-list" data-role="drawer-list"></div>
      `;
      container.querySelector('[data-action="close-drawer"]').addEventListener("click", () => {
        if (container._waCallbacks) container._waCallbacks.onClose();
      });
      container.querySelector('[data-action="search-audit"]').addEventListener("input", (ev) => {
        if (container._waCallbacks) container._waCallbacks.onQuery(ev.target.value);
      });
    }

    container.querySelector('[data-role="drawer-title"]').textContent = `Audit · ${state.run.egress_profile}`;
    container.querySelector('[data-role="drawer-sub"]').textContent = formatEgressPill(state.run);
    const searchEl = container.querySelector('[data-action="search-audit"]');
    if (document.activeElement !== searchEl) searchEl.value = state.query || "";

    const filtersEl = container.querySelector('[data-role="drawer-filters"]');
    filtersEl.innerHTML = filters
      .map(
        (f) =>
          `<button type="button" class="wa-seg-btn ${state.filter === f ? "active" : ""}" data-filter="${f}">${f}</button>`
      )
      .join("");
    filtersEl.querySelectorAll("[data-filter]").forEach((btn) => {
      btn.addEventListener("click", () => callbacks.onFilter(btn.getAttribute("data-filter")));
    });

    const filtered = filterAuditEntries(state.entries, state.filter, state.query);
    const listEl = container.querySelector('[data-role="drawer-list"]');
    if (filtered.length === 0) {
      listEl.innerHTML = `<div class="wa-muted">No matching egress or gate events yet.</div>`;
      return;
    }

    listEl.innerHTML = filtered
      .slice()
      .reverse()
      .map((e) => {
        const ts = e.timestamp_ms ? new Date(e.timestamp_ms).toLocaleTimeString() : "";
        const canOverride = e.verdict === "BLOCKED" || e.verdict === "GATED";
        const portText = e.port ? `:${e.port}` : "";
        return `<div class="wa-audit-row ${esc(e.verdict)}">
          <div class="wa-card-top">
            <span><strong>${esc(e.verdict)}</strong> · <span class="wa-mono">${esc(e.source)}</span></span>
            <span class="wa-muted">${esc(ts)}</span>
          </div>
          <div class="wa-mono">${esc(e.method)} ${esc(e.target)}${esc(portText)}</div>
          <div class="wa-muted">${esc(e.reason)}${e.override_scope ? ` · override: ${esc(e.override_scope)}` : ""}</div>
          ${
            canOverride
              ? `<div class="wa-row">
                  <button type="button" class="wa-btn warn sm" data-override-scope="allow_once" data-source="${esc(e.source)}" data-target="${esc(e.target)}">Allow once</button>
                  <button type="button" class="wa-btn mint sm" data-override-scope="allow_for_run" data-source="${esc(e.source)}" data-target="${esc(e.target)}">Allow for run</button>
                </div>`
              : ""
          }
        </div>`;
      })
      .join("");

    listEl.querySelectorAll("[data-override-scope]").forEach((btn) => {
      btn.addEventListener("click", () => {
        callbacks.onOverride({
          source: btn.getAttribute("data-source"),
          target: btn.getAttribute("data-target"),
          scope: btn.getAttribute("data-override-scope"),
        });
      });
    });
  }

  return {
    esc,
    spendPct,
    formatMicroUsd,
    formatCap,
    formatFuseHeader,
    formatEgressPill,
    filterAuditEntries,
    computeVirtualWindow,
    coalesceEventBatch,
    renderSparklineSvg,
    DEMO_PRESETS,
    renderShellHtml,
    renderFleetStatsHtml,
    renderFleetCardHtml,
    renderDrawer,
  };
});
