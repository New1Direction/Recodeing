"use strict";
// Guided Commit-Range "File Tour" Reviewer inside the Changes drawer + External-Repo `/librarian`
// command bridge (`owner/repo <question>`). Pure DOM construction only.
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

  let tourState = null;
  let stepIndex = 0;
  let panelOpen = false;
  let selectedRange = "working";

  function renderStepDiff(step) {
    const preview = document.getElementById("changes-diff-preview");
    if (!preview || !step) return;
    preview.classList.remove("is-empty");
    preview.classList.add("has-hunks");
    preview.replaceChildren();

    const card = make("div", "diff-hunk ft-diff-card");
    const head = make("div", "diff-hunk-head");
    const headBtns = make("div", "ft-nav-btns");
    headBtns.append(
      btn("↗ Open in Editor", "button quiet btn-xs", () => {
        globalThis.RecodeStudioHub?.openInEditor?.(step.path, step.anchor_line || 1);
      }, "Open this file at the exact diff line in Cursor, Zed, VS Code, Xcode, or Files"),
      btn("Comment for Team", "button secondary btn-xs", () => openTourStepCommentPrompt(step)),
    );
    head.append(
      make("span", "diff-hunk-hdr-text", `Stop ${step.step}: ${step.path} (+${step.added}/-${step.removed})`),
      headBtns,
    );
    const body = make("div", "diff-hunk-body");
    for (const rawLine of String(step.diff || "").split("\n")) {
      if (rawLine.startsWith("diff --git ") || rawLine.startsWith("index ")) continue;
      const row = make("div", "diff-line-row");
      const cls = rawLine.startsWith("+") && !rawLine.startsWith("+++")
        ? "diff-line diff-line-add"
        : rawLine.startsWith("-") && !rawLine.startsWith("---")
          ? "diff-line diff-line-del"
          : "diff-line diff-line-ctx";
      row.append(make("span", cls, rawLine));
      body.append(row);
    }
    card.append(head, body);
    preview.append(card);
  }

  function openTourStepCommentPrompt(step) {
    if (globalThis.RecodeMultiplayer?.openCommentSheet) {
      globalThis.RecodeMultiplayer.openCommentSheet({
        path: step.path,
        line: step.anchor_line || 1,
        chapter: step.chapter,
        range: tourState?.range || selectedRange,
      });
      return;
    }
    const promptBox = document.getElementById("prompt");
    if (promptBox) {
      promptBox.value = `@${step.path}:${step.anchor_line || 1} `;
      promptBox.focus();
    }
  }

  async function loadTour(host, synthesize = false) {
    host.replaceChildren(make("div", "ft-loading", "Building architectural File Tour…"));
    try {
      const [rangesRes, tour] = await Promise.all([
        api("GET", "/api/changes/tour/ranges").catch(() => ({ presets: [] })),
        api("POST", "/api/changes/tour", { range: selectedRange, synthesize }),
      ]);
      tourState = tour;
      stepIndex = Math.min(stepIndex, Math.max(0, (tour.steps?.length || 1) - 1));
      drawTourCard(host, rangesRes?.presets || []);
    } catch (e) {
      host.replaceChildren(make("div", "ft-loading is-err", e.message));
    }
  }

  function drawTourCard(host, presets) {
    host.replaceChildren();
    if (!tourState) return;
    const steps = Array.isArray(tourState.steps) ? tourState.steps : [];

    const bar = make("div", "ft-toolbar");
    const rangeSel = make("select", "rebot-input ft-range-select");
    rangeSel.setAttribute("aria-label", "File tour commit range");
    const seen = new Set();
    for (const p of presets) {
      seen.add(p.id);
      const opt = make("option", null, p.label);
      opt.value = p.id;
      if (p.id === selectedRange) opt.selected = true;
      rangeSel.append(opt);
    }
    if (!seen.has(selectedRange)) {
      const customOpt = make("option", null, `Range: ${selectedRange}`);
      customOpt.value = selectedRange;
      customOpt.selected = true;
      rangeSel.append(customOpt);
    }
    rangeSel.addEventListener("change", () => {
      selectedRange = rangeSel.value;
      stepIndex = 0;
      void loadTour(host, false);
    });

    const customBtn = btn("Range…", "button quiet btn-xs", () => {
      const entered = window.prompt("Enter git commit range (e.g. HEAD~3..HEAD or main..HEAD):", selectedRange);
      if (entered && entered.trim()) {
        selectedRange = entered.trim();
        stepIndex = 0;
        void loadTour(host, false);
      }
    }, "Inspect custom git commit range");

    const aiBtn = btn(tourState.synthesized ? "AI Summary ✓" : "AI Overview", "button secondary btn-xs", () => {
      void loadTour(host, true);
    }, "Synthesize architectural overview with active model");

    const shareBtn = btn("Share Live Tour", "button secondary btn-xs", () => {
      globalThis.RecodeMultiplayer?.openShareModal?.({ range: selectedRange });
    }, "Create a live Multiplayer link for teammates to inspect and comment on this tour");

    const shipBtn = btn("Ship PR", "button primary btn-xs", () => {
      globalThis.RecodeShip?.openModal?.("pr");
    }, "Run pre-flight secret check and commit / ship a GitHub PR with this 5-chapter File Tour");
    setIco(shipBtn, "ship", "Ship PR", 13);

    bar.append(rangeSel, customBtn, aiBtn, shareBtn, shipBtn);
    host.append(bar, make("p", "ft-overview", tourState.overview || ""));

    if (steps.length === 0) return;
    const cur = steps[stepIndex] || steps[0];

    const pills = make("div", "ft-step-pills");
    steps.forEach((s, idx) => {
      const p = btn(
        `${s.step}. ${s.path.split("/").pop()}`,
        `ft-step-pill${idx === stepIndex ? " is-active" : ""}`,
        () => {
          stepIndex = idx;
          drawTourCard(host, presets);
        },
        `${s.chapter} · ${s.path}`,
      );
      pills.append(p);
    });
    host.append(pills);

    const stopCard = make("article", "ft-stop-card");
    const stopTop = make("div", "ft-stop-top");
    const badgeWrap = make("div", "ft-badges");
    badgeWrap.append(make("span", "ft-chapter-pill", `Stop ${cur.step}/${steps.length} · ${cur.chapter}`));
    for (const r of cur.risks || []) {
      badgeWrap.append(make("span", "ft-risk-pill", r));
    }
    const navWrap = make("div", "ft-nav-btns");
    const prevB = btn("← Prev", "button quiet btn-xs", () => {
      if (stepIndex > 0) { stepIndex -= 1; drawTourCard(host, presets); }
    });
    prevB.disabled = stepIndex === 0;
    const nextB = btn("Next →", "button secondary btn-xs", () => {
      if (stepIndex + 1 < steps.length) { stepIndex += 1; drawTourCard(host, presets); }
    });
    nextB.disabled = stepIndex + 1 >= steps.length;
    navWrap.append(prevB, nextB);
    stopTop.append(badgeWrap, navWrap);

    stopCard.append(
      stopTop,
      make("strong", "ft-stop-title", cur.headline),
      make("p", "ft-stop-narrative", cur.narrative),
    );
    if (Array.isArray(cur.symbols) && cur.symbols.length > 0) {
      const symRow = make("div", "ft-symbols");
      for (const sym of cur.symbols) symRow.append(make("code", "ft-sym", sym));
      stopCard.append(symRow);
    }
    host.append(stopCard);
    renderStepDiff(cur);
  }

  function mountChangesTourButton() {
    const reviewBtn = document.getElementById("changes-review-btn");
    const layout = document.querySelector("#changes-drawer .changes-layout") || document.querySelector(".changes-layout");
    if (!reviewBtn || !layout || document.getElementById("changes-tour-btn")) return;

    const host = make("section", "ft-panel");
    host.id = "changes-tour-panel";
    host.hidden = true;
    layout.parentNode?.insertBefore(host, layout);

    const tourBtn = btn("File Tour", "button secondary btn-xs", () => {
      panelOpen = !panelOpen;
      host.hidden = !panelOpen;
      tourBtn.classList.toggle("is-open", panelOpen);
      if (panelOpen) void loadTour(host, false);
    }, "Walk through changes in logical architectural order across working tree or commit ranges");
    setIco(tourBtn, "compass", "File Tour", 13);
    tourBtn.id = "changes-tour-btn";
    reviewBtn.parentNode?.insertBefore(tourBtn, reviewBtn);
  }

  // External-Repo `/librarian <owner/repo> <question>` interceptor on Chat composer
  function parseExternalLibrarianInput(raw) {
    const m = /^\/(?:librarian|lib)\s+(\S+)\s+([\s\S]+)$/i.exec(String(raw || "").trim());
    if (!m) return null;
    const target = m[1].trim();
    const isExternal = target.startsWith("https://")
      || target.startsWith("file://")
      || /^[A-Za-z0-9._-]+\/[A-Za-z0-9._-]+$/.test(target);
    if (!isExternal) return null;
    return { repo: target, query: m[2].trim() };
  }

  function renderExternalLibrarianCard(data, timeline) {
    if (!timeline) return;
    document.getElementById("welcome-hero")?.setAttribute("hidden", "");
    const card = make("article", "entry assistant ft-lib-entry");
    const head = make("div", "ft-lib-head");
    const libTitle = make("strong", null);
    setIco(libTitle, "book", `Librarian · ${data.repo}`, 14);
    head.append(
      libTitle,
      make("span", "ft-chapter-pill", `${data.commit} · ${data.files_indexed} files · ${data.engine === "llm" ? "AI Synthesis" : "Indexed"}`),
    );
    const summary = make("p", "ft-lib-summary", data.summary || "");
    card.append(head, summary);

    const matches = Array.isArray(data.matches) ? data.matches.slice(0, 6) : [];
    if (matches.length > 0) {
      const list = make("div", "ft-lib-matches");
      for (const m of matches) {
        const item = make("div", "ft-lib-match");
        const cite = make("code", "ft-sym", `${m.path}:${m.line}`);
        const useB = btn("Cite in prompt", "button quiet tiny", () => {
          const p = document.getElementById("prompt");
          if (p) {
            p.value = `[${data.repo} ${m.path}:${m.line}] ${p.value}`.trim();
            p.focus();
          }
        });
        const top = make("div", "ft-stop-top");
        top.append(cite, useB);
        item.append(top, make("pre", "ft-lib-snippet", m.snippet || ""));
        list.append(item);
      }
      card.append(list);
    }
    timeline.append(card);
    card.scrollIntoView?.({ behavior: "smooth", block: "end" });
  }

  function interceptExternalLibrarian() {
    const composer = document.getElementById("composer");
    const promptBox = document.getElementById("prompt");
    if (!composer || !promptBox) return;
    composer.addEventListener("submit", async (ev) => {
      const parsed = parseExternalLibrarianInput(promptBox.value);
      if (!parsed) return;
      ev.preventDefault();
      ev.stopImmediatePropagation();
      promptBox.value = "";
      promptBox.dispatchEvent(new Event("input", { bubbles: true }));
      // The chat it is asked in, whichever is on the screen by the time the answer comes.
      const here = globalThis.stayHere?.() ?? ((run) => run());
      const thread = document.getElementById("timeline");
      globalThis.setStatus?.(`Cloning ${parsed.repo}…`);
      try {
        const res = await api("POST", "/api/librarian/external", parsed);
        renderExternalLibrarianCard(res, thread);
      } catch (e) {
        renderExternalLibrarianCard({
          repo: parsed.repo,
          commit: "error",
          files_indexed: 0,
          engine: "local",
          summary: e.message,
          matches: [],
        }, thread);
      } finally {
        here(() => globalThis.setStatus?.(active ? "Working" : "Ready"));
      }
    }, true);
  }

  function boot() {
    mountChangesTourButton();
    interceptExternalLibrarian();
    globalThis.RecodeFileTour = {
      open: (range) => {
        if (range) selectedRange = range;
        document.getElementById("changes-trigger")?.click();
        const host = document.getElementById("changes-tour-panel");
        const b = document.getElementById("changes-tour-btn");
        if (host && b) {
          panelOpen = true;
          host.hidden = false;
          b.classList.add("is-open");
          void loadTour(host, false);
        }
      },
      parseExternalLibrarianInput,
    };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();
