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
    // The chat on the screen, which is the one that a button of a receipt is in.
    const chat = document.getElementById("state")?.dataset?.chat;
    if (chat) headers["x-recode-chat"] = chat;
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

  // What an undo could not bring back, and what it left alone. A name that ends with "/" is a folder nobody could
  // look at.
  function notPutBack(names, others) {
    const isFolder = (name) => name.endsWith("/");
    const said = (names, before) => (names.length ? [`${before}: ${names.join(", ")}`] : []);
    return [
      ...said(names.filter((name) => !isFolder(name)), "Not put back, because there is no copy"),
      ...said(names.filter(isFolder), "Could not be looked at, so what changed there is not known"),
      ...said(others, "Changed by another chat, so left as it is"),
    ].join(". ");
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
      // The turn that this receipt took back, while it can be redone.
      let undone = null;
      const stays = make("p", "wr-stays");
      acts.append(
        icoBtn("compass", "Tour Changes", "button secondary btn-xs", () => {
          globalThis.RecodeFileTour?.open?.("working");
        }, "Walk through changed files in 5-chapter architectural order"),
        icoBtn("undo", "Undo Turn", "button quiet btn-xs", async (b) => {
          b.disabled = true;
          try {
            if (!undone) {
              const done = await api("POST", "/api/undo/apply", {});
              undone = { id: done?.outcome?.id };
              stays.textContent = notPutBack(done?.outcome?.missed || [], done?.left || []);
              setIco(b, "redo", "Redo Turn", 13);
            } else {
              await api("POST", "/api/undo/redo", undone);
              undone = null;
              stays.textContent = "";
              setIco(b, "undo", "Undo Turn", 13);
            }
            globalThis.RecodeAppCreator?.reloadPreview?.();
          } catch (err) {
            b.textContent = err.message || "Nothing to undo";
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
        stays,
      );
    }
    acts.append(
      icoBtn("eye", "Visual Check", "button quiet btn-xs", async (b) => {
        b.disabled = true;
        // The chat it was asked in, whichever is on the screen by then.
        const thread = b.closest(".timeline") ?? undefined;
        try {
          const audit = await api("POST", "/api/visual/audit", {});
          appendVisualAuditEntry(audit, thread);
        } catch (e) {
          appendVisualAuditEntry({ ok: false, summary: e.message, findings: [] }, thread);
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

  function appendVisualAuditEntry(audit, timeline = document.getElementById("timeline")) {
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

  // The lessons and the compaction setting are in two files, so one that cannot be read does not hide
  // the other.
  async function renderLessonsBody(body) {
    body.replaceChildren(make("div", "rebot-empty", "Loading memory & compaction settings…"));
    const asked = (path) => api("GET", path).catch((failed) => ({ failed }));
    const [lessons, bounce] = await Promise.all([asked("/api/memory/lessons"), asked("/api/memory/bounce")]);
    body.replaceChildren(
      bounce.failed ? make("div", "rebot-empty", bounce.failed.message) : bounceForm(bounce.bounce),
      ...(lessons.failed
        ? [make("div", "rebot-empty", lessons.failed.message)]
        : [addLessonForm(body), lessonList(body, lessons.lessons)]),
    );
  }

  /** Does `work` and shows under `box` what went wrong, when something did. */
  async function attempt(box, work) {
    box.querySelector(".rc-went-wrong")?.remove();
    try {
      await work();
    } catch (error) {
      box.append(make("div", "rebot-card-meta rc-went-wrong", error.message));
    }
  }

  function choice(options, chosen) {
    const select = make("select", "rebot-input");
    for (const [value, label] of options) {
      const option = make("option", null, label);
      option.value = value;
      option.selected = value === chosen;
      select.append(option);
    }
    return select;
  }

  function bounceForm(saved) {
    const bounce = saved || { enabled: true, threshold_percent: 85, mode: "deterministic" };
    const box = make("form", "rebot-card");
    box.append(
      make("strong", null, "Automatic Context Bounce (Zero-Cliff Long Runs)"),
      make("div", "rebot-card-meta", "Automatically compacts older turns when context reaches your threshold while keeping user goals and verified lessons pinned."),
    );
    const row = make("div", "orb-form-row");
    const percent = choice(
      [65, 80, 85, 90].map((pct) => [String(pct), `Compact at ${pct}% window`]),
      String(bounce.threshold_percent),
    );
    const mode = choice([
      ["deterministic", "Deterministic chapters (instant, $0)"],
      ["llm", "LLM distilled summary"],
    ], bounce.mode);
    const save = btn("Save Bounce", "button primary btn-xs", null);
    save.type = "submit";
    row.append(percent, mode, save);
    box.append(row);
    box.addEventListener("submit", (ev) => {
      ev.preventDefault();
      return attempt(box, async () => {
        await api("POST", "/api/memory/bounce", {
          enabled: true,
          threshold_percent: Number(percent.value),
          mode: mode.value,
        });
        save.textContent = "Saved ✓";
      });
    });
    return box;
  }

  function addLessonForm(body) {
    const form = make("form", "orb-form-row");
    const topic = make("input", "rebot-input");
    topic.placeholder = "Topic (e.g. cargo-test)";
    topic.style.maxWidth = "160px";
    const lesson = make("input", "rebot-input");
    lesson.placeholder = "Verified rule for this project…";
    const add = btn("+ Add Lesson", "button secondary btn-xs", null);
    add.type = "submit";
    form.append(topic, lesson, add);
    form.addEventListener("submit", (ev) => {
      ev.preventDefault();
      if (!topic.value.trim() || !lesson.value.trim()) return undefined;
      return attempt(form, async () => {
        await api("POST", "/api/memory/lessons", {
          topic: topic.value.trim(),
          lesson: lesson.value.trim(),
        });
        await renderLessonsBody(body);
      });
    });
    return form;
  }

  function lessonList(body, held) {
    const lessons = Array.isArray(held) ? held : [];
    if (lessons.length === 0) {
      return make("div", "rebot-empty", "No project lessons recorded yet. The agent can also record verified lessons automatically via `record_lesson`.");
    }
    const list = make("div", "rebot-list");
    for (const item of lessons) {
      const card = make("div", "rebot-card");
      const top = make("div", "rebot-card-top");
      const remove = () => attempt(card, async () => {
        await api("DELETE", `/api/memory/lessons/${encodeURIComponent(item.id)}`);
        await renderLessonsBody(body);
      });
      top.append(make("strong", null, item.topic), btn("Remove", "button quiet tiny", remove));
      card.append(top, make("div", "rebot-card-meta", item.lesson));
      list.append(card);
    }
    return list;
  }

  function watchTurnCompletions() {
    // The threads whose agent is at work. Each open chat has a thread of its own.
    const busy = new WeakSet();
    document.addEventListener("recode-status", async ({ detail: { label, thread } }) => {
      const txt = String(label || "").trim().toLowerCase();
      const busyNow = txt.includes("running") || txt.includes("thinking") || txt.includes("working") || txt.includes("streaming");
      if (busyNow) {
        busy.add(thread);
        return;
      }
      if (!busy.has(thread) || !txt.includes("ready")) return;
      busy.delete(thread);
      globalThis.RecodeAppCreator?.reloadPreview?.();

      const entries = thread.querySelectorAll(".entry.assistant");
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
