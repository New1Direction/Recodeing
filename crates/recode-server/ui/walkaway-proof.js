"use strict";
// Pressings Proof Card, Inspector Header, Embedded Diff + Retina PNG Preview,
// Climb Race Comparison, Virtualized Diff/Stream Viewer, and One-Button Finish Line.

(function (root, factory) {
  if (typeof module === "object" && module.exports) module.exports = factory(require("./dollars.js"));
  else root.RecodeWalkAwayProof = factory(root.RecodeDollars);
})(typeof globalThis !== "undefined" ? globalThis : this, (dollars) => {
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

  /** The fuse of a run after `fuse` arrived. Events can come in the wrong order, and a cost only grows, so of
      two numbers the larger is the later one. A cost that is now unknown is not replaced by a number. */
  function laterFuse(before, fuse) {
    if (!before || !fuse) return fuse;
    const isLater = typeof fuse.spent_micro_usd === "number" && before.spent_micro_usd > fuse.spent_micro_usd;
    const ticks = before.spend_ticks_micro_usd || [];
    const hasMore = ticks.length > (fuse.spend_ticks_micro_usd || []).length;
    return {
      ...fuse,
      spent_micro_usd: isLater ? before.spent_micro_usd : fuse.spent_micro_usd,
      spend_ticks_micro_usd: hasMore ? ticks : fuse.spend_ticks_micro_usd,
    };
  }

  /** What changes in a run that entered another state. Why it ended as it did is shown with it. A run at its limit
      says that in another way, and can go on. */
  function afterState(ev) {
    const hasEnded = ev.to === "FAILED" || ev.to === "COMPLETED";
    return hasEnded && ev.reason ? { state: ev.to, error_message: ev.reason } : { state: ev.to };
  }

  function renderInspectorHtml(run, activeTab, transcriptCount) {
    const drawer = window.RecodeWalkAwayDrawer;
    const fuse = run.fuse || {};
    const pct = drawer.spendPct(fuse);
    // The kernel also calls a fuse tripped when the cost is unknown. Only this state can be resumed.
    const tripped = run.state === "FUSE_BLOWN";
    const canGoOn = typeof fuse.spent_micro_usd === "number";
    const note = run.is_of_another
      ? "Another dashboard on this computer is at work on this run. Stop or discard it there."
      : run.error_message;
    const alertEgress = (run.egress_blocked || 0) > 0 || (run.gate_blocked || 0) > 0;
    const diffLabel = run.proof_card ? ` (+${run.proof_card.diff_added} / -${run.proof_card.diff_removed})` : "";
    return `
      <header class="wa-inspector-head">
        <div>
          <div class="wa-row">
            <button type="button" class="wa-btn ghost sm" id="wa-back-fleet">← Fleet</button>
            <span class="wa-status ${esc(run.state)}" data-role="insp-state">${esc(run.state.replace("_", " "))}</span>
            <span class="wa-muted wa-mono">${esc(run.provider)}/${esc(run.model)}</span>
          </div>
          <h2 class="wa-inspector-title">${esc(run.title)}</h2>
          <div class="wa-muted wa-mono">${esc(run.branch)}</div>
        </div>
        <div class="wa-row">
          <button type="button" class="wa-egress-pill ${alertEgress ? "alert" : ""}" id="wa-open-audit" data-role="insp-egress">
            ${esc(drawer.formatEgressPill(run))}
          </button>
          <button type="button" class="wa-btn danger-ghost sm" id="wa-archive-run" ${run.is_of_another ? "disabled" : ""}>Archive &amp; Prune</button>
        </div>
      </header>

      <div class="wa-fuse-hero ${tripped ? "tripped" : ""}" data-role="insp-fuse-hero">
        <span class="wa-fuse-num" data-role="insp-fuse-text">${esc(drawer.formatFuseHeader(fuse))}</span>
        <progress class="wa-fuse-progress" data-role="insp-fuse-bar" max="100" value="${pct}" aria-label="Spend cap utilization"></progress>
        <span data-role="insp-fuse-spark">${drawer.renderSparklineSvg(fuse.spend_ticks_micro_usd, fuse.cap_micro_usd, tripped)}</span>
      </div>

      ${
        tripped
          ? `<div class="wa-fuse-alert" role="alert">
              <div>
                <h3>SPEND FUSE TRIPPED — CLEAN KERNEL HALT</h3>
                <p>Stopped at <strong>${esc(dollars.text(fuse.spent_micro_usd))}</strong> / ${esc(dollars.text(fuse.cap_micro_usd, "exact"))} · Last tool: <span class="wa-mono">${esc(run.last_tool_call || "none")}</span> · Checkpoint persisted.</p>
              </div>
              ${canGoOn ? `<div class="wa-row">
                <button type="button" class="wa-btn warn sm" data-bump-usd="2">+$2 &amp; Resume</button>
                <button type="button" class="wa-btn warn sm" data-bump-usd="5">+$5 &amp; Resume</button>
                <input class="wa-input wa-input-cap" id="wa-custom-bump" type="number" step="0.05" min="0.05" placeholder="New $" />
                <button type="button" class="wa-btn primary sm" id="wa-custom-bump-btn">Resume</button>
              </div>` : `<p>What it cost is not known, so it cannot go on. Its work is in its folder.</p>`}
            </div>`
          : note
            ? `<p class="wa-muted" role="alert">${esc(note)}</p>`
            : ""
      }

      <div class="wa-tabs">
        <div class="wa-tab-list">
          <button type="button" class="wa-tab-btn ${activeTab === "proof" ? "active" : ""}" data-tab="proof">Proof Card</button>
          <button type="button" class="wa-tab-btn ${activeTab === "diff" ? "active" : ""}" data-tab="diff">Inline Diff${esc(diffLabel)}</button>
          <button type="button" class="wa-tab-btn ${activeTab === "logs" ? "active" : ""}" data-tab="logs">Live Stream (${transcriptCount})</button>
        </div>
      </div>

      <div id="wa-tab-body"></div>
    `;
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

  async function copyProofCardPng(runId, authHeaders, saveToDisk, notify) {
    try {
      const resp = await fetch(`/api/walkaway/runs/${encodeURIComponent(runId)}/proof-card.png`, {
        headers: authHeaders,
      });
      if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
      const buf = await resp.arrayBuffer();
      const filename = `recode-proof-${runId}.png`;

      const handlers = window.webkit && window.webkit.messageHandlers;
      const nativeBridge = handlers && (handlers.recodeWindow || handlers.recodeShell);
      if (nativeBridge && typeof nativeBridge.postMessage === "function") {
        const base64 = await arrayBufferToBase64(buf);
        nativeBridge.postMessage({
          action: saveToDisk ? "saveProofCardPng" : "copyProofCardPng",
          base64,
          filename,
        });
        if (notify) notify(saveToDisk ? `Saved ${filename}` : "Copied retina Proof Card PNG to clipboard");
        return true;
      }

      const blob = new Blob([buf], { type: "image/png" });
      if (!saveToDisk && navigator.clipboard && window.ClipboardItem) {
        await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
        if (notify) notify("Copied 1200×675 Proof Card PNG to clipboard");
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
      if (notify) notify(`Downloaded ${filename}`);
      return true;
    } catch (err) {
      if (notify) notify(`Export failed: ${err.message || err}`);
      return false;
    }
  }

  function renderProofCardPanel(container, run, authHeaders, callbacks) {
    const card = run && run.proof_card;
    if (!card) {
      container.innerHTML = `<div class="wa-empty">
        <strong>Proof Card Pending</strong>
        <span>Auto-assembles in Pressings once this worktree finishes or trips its spend fuse.</span>
      </div>`;
      return;
    }

    const spend = `${dollars.text(card.spent_micro_usd)} / ${dollars.text(card.cap_micro_usd, "exact")}`;
    const egress = `${card.egress_allowed} ok · ${card.egress_blocked} blocked`;
    const tests = testsText(card.tests_status, card.tests_passed, card.tests_failed);
    const raceHtml = card.race ? renderRaceComparison(card.race) : "";
    const diffLines = (card.diff_excerpt || "").split("\n").filter(Boolean).slice(0, 14);
    const diffHtml = diffLines.length
      ? diffLines
          .map((line) => {
            const cls =
              line.startsWith("+") && !line.startsWith("+++")
                ? "diff-add"
                : line.startsWith("-") && !line.startsWith("---")
                ? "diff-del"
                : line.startsWith("@@")
                ? "diff-hunk"
                : "";
            return `<div class="wa-diff-line ${cls}">${esc(line)}</div>`;
          })
          .join("")
      : `<div class="wa-muted">No diff excerpt recorded.</div>`;
    // A folder without a repository has nowhere to push to.
    const [finishHtml, whereHtml] = run.in_folder
      ? [`<button type="button" class="wa-btn primary" data-finish="local">Bring the changes into the folder</button>`, "Made in a copy of its own"]
      : [
          `<button type="button" class="wa-btn primary" data-finish="pr">Commit → Push → Open PR</button>
            <button type="button" class="wa-btn" data-finish="local">Commit Locally</button>`,
          `Isolated branch <span class="wa-mono">${esc(card.branch)}</span>`,
        ];

    container.innerHTML = `
      <div class="wa-proof-surface">
        <div class="wa-card-top">
          <div>
            <div class="wa-section-label">Verified Pressings Receipt${card.pressing_id ? ` · ${esc(card.pressing_id)}` : ""}</div>
            <div class="wa-muted">${(card.changed_files || []).length} changed file(s) · +${card.diff_added} / -${card.diff_removed} lines · secret-scrubbed</div>
          </div>
          <div class="wa-row">
            <button type="button" class="wa-btn sm" data-action="preview-png">Preview PNG</button>
            <button type="button" class="wa-btn mint sm" data-action="copy-png">Copy Proof Card</button>
            <button type="button" class="wa-btn sm" data-action="save-png">Save PNG</button>
          </div>
        </div>

        <div class="wa-receipt-grid">
          <div class="wa-metric"><span class="wa-metric-k">Spend</span><span class="wa-metric-v">${esc(spend)}</span></div>
          <div class="wa-metric"><span class="wa-metric-k">Duration</span><span class="wa-metric-v">${esc(formatDuration(card.duration_ms))}</span></div>
          <div class="wa-metric"><span class="wa-metric-k">Tests</span><span class="wa-metric-v">${esc(tests)}</span></div>
          <div class="wa-metric"><span class="wa-metric-k">Egress (orbd)</span><span class="wa-metric-v">${esc(egress)}</span></div>
        </div>

        <div class="wa-png-preview-wrap" data-role="png-preview" hidden></div>

        ${raceHtml}

        <div>
          <div class="wa-section-label">Worktree Changes · ${(card.changed_files || []).map((f) => esc(f)).join(", ") || "none"}</div>
          <div class="wa-diff-preview">${diffHtml}</div>
        </div>

        <div class="wa-finish-bar">
          <div class="wa-row">
            ${finishHtml}
            <button type="button" class="wa-btn ghost" data-finish="dry">Preview Receipt</button>
          </div>
          <span class="wa-muted">${whereHtml}</span>
        </div>
        <pre class="wa-finish-log" data-role="finish-status"></pre>
      </div>
    `;

    container.querySelector('[data-action="copy-png"]').addEventListener("click", () => {
      copyProofCardPng(run.id, authHeaders, false, callbacks.onToast);
    });
    container.querySelector('[data-action="save-png"]').addEventListener("click", () => {
      copyProofCardPng(run.id, authHeaders, true, callbacks.onToast);
    });
    container.querySelector('[data-action="preview-png"]').addEventListener("click", async (ev) => {
      const btn = ev.currentTarget;
      const wrap = container.querySelector('[data-role="png-preview"]');
      if (!wrap.hidden) {
        wrap.hidden = true;
        btn.textContent = "Preview PNG";
        return;
      }
      btn.textContent = "Loading…";
      try {
        const resp = await fetch(`/api/walkaway/runs/${encodeURIComponent(run.id)}/proof-card.png`, {
          headers: authHeaders,
        });
        if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
        const buf = await resp.arrayBuffer();
        const b64 = await arrayBufferToBase64(buf);
        wrap.innerHTML = `<img class="wa-png-preview-img" alt="Shareable 1200x675 Proof Card PNG" />`;
        wrap.querySelector("img").src = `data:image/png;base64,${b64}`;
        wrap.hidden = false;
        btn.textContent = "Hide PNG";
      } catch (err) {
        btn.textContent = "Preview PNG";
        if (callbacks.onToast) callbacks.onToast(`Preview failed: ${err.message || err}`);
      }
    });

    container.querySelectorAll("[data-pick-winner]").forEach((btn) => {
      btn.addEventListener("click", () => callbacks.onPickWinner(btn.getAttribute("data-pick-winner")));
    });

    const finishEl = container.querySelector('[data-role="finish-status"]');
    container.querySelectorAll("[data-finish]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const mode = btn.getAttribute("data-finish");
        finishEl.textContent = "Running finish line…";
        const res = await callbacks.onFinish(run.id, {
          dry_run: mode === "dry",
          local_commit_only: mode === "local",
        });
        finishEl.textContent = res.error
          ? `Error: ${res.error}`
          : `${res.status_message}${res.commit_sha ? ` (${res.commit_sha})` : ""}${res.pr_url ? `\nPR: ${res.pr_url}` : ""}`;
      });
    });
  }

  /** Counts only where they are known: a run whose tests nobody counted is not "0 pass · 0 fail". */
  function testsText(status, passed, failed) {
    return passed || failed ? `${passed} pass · ${failed} fail` : status || "not tested";
  }

  /** What the project's tests said of one arm, and why when they said nothing. */
  function armTestsText(arm) {
    const status = { passed: "tests passed", failed: "tests failed" }[arm.check] || "not tested";
    const text = testsText(status, arm.tests_passed, arm.tests_failed);
    return arm.check_note ? `${text}: ${arm.check_note}` : text;
  }

  function renderRaceComparison(race) {
    const decided = (race.arms || []).some((arm) => arm.winner);
    const costDelta = dollars.change(race.cost_delta_micro_usd, "cents", "n/a");
    const latDelta =
      typeof race.latency_delta_ms === "number"
        ? `${race.latency_delta_ms >= 0 ? "+" : ""}${race.latency_delta_ms}ms`
        : "n/a";
    return `
      <div>
        <div class="wa-section-label">Climb Race Comparison · Cost Δ ${esc(costDelta)} · Latency Δ ${esc(latDelta)}</div>
        <div class="wa-race-grid">
          ${(race.arms || [])
            .map((arm) => {
              const score = typeof arm.climb_score === "number" ? `${arm.climb_score.toFixed(1)}` : "–";
              const btnLabel = arm.winner
                ? "Keep Winner & Prune Loser"
                : decided
                ? "Pick This Arm Instead"
                : "Pick This Arm";
              const crown = arm.check === "passed" || arm.check === "failed" ? "Winner" : "Winner, untested";
              const btnClass = arm.winner ? "wa-btn mint sm" : "wa-btn sm";
              return `<div class="wa-race-arm ${arm.winner ? "winner" : ""}">
                <div class="wa-card-top">
                  <div>
                    <strong>${esc(arm.provider)} / ${esc(arm.model)}</strong>
                    <div class="wa-muted">${esc(dollars.text(arm.spent_micro_usd))} · ${esc(formatDuration(arm.duration_ms))} · +${arm.diff_added}/-${arm.diff_removed}</div>
                  </div>
                  <div class="wa-row">
                    <span class="wa-score-big">${esc(score)}</span>
                    ${arm.winner ? `<span class="wa-status COMPLETED">${crown}</span>` : ""}
                  </div>
                </div>
                <div class="wa-card-foot">
                  <span class="wa-muted">${esc(armTestsText(arm))}</span>
                  <button type="button" class="${btnClass}" data-pick-winner="${esc(arm.run_id)}">${btnLabel}</button>
                </div>
              </div>`;
            })
            .join("")}
        </div>
      </div>
    `;
  }

  /** Virtualized inline diff/transcript renderer for P4 smoothness on 10+ streams (CSP-safe CSSOM). */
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
        viewport.clientHeight || 460,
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

  return { afterState, laterFuse, renderInspectorHtml, copyProofCardPng, renderProofCardPanel, mountVirtualizedLines };
});
