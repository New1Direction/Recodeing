"use strict";
// Canonical Proof-Carrying Work Receipt Cards + Visual Self-Critique Cards + Self-Improving
// Project Lessons & Auto-Compaction (`bounce`) Controls. Pure DOM construction only.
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

  function setIco(el, iconName, label, size = 13) {
    if (typeof globalThis.rcSetIconText === "function") {
      return globalThis.rcSetIconText(el, iconName, label, size);
    }
    el.textContent = label;
    return el;
  }

  function icoBtn(iconName, label, cls, onClick, title) {
    const b = btn(label, cls, onClick, title);
    return setIco(b, iconName, label, 13);
  }

  function buildReceiptCard(changes, verification, pinsReport) {
    const files = Array.isArray(changes?.files) ? changes.files : [];
    const added = files.reduce((s, f) => s + Number(f?.added || 0), 0);
    const removed = files.reduce((s, f) => s + Number(f?.removed || 0), 0);
    const grade = verification?.rlGrade || "unverified";
    const passed = Number(verification?.checksPassed || 0);
    const failed = Number(verification?.checksFailed || 0);

    const card = make("section", "wr-card");
    const top = make("div", "wr-top");

    let pillCls = "wr-pill is-warn";
    let pillText = files.length > 0 ? "Edited · Not yet verified by a check" : "Turn Receipt";
    if (grade === "verified_pass") {
      pillCls = "wr-pill is-ok";
      pillText = `✓ Verified · ${passed} check${passed === 1 ? "" : "s"} passed`;
    } else if (grade === "verified_fail" || failed > 0) {
      pillCls = "wr-pill is-bad";
      pillText = `✕ Check failed (${failed})`;
    }

    const deltaText = files.length > 0
      ? `${files.length} file${files.length === 1 ? "" : "s"} changed (+${added} / -${removed})`
      : "Working tree clean";
    top.append(make("span", pillCls, pillText), make("span", "wr-delta", deltaText));
    card.append(top);

    const facts = make("div", "wr-facts");
    if (Array.isArray(verification?.verifyCommands) && verification.verifyCommands.length > 0) {
      const names = verification.verifyCommands
        .slice(0, 3)
        .map((c) => `${c.ok ? "✓" : "✕"} ${String(c.command).slice(0, 38)}`)
        .join(" · ");
      facts.append(make("span", null, `Checked: ${names}`));
    } else if (files.length > 0) {
      facts.append(make("span", null, "Not checked: no automated test or visual check ran in this turn."));
    }
    if (pinsReport && pinsReport.total > 0) {
      const pinOk = pinsReport.failed === 0;
      const pinSpan = make("span", pinOk ? "rc-pin-ok" : "rc-pin-bad");
      setIco(
        pinSpan,
        pinOk ? "pin" : "alert",
        pinOk
          ? `${pinsReport.passed}/${pinsReport.total} pinned behavior(s) intact`
          : `${pinsReport.failed}/${pinsReport.total} pinned behavior(s) regressed`,
        12,
      );
      facts.append(pinSpan);
    }
    if (facts.childNodes.length > 0) card.append(facts);

    const hasHtml = files.some((f) => /\.(html|htm|css|js|tsx|jsx)$/i.test(String(f?.path || "")));
    const acts = make("div", "wr-actions");
    if (files.length > 0) {
      let undone = false;
      acts.append(
        icoBtn("compass", "Tour Changes", "button secondary btn-xs", () => {
          globalThis.RecodeFileTour?.open?.("working");
        }, "Walk through changed files in 5-chapter architectural order"),
        icoBtn("undo", "Undo Turn", "button quiet btn-xs", async (b) => {
          b.disabled = true;
          try {
            if (!undone) {
              await api("POST", "/api/undo/apply", {});
              undone = true;
              setIco(b, "redo", "Redo Turn", 13);
            } else {
              await api("POST", "/api/undo/redo", {});
              undone = false;
              setIco(b, "undo", "Undo Turn", 13);
            }
            globalThis.RecodeAppCreator?.reloadPreview?.();
          } catch {
            b.textContent = "Nothing to undo";
          } finally {
            b.disabled = false;
          }
        }, "1-Click restore all files and App DB rows modified in this turn (works even without Git)"),
        icoBtn("bookmark", "Save Checkpoint", "button quiet btn-xs", async (b) => {
          b.disabled = true;
          try {
            await api("POST", "/api/changes/checkpoint", { label: "Receipt snapshot" });
            setIco(b, "check", "Saved", 13);
          } catch { b.textContent = "Retry"; b.disabled = false; }
        }, "Create a non-destructive Git checkpoint you can rewind to in 1 click"),
      );
    }
    acts.append(
      icoBtn("eye", "Visual Check", "button quiet btn-xs", async (b) => {
        b.disabled = true;
        try {
          const audit = await api("POST", "/api/visual/audit", {});
          appendVisualAuditEntry(audit);
        } catch (e) {
          appendVisualAuditEntry({ ok: false, summary: e.message, findings: [] });
        } finally { b.disabled = false; }
      }, "Render with headless Chrome, check DOM layout, and show screenshot inline"),
    );
    if (hasHtml) {
      acts.append(
        icoBtn("bolt", "Live Split App", "button quiet btn-xs", () => {
          globalThis.RecodeAppCreator?.openPreview?.("/app-preview/");
        }, "Open live interactive app preview beside Chat"),
        icoBtn("pin", "Pin State", "button quiet btn-xs", async (b) => {
          b.disabled = true;
          try {
            await globalThis.RecodePins?.pinCurrentState?.();
            setIco(b, "check", "Pinned", 13);
          } catch {
            globalThis.RecodePins?.openModal?.();
            b.disabled = false;
          }
        }, "Pin current working UI landmarks & 0-runtime-error state against future regressions"),
      );
    }
    if (pinsReport && pinsReport.failed > 0) {
      acts.append(
        icoBtn("wrench", "Fix Pin Regression", "button secondary btn-xs", () => {
          globalThis.RecodePins?.sendRegressionToChat?.(pinsReport.failures || []);
        }),
      );
    }
    acts.append(
      icoBtn("ship", "Ship & Publish", "button primary btn-xs", () => {
        globalThis.RecodeShip?.openModal?.(hasHtml ? "app" : "pr");
      }, "Publish a live shareable app URL or commit & ship a 5-chapter GitHub PR"),
      icoBtn("split", "2x Compare", "button quiet btn-xs", () => {
        globalThis.RecodeBakeoff?.openModal?.("");
      }, "Fork a parallel 2x model/design bake-off in isolated git worktrees"),
      icoBtn("book", "Lessons & Bounce", "button quiet btn-xs", () => {
        void openLessonsModal();
      }, "View verified project lessons and automatic context compaction settings"),
    );
    card.append(acts);
    return card;
  }

  function appendVisualAuditEntry(audit) {
    const timeline = document.getElementById("timeline");
    if (!timeline) return;
    document.getElementById("welcome-hero")?.setAttribute("hidden", "");
    const entry = make("article", "entry assistant ft-lib-entry");
    const head = make("div", "ft-lib-head");
    const titleEl = make("strong", null);
    setIco(titleEl, "eye", "Visual Self-Critique", 14);
    head.append(
      titleEl,
      make("span", "ft-chapter-pill", audit.browser_captured ? `Captured · ${audit.viewport || "desktop"}` : "DOM Audit"),
    );
    entry.append(head, make("p", "ft-lib-summary", audit.summary || ""));
    if (audit.screenshot_path && globalThis.RecodeChatMedia?.createMediaCard) {
      entry.append(globalThis.RecodeChatMedia.createMediaCard({
        kind: "image",
        path: audit.screenshot_path,
        caption: `${audit.target || "UI"} (${audit.viewport || "desktop"})`,
      }));
    }
    timeline.append(entry);
    entry.scrollIntoView?.({ behavior: "smooth", block: "end" });
  }

  let modalEl = null;
  async function openLessonsModal() {
    if (modalEl) modalEl.remove();
    const wrap = make("div", "rebot-sheet");
    const card = make("div", "rebot-sheet-card orb-modal-card");
    const head = make("div", "rebot-sheet-head");
    const hTitle = make("h3", null);
    setIco(hTitle, "book", "Project Lessons & Auto-Compaction", 16);
    head.append(
      hTitle,
      btn("Close", "button quiet btn-xs", () => { wrap.remove(); modalEl = null; }),
    );
    const body = make("div", "orb-modal-body");
    card.append(head, body);
    wrap.append(card);
    wrap.addEventListener("click", (ev) => { if (ev.target === wrap) { wrap.remove(); modalEl = null; } });
    document.body.append(wrap);
    modalEl = wrap;
    await renderLessonsBody(body);
  }

  async function renderLessonsBody(body) {
    body.replaceChildren(make("div", "rebot-empty", "Loading memory & compaction settings…"));
    try {
      const [lRes, bRes] = await Promise.all([
        api("GET", "/api/memory/lessons"),
        api("GET", "/api/memory/bounce"),
      ]);
      body.replaceChildren();
      const bounce = bRes.bounce || { enabled: true, threshold_percent: 85, mode: "deterministic" };

      const bBox = make("form", "rebot-card");
      bBox.append(
        make("strong", null, "Automatic Context Bounce (Zero-Cliff Long Runs)"),
        make("div", "rebot-card-meta", "Automatically compacts older turns when context reaches your threshold while keeping user goals and verified lessons pinned."),
      );
      const bRow = make("div", "orb-form-row");
      const pctSel = make("select", "rebot-input");
      for (const pct of [65, 80, 85, 90]) {
        const o = make("option", null, `Compact at ${pct}% window`);
        o.value = String(pct);
        if (Number(bounce.threshold_percent) === pct) o.selected = true;
        pctSel.append(o);
      }
      const modeSel = make("select", "rebot-input");
      for (const [v, t] of [
        ["deterministic", "Deterministic chapters (instant, $0)"],
        ["llm", "LLM distilled summary"],
      ]) {
        const o = make("option", null, t);
        o.value = v;
        if (bounce.mode === v) o.selected = true;
        modeSel.append(o);
      }
      const saveB = btn("Save Bounce", "button primary btn-xs", null);
      saveB.type = "submit";
      bRow.append(pctSel, modeSel, saveB);
      bBox.append(bRow);
      bBox.addEventListener("submit", async (ev) => {
        ev.preventDefault();
        await api("POST", "/api/memory/bounce", {
          enabled: true,
          threshold_percent: Number(pctSel.value),
          mode: modeSel.value,
        });
        saveB.textContent = "Saved ✓";
      });
      body.append(bBox);

      const addForm = make("form", "orb-form-row");
      const topicIn = make("input", "rebot-input");
      topicIn.placeholder = "Topic (e.g. cargo-test)";
      topicIn.style.maxWidth = "160px";
      const lessonIn = make("input", "rebot-input");
      lessonIn.placeholder = "Verified rule for this project…";
      const addB = btn("+ Add Lesson", "button secondary btn-xs", null);
      addB.type = "submit";
      addForm.append(topicIn, lessonIn, addB);
      addForm.addEventListener("submit", async (ev) => {
        ev.preventDefault();
        if (!topicIn.value.trim() || !lessonIn.value.trim()) return;
        await api("POST", "/api/memory/lessons", {
          topic: topicIn.value.trim(),
          lesson: lessonIn.value.trim(),
        });
        await renderLessonsBody(body);
      });
      body.append(addForm);

      const lessons = Array.isArray(lRes.lessons) ? lRes.lessons : [];
      if (lessons.length === 0) {
        body.append(make("div", "rebot-empty", "No project lessons recorded yet. The agent can also record verified lessons automatically via `record_lesson`."));
      } else {
        const list = make("div", "rebot-list");
        for (const item of lessons) {
          const c = make("div", "rebot-card");
          const top = make("div", "rebot-card-top");
          top.append(
            make("strong", null, item.topic),
            btn("Remove", "button quiet tiny", async () => {
              await api("DELETE", `/api/memory/lessons/${encodeURIComponent(item.id)}`);
              await renderLessonsBody(body);
            }),
          );
          c.append(top, make("div", "rebot-card-meta", item.lesson));
          list.append(c);
        }
        body.append(list);
      }
    } catch (e) {
      body.replaceChildren(make("div", "rebot-empty", e.message));
    }
  }

  function watchTurnCompletions() {
    const stateEl = document.getElementById("state");
    if (!stateEl || typeof MutationObserver === "undefined") return;
    let wasBusy = false;
    const obs = new MutationObserver(async () => {
      const txt = (stateEl.textContent || "").trim().toLowerCase();
      const busyNow = txt.includes("running") || txt.includes("thinking") || txt.includes("working") || txt.includes("streaming");
      if (busyNow) {
        wasBusy = true;
        return;
      }
      if (!wasBusy || !txt.includes("ready")) return;
      wasBusy = false;
      globalThis.RecodeAppCreator?.reloadPreview?.();

      const entries = document.querySelectorAll("#timeline .entry.assistant");
      const last = entries[entries.length - 1];
      if (!last || last.querySelector(".wr-card")) return;
      try {
        const [changes, pinsReport] = await Promise.all([
          api("GET", "/api/changes"),
          globalThis.RecodePins?.verifyAll?.().catch(() => null) || Promise.resolve(null),
        ]);
        const ver = globalThis.recodeReceipt?.summarizeVerification?.() || null;
        if ((changes.files && changes.files.length > 0) || (ver && (ver.checksPassed > 0 || ver.checksFailed > 0))) {
          last.append(buildReceiptCard(changes, ver, pinsReport));
        }
      } catch {}
    });
    obs.observe(stateEl, { childList: true, characterData: true, subtree: true });
  }

  function boot() {
    watchTurnCompletions();
    globalThis.RecodeWorkReceipt = {
      buildReceiptCard,
      appendVisualAuditEntry,
      openLessonsModal,
    };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();
