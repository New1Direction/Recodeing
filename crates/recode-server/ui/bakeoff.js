"use strict";
// `⚡ 2x Parallel Bake-Off` UI (`bakeoff.js`) — Forks two isolated Git worktrees concurrently
// (e.g. Claude vs Gemini, or two design/architecture directions), renders live side-by-side
// interactive App Previews + verification/diff receipts, and brings what the chosen winner changed into the project.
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
    if (!res.ok) throw Object.assign(new Error(data.message || data.error || `HTTP ${res.status}`), { data });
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
  let pollTimer = null;

  function closeModal() {
    if (pollTimer) { clearInterval(pollTimer); pollTimer = null; }
    if (modalEl) { modalEl.remove(); modalEl = null; }
  }

  function setIco(el, iconName, label, size = 13) {
    if (typeof globalThis.rcSetIconText === "function") {
      return globalThis.rcSetIconText(el, iconName, label, size);
    }
    el.textContent = label;
    return el;
  }

  function say(statusBanner, ...what) {
    statusBanner.replaceChildren(...what);
    statusBanner.hidden = false;
  }

  /** What came into the project, what did not, and how to undo it. */
  function keptSummary(name, done) {
    const files = (count) => `${count} file${count === 1 ? "" : "s"}`;
    const { files_applied: written = 0, files_removed: removed = 0, not_applied: left, safety_checkpoint: copy } = done;
    const came = [written && `${files(written)} written`, removed && `${files(removed)} deleted`].filter(Boolean);
    const notes = [`Kept ${name}: ${came.join(", ") || "your files already have all that it changed"}.`];
    if (left?.count) {
      const named = left.names.map((file) => `\`${file}\``).join(", ");
      const more = left.count - left.names.length;
      notes.push(`Not taken over: ${named}${more > 0 ? ` and ${more} more` : ""}.`);
    }
    if (copy) notes.push(`To undo this, rewind to: ${done.safety_label || copy}`);
    return notes.join(" ");
  }

  /** `anyway` is what the server's answer called the files that the person changed as well. */
  async function keepVariant(bake, variant, statusBanner, arenaGrid, anyway) {
    const name = `Variant ${variant.side.toUpperCase()}`;
    try {
      const done = await api("POST", `/api/bakeoff/${encodeURIComponent(bake.id)}/apply`, { winner: variant.side, anyway });
      say(statusBanner, keptSummary(name, done));
    } catch (err) {
      if (!err.data?.applied) {
        say(statusBanner, `${name} was not kept: ${err.message}`);
        if (err.data?.anyway) {
          const replace = btn("Apply anyway", "button secondary btn-xs", async (b) => {
            b.disabled = true;
            await keepVariant(bake, variant, statusBanner, arenaGrid, err.data.anyway);
          }, "Replaces the files named here. Your versions are saved in a checkpoint first.");
          statusBanner.append(replace);
        }
        return;
      }
      say(statusBanner, `${keptSummary(name, err.data)} That it was kept could not be noted: ${err.message}`);
    }
    globalThis.RecodeAppCreator?.reloadPreview?.();
    await refreshBakeoff(bake.id, arenaGrid, statusBanner);
  }

  function buildVariantCard(bake, variant, statusBanner) {
    const card = make("div", "rc-bake-col");
    const head = make("div", "rc-bake-col-head");
    const titleBox = make("div", null);
    titleBox.append(
      make("strong", null, variant.spec?.label || `Variant ${variant.side.toUpperCase()}`),
      make(
        "div",
        "rebot-card-meta",
        `${variant.changes_unknown ? "Git cannot tell what changed. Seen last: " : ""}${variant.files_changed?.length || 0} file(s) · +${variant.insertions || 0} / -${variant.deletions || 0}${
          variant.duration_ms ? ` · ${(variant.duration_ms / 1000).toFixed(1)}s` : ""
        }`,
      ),
    );
    if (bake.note) titleBox.append(make("div", "rebot-card-meta", bake.note));

    const statusBadge = make(
      "span",
      `rc-live-pill ${variant.status === "RUNNING" ? "is-running" : "is-done"}`,
      variant.verified === true
        ? "✓ Verified"
        : variant.verified === false
          ? "✗ Check failed"
          : variant.status,
    );
    head.append(titleBox, statusBadge);

    const body = make("div", "rc-bake-stage");
    if (variant.has_web_preview) {
      // Bake-off previews load from the preview origin, like every live preview (ui/preview-origin.js).
      const path = `/api/bakeoff/${encodeURIComponent(bake.id)}/preview/${encodeURIComponent(variant.side)}/?t=${bake.created_unix}`;
      const target = globalThis.RecodePreviewOrigin.frameTarget(path, location, { hasSession: Boolean(token()) });
      if (target.error) {
        body.append(make("pre", "rc-bake-log", target.error));
      } else {
        const frame = make("iframe", "rc-bake-iframe");
        frame.title = `${variant.spec?.label || variant.side} Live Preview`;
        frame.setAttribute("sandbox", target.sandbox);
        frame.src = target.src;
        body.append(frame);
      }
    } else {
      const pre = make(
        "pre",
        "rc-bake-log",
        variant.log_tail
          || variant.changes_unknown
          || (variant.files_changed?.length
            ? `Changed files:\n• ${variant.files_changed.join("\n• ")}`
            : variant.status === "RUNNING"
              ? "Running isolated worktree agent…"
              : "Worktree ready."),
      );
      body.append(pre);
    }

    const foot = make("div", "rc-bake-col-foot");
    const isApplied = bake.applied_winner === variant.side;
    const keepBtn = btn(
      isApplied ? "✓ Applied to Workspace" : `✓ Keep Variant ${variant.side.toUpperCase()}`,
      isApplied ? "button secondary btn-xs" : "button primary btn-xs",
      async (b) => {
        b.disabled = true;
        await keepVariant(bake, variant, statusBanner, card.parentElement);
        b.disabled = false;
      },
    );
    keepBtn.disabled = variant.status === "RUNNING";

    const tourBtn = btn("Tour Branch", "button quiet btn-xs", () => {
      closeModal();
      globalThis.RecodeFileTour?.open?.(`HEAD..${variant.branch}`);
    });
    setIco(tourBtn, "compass", "Tour Branch", 13);

    const isElsewhere = bake.is_of_open_project === false;
    const elsewhere = make("span", "rebot-card-meta", `Of another project: ${bake.project_path}. Open that one to keep a variant.`);
    foot.append(isElsewhere ? elsewhere : keepBtn, tourBtn);
    card.append(head, body, foot);
    return card;
  }

  async function refreshBakeoff(id, arenaGrid, statusBanner) {
    if (!id || !arenaGrid) return;
    const data = await api("GET", `/api/bakeoff/${encodeURIComponent(id)}`).catch((err) => {
      statusBanner.textContent = `Bake-off error: ${err.message}`;
      statusBanner.hidden = false;
      statusBanner.dataset.refresh = "failed";
      return null;
    });
    if (!data || !data.bakeoff) return;
    if (statusBanner.dataset.refresh) {
      delete statusBanner.dataset.refresh;
      statusBanner.hidden = true;
    }
    const bake = data.bakeoff;
    // Avoid resetting live iframes while nothing changed in status
    const sig = `${bake.variant_a.changes_unknown || ""}:${bake.variant_b.changes_unknown || ""}:${bake.variant_a.status}:${bake.variant_a.files_changed.length}:${bake.variant_b.status}:${bake.variant_b.files_changed.length}:${bake.applied_winner || ""}:${bake.is_of_open_project}`;
    if (arenaGrid.dataset.sig === sig) return;
    arenaGrid.dataset.sig = sig;
    arenaGrid.replaceChildren(
      buildVariantCard(bake, bake.variant_a, statusBanner),
      buildVariantCard(bake, bake.variant_b, statusBanner),
    );
    if (bake.variant_a.status !== "RUNNING" && bake.variant_b.status !== "RUNNING" && pollTimer) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  }

  function openModal(prefillPrompt = "") {
    closeModal();
    const currentPrompt = prefillPrompt || document.getElementById("prompt")?.value?.trim() || "";
    const wrap = make("div", "rebot-sheet");
    const card = make("div", "rebot-sheet-card rc-bake-modal-card");
    const head = make("div", "rebot-sheet-head");
    const hTitle = make("h3", null);
    setIco(hTitle, "split", "2x Parallel Bake-Off (Side-by-Side Worktrees)", 16);
    head.append(
      hTitle,
      btn("Close", "button quiet btn-xs", closeModal, "Close"),
    );

    const intro = make(
      "p",
      "rebot-card-meta",
      "Run two isolated Git worktrees in parallel across different models or design directions ($0 platform markup), compare live previews & diffs side-by-side, and keep the winner in 1 click.",
    );

    const form = make("form", "rebot-form");
    const promptIn = make("textarea", "rebot-input");
    promptIn.rows = 2;
    promptIn.required = true;
    promptIn.value = currentPrompt;
    promptIn.placeholder = "Describe the UI, feature, or refactor to run across Variant A & Variant B…";

    const row = make("div", "orb-form-row");
    const provA = make("select", "rebot-input");
    for (const [val, label] of [
      ["", "Variant A: Active Default Model (Clean Craft)"],
      ["claude-agent", "Variant A: Claude Plan (claude-agent)"],
      ["gemini-agent", "Variant A: Gemini Plan (gemini-agent)"],
      ["chatgpt", "Variant A: ChatGPT Plan (chatgpt)"],
      ["local", "Variant A: Local Ollama / LM Studio"],
    ]) {
      const o = make("option", null, label);
      o.value = val;
      provA.append(o);
    }

    const provB = make("select", "rebot-input");
    for (const [val, label] of [
      ["gemini-agent", "Variant B: Gemini Plan (Bold Interactive)"],
      ["", "Variant B: Active Default Model (Bold Interactive)"],
      ["claude-agent", "Variant B: Claude Plan (claude-agent)"],
      ["chatgpt", "Variant B: ChatGPT Plan (chatgpt)"],
      ["local", "Variant B: Local Ollama / LM Studio"],
    ]) {
      const o = make("option", null, label);
      o.value = val;
      provB.append(o);
    }
    row.append(provA, provB);

    const launchRow = make("div", "ft-nav-btns");
    const runBtn = btn("Fork & Run 2x Bake-Off →", "button primary", null);
    setIco(runBtn, "split", "Fork & Run 2x Bake-Off →", 14);
    runBtn.type = "submit";
    launchRow.append(runBtn);
    form.append(promptIn, row, launchRow);

    const statusBanner = make("div", "rc-ship-banner");
    statusBanner.hidden = true;
    const arenaGrid = make("div", "rc-bake-grid");

    let shownId = null;
    async function show(bake) {
      shownId = bake.id;
      arenaGrid.dataset.sig = "";
      if (pollTimer) clearInterval(pollTimer);
      pollTimer = null;
      if ([bake.variant_a, bake.variant_b].some((variant) => variant?.status === "RUNNING")) {
        pollTimer = setInterval(() => {
          void refreshBakeoff(bake.id, arenaGrid, statusBanner);
        }, 1800);
      }
      await refreshBakeoff(bake.id, arenaGrid, statusBanner);
    }

    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      runBtn.disabled = true;
      statusBanner.hidden = true;
      try {
        const res = await api("POST", "/api/bakeoff", {
          prompt: promptIn.value.trim(),
          variant_a: {
            label: provA.options[provA.selectedIndex]?.textContent || "Variant A",
            provider: provA.value || undefined,
            style_hint: "Prioritize crisp hierarchy, minimal surgical code, and clean UX.",
          },
          variant_b: {
            label: provB.options[provB.selectedIndex]?.textContent || "Variant B",
            provider: provB.value || undefined,
            style_hint: "Prioritize rich interactive polish, tactile micro-interactions, and visual depth.",
          },
        });
        await show(res.bakeoff);
      } catch (err) {
        statusBanner.textContent = `Bake-off error: ${err.message}`;
        statusBanner.hidden = false;
      } finally {
        runBtn.disabled = false;
      }
    });

    card.append(head, intro, form, statusBanner, arenaGrid);
    wrap.append(card);
    wrap.addEventListener("click", (ev) => { if (ev.target === wrap) closeModal(); });
    document.body.append(wrap);
    modalEl = wrap;
    promptIn.focus();

    // The newest one of the open project, or else of any, unless one was started meanwhile.
    void api("GET", "/api/bakeoff").then((d) => {
      const listed = d?.bakeoffs || [];
      const newest = listed.find((bake) => bake.is_of_open_project !== false) || listed[0];
      if (newest && !shownId) return show(newest);
    }).catch((err) => {
      statusBanner.textContent = `Earlier bake-offs could not be shown: ${err.message}`;
      statusBanner.hidden = false;
    });
  }

  function mountTopbarButton() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("rc-bakeoff-trigger")) return;
    const b = btn("2x Compare", "button quiet theme-trigger", () => openModal(), "Fork a 2x parallel model/design bake-off in isolated worktrees");
    setIco(b, "split", "2x Compare", 13);
    b.id = "rc-bakeoff-trigger";
    const anchor = document.getElementById("app-new-trigger")?.nextSibling || actions.firstChild;
    actions.insertBefore(b, anchor);
  }

  function boot() {
    mountTopbarButton();
    globalThis.RecodeBakeoff = { openModal };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();
