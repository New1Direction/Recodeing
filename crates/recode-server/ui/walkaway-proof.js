"use strict";
// Pressings Proof Card, Climb Race Comparison, Retina PNG Clipboard Export,
// Virtualized Inline Diff Viewer, and One-Button Commit -> Push -> Open PR Finish Line.

(function (root, factory) {
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.RecodeWalkAwayProof = api;
})(typeof globalThis !== "undefined" ? globalThis : this, () => {
  function esc(s) {
    return String(s == null ? "" : s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function formatDuration(ms) {
    if (typeof ms !== "number" || !Number.isFinite(ms)) return "0ms";
    if (ms < 1000) return `${ms}ms`;
    if (ms < 60000) return `${(ms / 1000).toFixed(1)}s`;
    const s = Math.floor(ms / 1000);
    return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`;
  }

  function formatMicroUsd(micro) {
    if (typeof micro !== "number" || !Number.isFinite(micro)) return "unknown";
    const cents = Math.floor(Math.max(0, micro) / 10000);
    return `$${Math.floor(cents / 100)}.${String(cents % 100).padStart(2, "0")}`;
  }

  async function arrayBufferToBase64(buf) {
    const bytes = new Uint8Array(buf);
    let binary = "";
    const step = 0x8000;
    for (let i = 0; i < bytes.length; i += step) {
      binary += String.fromCharCode.apply(null, bytes.subarray(i, i + step));
    }
    return btoa(binary);
  }

  /** Fetch secret-scrubbed retina PNG and copy to macOS native pasteboard (or Web Clipboard / download). */
  async function copyProofCardPng(runId, authHeaders, saveToDisk, statusEl) {
    try {
      if (statusEl) statusEl.textContent = "Rendering secret-scrubbed PNG…";
      const resp = await fetch(`/api/walkaway/runs/${encodeURIComponent(runId)}/proof-card.png`, {
        headers: authHeaders,
      });
      if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
      const buf = await resp.arrayBuffer();
      const filename = `recode-proof-${runId}.png`;

      // Prefer native macOS WKWebView pasteboard/save bridge when running inside Field.
      const handlers = window.webkit && window.webkit.messageHandlers;
      const nativeBridge = handlers && (handlers.recodeWindow || handlers.recodeShell);
      if (nativeBridge && typeof nativeBridge.postMessage === "function") {
        const base64 = await arrayBufferToBase64(buf);
        nativeBridge.postMessage({
          action: saveToDisk ? "saveProofCardPng" : "copyProofCardPng",
          base64,
          filename,
        });
        if (statusEl) {
          statusEl.textContent = saveToDisk
            ? `Saved ${filename}`
            : "Copied retina Proof Card PNG to macOS clipboard";
        }
        return true;
      }

      const blob = new Blob([buf], { type: "image/png" });
      if (!saveToDisk && navigator.clipboard && window.ClipboardItem) {
        await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
        if (statusEl) statusEl.textContent = "Copied retina Proof Card PNG to clipboard";
        return true;
      }

      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = filename;
      document.body.appendChild(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(url), 4000);
      if (statusEl) statusEl.textContent = `Downloaded ${filename}`;
      return true;
    } catch (err) {
      if (statusEl) statusEl.textContent = `Export failed: ${err.message || err}`;
      return false;
    }
  }

  function renderProofCardPanel(container, run, authHeaders, callbacks) {
    const card = run && run.proof_card;
    if (!card) {
      container.innerHTML = `<div class="wa-muted">Proof Card will auto-assemble in Pressings when this run finishes or trips its spend fuse.</div>`;
      return;
    }

    const spend = `${formatMicroUsd(card.spent_micro_usd)} / ${formatMicroUsd(card.cap_micro_usd)}`;
    const egress = `${card.egress_allowed} allowed · ${card.egress_blocked} blocked`;
    const tests = `${card.tests_status} (${card.tests_passed} pass / ${card.tests_failed} fail)`;
    const raceHtml = card.race ? renderRaceComparison(card.race) : "";

    container.innerHTML = `
      <div class="wa-proof-card">
        <div class="wa-header-top">
          <div>
            <div class="wa-label wa-label-accent">Pressings Verified Proof Card</div>
            <strong class="wa-heading-md">${esc(card.title)}</strong>
            <div class="wa-muted">Branch <code>${esc(card.branch)}</code> · ${esc(card.provider)}/${esc(card.model)}${card.pressing_id ? ` · Pressing <code>${esc(card.pressing_id)}</code>` : ""}</div>
          </div>
          <div class="wa-row">
            <button type="button" class="wa-btn primary" data-action="copy-png">Copy Proof Card</button>
            <button type="button" class="wa-btn" data-action="save-png">Save PNG</button>
          </div>
        </div>
        <div class="wa-muted" data-role="copy-status"></div>
        <div class="wa-receipt-strip">
          <div class="wa-receipt-tile"><small>Spend (Kernel Cap)</small><strong>${esc(spend)}</strong></div>
          <div class="wa-receipt-tile"><small>Duration</small><strong>${esc(formatDuration(card.duration_ms))}</strong></div>
          <div class="wa-receipt-tile"><small>Tests</small><strong>${esc(tests)}</strong></div>
          <div class="wa-receipt-tile"><small>Egress (orbd)</small><strong>${esc(egress)}</strong></div>
        </div>
        ${raceHtml}
        <div>
          <div class="wa-label wa-label-spaced">Changed Files (${(card.changed_files || []).length}) · +${card.diff_added} / -${card.diff_removed}</div>
          <div class="wa-pills">
            ${(card.changed_files || []).map((f) => `<span class="wa-chip"><code>${esc(f)}</code></span>`).join("") || `<span class="wa-muted">No files modified</span>`}
          </div>
        </div>
        <div class="wa-finish-section">
          <div class="wa-label wa-label-spaced">One-Button Finish Line</div>
          <div class="wa-row">
            <button type="button" class="wa-btn primary" data-finish="pr">Commit → Push → Open PR</button>
            <button type="button" class="wa-btn" data-finish="local">Commit Locally</button>
            <button type="button" class="wa-btn" data-finish="dry">Dry-Run Receipt</button>
          </div>
          <pre class="wa-muted wa-finish-status" data-role="finish-status"></pre>
        </div>
      </div>
    `;

    const statusEl = container.querySelector('[data-role="copy-status"]');
    const copyBtn = container.querySelector('[data-action="copy-png"]');
    if (copyBtn) copyBtn.addEventListener("click", () => copyProofCardPng(run.id, authHeaders, false, statusEl));
    const saveBtn = container.querySelector('[data-action="save-png"]');
    if (saveBtn) saveBtn.addEventListener("click", () => copyProofCardPng(run.id, authHeaders, true, statusEl));

    container.querySelectorAll("[data-pick-winner]").forEach((btn) => {
      btn.addEventListener("click", () => callbacks.onPickWinner(btn.getAttribute("data-pick-winner")));
    });

    const finishEl = container.querySelector('[data-role="finish-status"]');
    container.querySelectorAll("[data-finish]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const mode = btn.getAttribute("data-finish");
        if (finishEl) finishEl.textContent = "Running finish line…";
        const res = await callbacks.onFinish(run.id, {
          dry_run: mode === "dry",
          local_commit_only: mode === "local",
        });
        if (finishEl) {
          finishEl.textContent = res.error
            ? `Error: ${res.error}`
            : `${res.status_message}${res.pr_url ? `\nPR: ${res.pr_url}` : ""}`;
        }
      });
    });
  }

  function renderRaceComparison(race) {
    const costDelta =
      typeof race.cost_delta_micro_usd === "number"
        ? `${race.cost_delta_micro_usd < 0 ? "-" : "+"}${formatMicroUsd(Math.abs(race.cost_delta_micro_usd))}`
        : "n/a";
    const latDelta =
      typeof race.latency_delta_ms === "number" ? `${race.latency_delta_ms >= 0 ? "+" : ""}${race.latency_delta_ms}ms` : "n/a";
    return `
      <div>
        <div class="wa-label wa-label-accent">Climb Race Comparison · Cost Δ ${esc(costDelta)} · Latency Δ ${esc(latDelta)}</div>
        <div class="wa-race-grid">
          ${(race.arms || [])
            .map((arm) => {
              const score = typeof arm.climb_score === "number" ? `${arm.climb_score.toFixed(1)}/100` : "pending";
              return `<div class="wa-race-arm ${arm.winner ? "winner" : ""}">
                <div class="wa-run-item-top">
                  <strong>${esc(arm.provider)}/${esc(arm.model)}</strong>
                  <span class="wa-state-tag ${arm.winner ? "COMPLETED" : "RUNNING"}">${arm.winner ? "WINNER" : score}</span>
                </div>
                <div class="wa-muted">Climb: <strong>${esc(score)}</strong> · Spend: ${esc(formatMicroUsd(arm.spent_micro_usd))} · ${esc(formatDuration(arm.duration_ms))}</div>
                <div class="wa-muted">Tests: ${arm.tests_passed} pass / ${arm.tests_failed} fail · Diff: +${arm.diff_added} / -${arm.diff_removed}</div>
                <button type="button" class="wa-btn primary" data-pick-winner="${esc(arm.run_id)}">Pick Winner &amp; Discard Loser Worktree</button>
              </div>`;
            })
            .join("")}
        </div>
      </div>
    `;
  }

  /** Virtualized inline diff renderer for P4 smoothness on large worktree diffs (CSP-safe CSSOM). */
  function mountVirtualizedLines(container, lines, classifyLine) {
    const drawer = window.RecodeWalkAwayDrawer;
    const rowHeight = 20;
    container.innerHTML = `<div class="wa-virtual-viewport"><div class="wa-virtual-spacer"></div></div>`;
    const viewport = container.querySelector(".wa-virtual-viewport");
    const spacer = container.querySelector(".wa-virtual-spacer");
    if (!viewport || !spacer) return;
    spacer.style.height = `${lines.length * rowHeight}px`;

    function paint() {
      const win = drawer.computeVirtualWindow(
        lines.length,
        viewport.scrollTop,
        viewport.clientHeight || 400,
        rowHeight,
        12
      );
      const frag = document.createDocumentFragment();
      for (let i = win.start; i < win.end; i++) {
        const item = lines[i];
        const cls = classifyLine ? classifyLine(item) : "";
        const text = typeof item === "string" ? item : item.text || "";
        const row = document.createElement("div");
        row.className = cls ? `wa-virtual-line ${cls}` : "wa-virtual-line";
        row.style.top = `${i * rowHeight}px`;
        row.textContent = text;
        frag.appendChild(row);
      }
      spacer.replaceChildren(frag);
    }

    let raf = 0;
    viewport.addEventListener("scroll", () => {
      if (raf) return;
      raf = requestAnimationFrame(() => {
        raf = 0;
        paint();
      });
    });
    paint();
  }

  return {
    copyProofCardPng,
    renderProofCardPanel,
    mountVirtualizedLines,
  };
});
