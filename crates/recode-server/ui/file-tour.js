"use strict";
// Changes, step by step: one file at a time, in the order they build on each other. And `/librarian owner/repo question`,
// which asks about another repository.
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

  let tourState = null;
  let stepIndex = 0;
  let panelOpen = false;
  let selectedRange = "working";
  const working = [{ id: "working", label: "Not committed yet" }];

  function renderStepDiff(step) {
    const preview = document.getElementById("changes-diff-preview");
    if (!preview || !step) return;
    preview.classList.remove("is-empty");
    preview.classList.add("has-hunks");
    preview.replaceChildren();

    const card = make("div", "diff-hunk ft-diff-card");
    const head = make("div", "diff-hunk-head");
    head.append(
      make("span", "diff-hunk-hdr-text", `${step.path}, +${step.added} -${step.removed}`),
      partOf("div", "ft-nav-btns",
        btn("Open in editor", "button quiet btn-xs", () => globalThis.RecodeStudioHub?.openInEditor?.(step.path, step.anchor_line || 1), "Opens this file in your editor, at the first changed line"),
        btn("Comment", "button btn-xs", () => openTourStepCommentPrompt(step))),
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

  /** Reads the changes in `range`. What is on the screen stays until they are here, and when they cannot be read. */
  async function readTour(host, range, synthesize = false) {
    const [found, tour] = await Promise.all([
      api("GET", "/api/changes/tour/ranges").catch(() => ({ presets: working })),
      api("POST", "/api/changes/tour", { range, synthesize }),
    ]);
    if (range !== selectedRange) stepIndex = 0;
    selectedRange = range;
    tourState = tour;
    stepIndex = Math.min(stepIndex, Math.max(0, (tour.steps?.length || 1) - 1));
    drawTourCard(host, found.presets || working);
  }

  async function loadTour(host, range = selectedRange, synthesize = false) {
    const says = make("p", "ft-loading", synthesize ? "The model reads the changes…" : "Reading the changes…");
    if (synthesize) host.append(says); else host.replaceChildren(says);
    try {
      await readTour(host, range, synthesize);
    } catch (error) {
      says.classList.add("is-err");
      says.textContent = error.message;
    }
  }

  function askForCommits(host) {
    const field = textField({ value: selectedRange === "working" ? "" : selectedRange, placeholder: "HEAD~3..HEAD", required: true });
    openSheet("Other commits", sheetForm([
      sheetField("Commits", field, "main..HEAD is what this branch adds to main. HEAD~3..HEAD is the last three commits."),
    ], "Show the changes", async () => {
      await readTour(host, field.value.trim());
      closeSheet();
    }));
  }

  function drawTourCard(host, presets) {
    const steps = Array.isArray(tourState.steps) ? tourState.steps : [];
    const known = presets.some((one) => one.id === selectedRange) ? presets : [...presets, { id: selectedRange, label: selectedRange }];
    const ranges = choiceField(known.map((one) => [one.id, one.label]), selectedRange);
    ranges.classList.add("ft-range-select");
    ranges.setAttribute("aria-label", "Changes to show");
    ranges.addEventListener("change", () => void loadTour(host, ranges.value));
    host.replaceChildren(
      partOf("div", "ft-toolbar", ranges,
        btn("Other commits", "button quiet btn-xs", () => askForCommits(host)),
        btn("Summarize", "button btn-xs", () => void loadTour(host, selectedRange, true), "The model of this chat writes in a few sentences how the changes fit together. This costs one request."),
        btn("Share", "button btn-xs", () => globalThis.RecodeMultiplayer?.openShareModal?.({ range: selectedRange }), "Makes a link to this chat and these changes, for others to comment on"),
        btn("Make a pull request", "button primary btn-xs", () => globalThis.RecodeShip?.openModal?.("pr"))),
      make("p", "ft-overview", tourState.overview || ""),
    );
    if (tourState.summary_error) host.append(make("p", "ft-loading is-err", `There is no summary: ${tourState.summary_error}`));
    if (steps.length === 0) return;

    const go = (at) => { stepIndex = at; drawTourCard(host, presets); };
    const now = steps[stepIndex];
    const previous = btn("Previous", "button btn-xs", () => go(stepIndex - 1));
    previous.disabled = stepIndex === 0;
    const next = btn("Next", "button btn-xs", () => go(stepIndex + 1));
    next.disabled = stepIndex + 1 >= steps.length;
    host.append(
      partOf("div", "ft-step-pills", ...steps.map((one, at) =>
        btn(`${one.step}. ${one.path.split("/").pop()}`, `ft-step-pill${at === stepIndex ? " is-active" : ""}`, () => go(at), one.path))),
      partOf("article", "ft-stop-card",
        partOf("div", "ft-stop-top",
          partOf("div", "ft-badges",
            make("span", "ft-chapter-pill", `${now.step} of ${steps.length}: ${now.chapter}`),
            ...(now.risks || []).map((risk) => make("span", "ft-risk-pill", risk))),
          partOf("div", "ft-nav-btns", previous, next)),
        make("strong", "ft-stop-title", now.headline),
        make("p", "ft-stop-narrative", now.narrative),
        partOf("div", "ft-symbols", ...(now.symbols || []).map((symbol) => make("code", "ft-sym", symbol)))),
    );
    renderStepDiff(now);
  }

  function mountChangesTourButton() {
    const reviewBtn = document.getElementById("changes-review-btn");
    const layout = document.querySelector("#changes-drawer .changes-layout") || document.querySelector(".changes-layout");
    if (!reviewBtn || !layout || document.getElementById("changes-tour-btn")) return;

    const host = make("section", "ft-panel");
    host.id = "changes-tour-panel";
    host.hidden = true;
    layout.parentNode?.insertBefore(host, layout);

    const tourBtn = btn("Step by step", "button btn-xs", () => {
      panelOpen = !panelOpen;
      host.hidden = !panelOpen;
      tourBtn.classList.toggle("is-open", panelOpen);
      if (panelOpen) void loadTour(host);
    }, "Goes through the changes one file at a time, in the order they build on each other");
    globalThis.rcSetIconText?.(tourBtn, "compass", "Step by step", 13);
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

  /** The answer about another repository, or why there is none. */
  function renderExternalLibrarianCard(data, timeline) {
    if (!timeline) return;
    document.getElementById("welcome-hero")?.setAttribute("hidden", "");
    const title = make("strong", null, data.repo);
    globalThis.rcSetIconText?.(title, "book", data.repo, 14);
    const head = partOf("div", "ft-lib-head", title);
    if (data.commit) head.append(make("span", "rebot-card-meta", `Read at ${data.commit}, ${data.files_indexed} ${data.files_indexed === 1 ? "file" : "files"}`));
    const card = partOf("article", "entry assistant ft-lib-entry", head, make("p", "ft-lib-summary", data.summary || ""));
    const matches = Array.isArray(data.matches) ? data.matches.slice(0, 6) : [];
    if (matches.length > 0) {
      card.append(partOf("div", "ft-lib-matches", ...matches.map((one) => {
        const place = `${one.path}:${one.line}`;
        const quote = btn("Put it in the message box", "button quiet btn-xs", () => {
          const box = document.getElementById("prompt");
          if (!box) return;
          box.value = `[${data.repo} ${place}] ${box.value}`.trim();
          box.dispatchEvent(new Event("input", { bubbles: true }));
          box.focus();
        });
        return partOf("div", "ft-lib-match", partOf("div", "ft-stop-top", make("code", "ft-sym", place), quote), make("pre", "ft-lib-snippet", one.snippet || ""));
      })));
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
      globalThis.setStatus?.(`Reading ${parsed.repo}…`);
      try {
        const res = await api("POST", "/api/librarian/external", parsed);
        renderExternalLibrarianCard(res, thread);
      } catch (e) {
        renderExternalLibrarianCard({ repo: parsed.repo, summary: e.message }, thread);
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
        document.getElementById("changes-trigger")?.click();
        const host = document.getElementById("changes-tour-panel");
        const b = document.getElementById("changes-tour-btn");
        if (host && b) {
          panelOpen = true;
          host.hidden = false;
          b.classList.add("is-open");
          void loadTour(host, range || selectedRange);
        }
      },
      parseExternalLibrarianInput,
    };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();
