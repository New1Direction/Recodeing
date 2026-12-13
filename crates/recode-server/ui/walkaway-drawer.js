"use strict";
// Inspectable Egress & Gate Audit Drawer + pure telemetry/virtualization helpers.
// Exported as UMD so Node.js unit tests can verify filtering, spend fuse math, and virtualization.

(function (root, factory) {
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.RecodeWalkAwayDrawer = api;
})(typeof globalThis !== "undefined" ? globalThis : this, () => {
  function formatMicroUsd(micro) {
    if (typeof micro !== "number" || !Number.isFinite(micro)) return "unknown";
    const centsTotal = Math.floor(Math.max(0, micro) / 10000);
    const dollars = Math.floor(centsTotal / 100);
    const cents = centsTotal % 100;
    return `$${dollars}.${String(cents).padStart(2, "0")}`;
  }

  function formatFuseHeader(fuse) {
    if (!fuse) return "$0.00 / $0.00 HARD CAP";
    const spent = formatMicroUsd(fuse.spent_micro_usd);
    const cap = formatMicroUsd(fuse.cap_micro_usd);
    return `${spent} / ${cap} HARD CAP`;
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
    return {
      start,
      end,
      totalHeight: totalItems * rh,
      offsetY: start * rh,
    };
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
    return {
      critical,
      spendTicks: Array.from(latestSpendByRun.values()),
      outputByRun,
    };
  }

  function renderSparklineSvg(ticks, capMicroUsd, tripped) {
    const pts = Array.isArray(ticks) && ticks.length > 0 ? ticks : [0];
    const maxVal = Math.max(capMicroUsd || 1, ...pts, 1);
    const w = 96;
    const h = 24;
    const coords = pts.map((v, i) => {
      const x = pts.length === 1 ? w : (i / (pts.length - 1)) * w;
      const y = h - Math.min(1, Math.max(0, v / maxVal)) * (h - 4) - 2;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    });
    const stroke = tripped ? "#f59e0b" : "#38bdf8";
    return `<svg width="${w}" height="${h}" viewBox="0 0 ${w} ${h}" aria-label="Spend burn sparkline">
      <polyline fill="none" stroke="${stroke}" stroke-width="2" points="${coords.join(" ")}" />
    </svg>`;
  }

  function esc(s) {
    return String(s == null ? "" : s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function renderDrawer(container, state, callbacks) {
    if (!container) return;
    if (!state.open || !state.run) {
      container.hidden = true;
      return;
    }
    container.hidden = false;
    const filtered = filterAuditEntries(state.entries, state.filter, state.query);
    const filters = ["ALL", "ALLOWED", "BLOCKED", "GATED"];

    container.innerHTML = `
      <div class="wa-drawer-head">
        <div>
          <strong>Audit Drawer · ${esc(state.run.egress_profile)}</strong>
          <div class="wa-muted">${esc(formatEgressPill(state.run))}</div>
        </div>
        <button type="button" class="wa-btn" data-action="close-drawer">Close</button>
      </div>
      <div style="padding:10px 16px;border-bottom:1px solid rgba(148,163,184,0.16);display:flex;flex-direction:column;gap:8px;">
        <div class="wa-pills">
          ${filters
            .map(
              (f) =>
                `<button type="button" class="wa-pill-btn ${state.filter === f ? "selected" : ""}" data-filter="${f}">${f}</button>`
            )
            .join("")}
        </div>
        <input class="wa-input" type="search" placeholder="Filter host, method, command…" value="${esc(state.query)}" data-action="search-audit" />
      </div>
      <div class="wa-drawer-list">
        ${
          filtered.length === 0
            ? `<div class="wa-muted">No matching audit events yet.</div>`
            : filtered
                .slice()
                .reverse()
                .map((e) => {
                  const ts = e.timestamp_ms ? new Date(e.timestamp_ms).toLocaleTimeString() : "";
                  const canOverride = e.verdict === "BLOCKED" || e.verdict === "GATED";
                  const portText = e.port ? `:${e.port}` : "";
                  return `<div class="wa-audit-row ${esc(e.verdict)}">
                    <div class="wa-run-item-top">
                      <span><strong>${esc(e.verdict)}</strong> · <code>${esc(e.source)}</code></span>
                      <span class="wa-muted">${esc(ts)}</span>
                    </div>
                    <div><code>${esc(e.method)} ${esc(e.target)}${esc(portText)}</code></div>
                    <div class="wa-muted">${esc(e.reason)}${e.override_scope ? ` · override: ${esc(e.override_scope)}` : ""}</div>
                    ${
                      canOverride
                        ? `<div class="wa-row">
                            <button type="button" class="wa-btn warn" data-override-scope="allow_once" data-source="${esc(e.source)}" data-target="${esc(e.target)}">Allow once</button>
                            <button type="button" class="wa-btn primary" data-override-scope="allow_for_run" data-source="${esc(e.source)}" data-target="${esc(e.target)}">Allow for this run</button>
                          </div>`
                        : ""
                    }
                  </div>`;
                })
                .join("")
        }
      </div>
    `;

    const closeBtn = container.querySelector('[data-action="close-drawer"]');
    if (closeBtn) closeBtn.addEventListener("click", () => callbacks.onClose());

    container.querySelectorAll("[data-filter]").forEach((btn) => {
      btn.addEventListener("click", () => callbacks.onFilter(btn.getAttribute("data-filter")));
    });

    const search = container.querySelector('[data-action="search-audit"]');
    if (search) {
      search.addEventListener("input", (ev) => callbacks.onQuery(ev.target.value));
    }

    container.querySelectorAll("[data-override-scope]").forEach((btn) => {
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
    formatMicroUsd,
    formatFuseHeader,
    formatEgressPill,
    filterAuditEntries,
    computeVirtualWindow,
    coalesceEventBatch,
    renderSparklineSvg,
    renderDrawer,
  };
});
