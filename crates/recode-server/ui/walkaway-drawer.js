"use strict";
// What Background runs is drawn with: the list of the runs, the numbers of each, and the panel with what was allowed and
// blocked. Also a module of Node, for the tests.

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
    return `${formatMicroUsd(spent)} of ${formatCap(cap)}`;
  }

  /** What of the network a run used, and what was refused. */
  function formatEgressPill(run) {
    const { egress_allowed: allowed = 0, egress_blocked: blocked = 0, gate_blocked: refused = 0 } = run || {};
    const parts = [];
    if (allowed > 0) parts.push(`${allowed} request${allowed === 1 ? "" : "s"} allowed`);
    if (blocked > 0) parts.push(`${blocked} blocked`);
    if (refused > 0) parts.push(`${refused} command${refused === 1 ? "" : "s"} refused`);
    return parts.join(", ") || "Nothing blocked";
  }

  const wasRefused = (run) => (run.egress_blocked || 0) > 0 || (run.gate_blocked || 0) > 0;

  /** The agents that a run can use, by the name of their program. */
  const AGENTS = { recode: "Recodeing", codex: "Codex", claude: "Claude Code", opencode: "OpenCode" };

  function agentName(run) {
    if (run.provider === "fixture") return "Example";
    const name = AGENTS[run.provider] || run.provider || "Unknown agent";
    return run.model ? `${name}, ${run.model}` : name;
  }

  /** How a run stands, in the words that Home uses. */
  const standing = (state) => globalThis.RecodeHomeRuns?.standing(state) ?? String(state || "unknown").toLowerCase().replaceAll("_", " ");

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
    const stroke = tripped ? "var(--amber)" : "var(--mint)";
    return `<svg width="${w}" height="${h}" viewBox="0 0 ${w} ${h}" aria-hidden="true">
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
      prompt: "Look through the dependencies",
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
      tasks: Array.from({ length: 10 }, (_, i) => `Example task ${i + 1}`),
      spend_cap_usd: 5.0,
      egress_profile: "offline",
      provider: "fixture",
      model: "demo-load",
      fixture: { scenario: "stream_load", total_steps: 4, step_cost_micro_usd: 5000, step_delay_ms: 100, stream_chunks: 160 },
    },
  };

  function renderShellHtml(cfg) {
    return `
      <section id="wa-fleet-pane">
        <header class="secondary-head">
          <div>
            <h1>Background runs</h1>
            <p>Hand over a task with a spending limit, close the window, and read the result later.</p>
          </div>
          <div class="secondary-actions wa-menu-wrap">
            <button type="button" class="wa-btn" id="wa-demo-trigger" aria-haspopup="true">Examples</button>
            <div class="wa-dropdown" id="wa-demo-menu" hidden>
              <button type="button" class="wa-dropdown-item" data-demo="fuse">
                <strong>Stop at the limit</strong>
                <span>It may spend $0.10, stops there, and goes on when you add more</span>
              </button>
              <button type="button" class="wa-dropdown-item" data-demo="egress">
                <strong>Blocked websites and commands</strong>
                <span>See what was refused, and allow it</span>
              </button>
              <button type="button" class="wa-dropdown-item" data-demo="race">
                <strong>Two models, one task</strong>
                <span>Compare what they did and keep one</span>
              </button>
              <button type="button" class="wa-dropdown-item" data-demo="load">
                <strong>Ten at once</strong>
                <span>Ten tasks, each in a copy of its own</span>
              </button>
            </div>
          </div>
        </header>

        <form class="wa-composer-card" id="wa-composer">
          <div class="wa-composer-top">
            <textarea class="wa-composer-prompt" id="wa-prompt" aria-label="What should be done?" placeholder="What should be done? Each line is a task of its own, in its own copy of the project."></textarea>
          </div>
          <div class="wa-composer-bar">
            <div class="wa-composer-controls">
              <div class="wa-seg" role="group" aria-label="Spending limit">
                <span class="wa-ctrl-prefix">Limit</span>
                ${cfg.capPresets.map((v) => `<button type="button" class="wa-cap-btn ${v === cfg.capUsd ? "active" : ""}" data-cap="${v}">$${v}</button>`).join("")}
                <input class="wa-inline-num" id="wa-cap-custom" type="number" step="0.05" min="0.05" placeholder="Other" aria-label="Another limit, in dollars" />
              </div>
              <div class="wa-seg" role="group" aria-label="Network">
                <span class="wa-ctrl-prefix">Network</span>
                ${cfg.egressProfiles.map((p) => `<button type="button" class="wa-egress-btn ${p.id === cfg.egressProfile ? "active" : ""}" data-egress="${p.id}">${p.label}</button>`).join("")}
              </div>
              <select class="wa-select" id="wa-provider-sel" aria-label="Which agent"></select>
              <button type="button" class="wa-toggle-pill" id="wa-race-pill">Compare two models</button>
            </div>
            <button type="submit" class="wa-btn primary" id="wa-launch-btn">Start <span class="wa-kbd">⌘⏎</span></button>
          </div>
          <div class="wa-composer-extra" id="wa-extra-hosts" hidden>
            <span class="wa-ctrl-prefix">Websites it may reach</span>
            <input class="wa-input wa-input-grow" id="wa-custom-hosts" type="text" aria-label="Websites it may reach" placeholder="docs.rs, api.stripe.com" />
          </div>
          <div class="wa-composer-extra" id="wa-extra-race" hidden>
            <span class="wa-ctrl-prefix">Model</span>
            <input class="wa-input wa-input-grow" id="wa-model-input" aria-label="First model" placeholder="Its own choice" />
            <span class="wa-ctrl-prefix">against</span>
            <select class="wa-select" id="wa-race-provider-b" aria-label="Second agent">
              ${Object.entries(AGENTS).map(([id, name]) => `<option value="${id}">${name}</option>`).join("")}
            </select>
            <input class="wa-input wa-input-grow" id="wa-race-model-b" aria-label="Second model" placeholder="Its own choice" />
          </div>
          <div class="wa-error-banner" id="wa-launch-error" role="alert"></div>
        </form>
        <p class="wa-here"><span id="wa-cli-dots"></span> <button type="button" class="pill-btn" id="wa-refresh-cli">Look again</button></p>

        <div class="wa-fleet-head" id="wa-fleet-head" hidden>
          <div class="wa-fleet-stats" id="wa-fleet-stats"></div>
          <div class="wa-seg" id="wa-fleet-filters" role="group" aria-label="Which runs">
            <button type="button" class="wa-seg-btn active" data-ff="all">All</button>
            <button type="button" class="wa-seg-btn" data-ff="attention">Needs you</button>
            <button type="button" class="wa-seg-btn" data-ff="running">Working</button>
            <button type="button" class="wa-seg-btn" data-ff="completed">Finished</button>
          </div>
        </div>
        <div class="wa-fleet-grid" id="wa-fleet-grid"></div>
      </section>

      <section id="wa-inspector-pane" hidden></section>

      <div class="wa-drawer-backdrop" id="wa-drawer-backdrop" hidden></div>
      <aside class="wa-drawer" id="wa-audit-drawer" aria-label="What was allowed and blocked" hidden></aside>
      <div class="wa-toast" id="wa-toast" role="status" hidden></div>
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
      <span><strong>${running}</strong> working</span>
      <span><strong>${blown}</strong> at the limit</span>
      <span><strong>${done}</strong> finished</span>
      <span>Spent <strong>${esc(formatMicroUsd(total))}</strong>${unknown && known.length ? ` + ${unknown} unknown` : ""}</span>
    `;
  }

  function renderFleetCardHtml(r) {
    const fuse = r.fuse || {};
    const pct = spendPct(fuse);
    const blown = r.state === "FUSE_BLOWN";
    const canGoOn = blown && typeof fuse.spent_micro_usd === "number";
    const diffStat = r.proof_card ? `, +${r.proof_card.diff_added} −${r.proof_card.diff_removed}` : "";
    return `<article class="wa-fleet-card ${blown ? "blown" : ""}" data-open-run="${esc(r.id)}" tabindex="0" role="button">
      <div class="wa-card-top">
        <div class="wa-card-title">${esc(r.title)}</div>
        <span class="wa-status ${esc(r.state)}">${esc(standing(r.state))}</span>
      </div>
      <div class="wa-card-sub">${esc(agentName(r))}${esc(diffStat)}${r.race_id ? ", one of two" : ""}</div>
      <div class="wa-fuse-row">
        <span class="wa-fuse-num" data-role="card-fuse-num">${esc(formatMicroUsd(fuse.spent_micro_usd))} <span class="wa-fuse-cap">of ${esc(formatCap(fuse.cap_micro_usd))}</span></span>
        <progress class="wa-fuse-progress" data-role="card-fuse-bar" max="100" value="${pct}" aria-label="How much of the limit is spent"></progress>
        <span data-role="card-fuse-spark">${renderSparklineSvg(fuse.spend_ticks_micro_usd, fuse.cap_micro_usd, blown)}</span>
      </div>
      <div class="wa-card-foot">
        <button type="button" class="wa-egress-pill ${wasRefused(r) ? "alert" : ""}" data-card-audit="${esc(r.id)}" data-role="card-egress">${esc(formatEgressPill(r))}</button>
        ${canGoOn ? `<button type="button" class="wa-btn sm" data-quick-bump="${esc(r.id)}">Add $2 and go on</button>` : ""}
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
    const filters = { ALL: "All", ALLOWED: "Allowed", BLOCKED: "Blocked", GATED: "Refused commands" };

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
          <input class="wa-input wa-drawer-search" type="search" placeholder="Website or command" aria-label="Find a website or a command" data-action="search-audit" />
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

    container.querySelector('[data-role="drawer-title"]').textContent = "What was allowed and blocked";
    container.querySelector('[data-role="drawer-sub"]').textContent = formatEgressPill(state.run);
    const searchEl = container.querySelector('[data-action="search-audit"]');
    if (document.activeElement !== searchEl) searchEl.value = state.query || "";

    const filtersEl = container.querySelector('[data-role="drawer-filters"]');
    filtersEl.innerHTML = Object.entries(filters)
      .map(([id, name]) => `<button type="button" class="wa-seg-btn ${state.filter === id ? "active" : ""}" data-filter="${id}">${name}</button>`)
      .join("");
    filtersEl.querySelectorAll("[data-filter]").forEach((btn) => {
      btn.addEventListener("click", () => callbacks.onFilter(btn.getAttribute("data-filter")));
    });

    const filtered = filterAuditEntries(state.entries, state.filter, state.query);
    const listEl = container.querySelector('[data-role="drawer-list"]');
    if (filtered.length === 0) {
      listEl.innerHTML = `<div class="wa-muted">${(state.entries || []).length === 0 ? "It has not used the network, and no command was refused." : "Nothing like that."}</div>`;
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
            <strong>${esc({ ALLOWED: "Allowed", BLOCKED: "Blocked", GATED: "Refused" }[e.verdict] || e.verdict)}</strong>
            <span class="wa-muted">${esc(ts)}</span>
          </div>
          <div class="wa-mono">${esc(e.method)} ${esc(e.target)}${esc(portText)}</div>
          <div class="wa-muted">${esc(e.reason)}${e.override_scope ? `. You allowed it: ${esc(String(e.override_scope).replaceAll("_", " "))}` : ""}</div>
          ${
            canOverride
              ? `<div class="wa-row">
                  <button type="button" class="wa-btn sm" data-override-scope="allow_once" data-source="${esc(e.source)}" data-target="${esc(e.target)}">Allow once</button>
                  <button type="button" class="wa-btn sm" data-override-scope="allow_for_run" data-source="${esc(e.source)}" data-target="${esc(e.target)}">Allow for this run</button>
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
    wasRefused,
    agentName,
    standing,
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
