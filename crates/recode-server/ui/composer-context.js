"use strict";
// Fuzzy @file & @symbol Context Autocomplete (backed by recode_ffi::fuzzy_rank_indices via
// /api/context/suggest) + Smart Stack-Trace / Compiler-Diagnostic Paste Chips above #prompt.
// Pure DOM construction only.
// First, for dashboard.js: a message the server refuses goes back into #prompt.

/** The last messages that were sent. The server may still refuse one, while files are being put back. */
let sentMessages = [];
const MOST_SENT_MESSAGES = 8;

/** `sent` is the text as it went out, `typed` and `images` are what the composer had. */
function rememberSent(message) {
  sentMessages = [...sentMessages, message].slice(-MOST_SENT_MESSAGES);
}

/** Put a message back into the box, before what was typed since. The cursor stays at the word where it is. */
function putBack({ typed, images }) {
  const box = ui.prompt;
  const { value: since, selectionStart: from, selectionEnd: to } = box;
  box.value = [typed, since].filter((part) => part.trim()).join("\n\n");
  const added = box.value.length - since.length;
  if (from !== undefined && since.trim()) box.setSelectionRange?.(from + added, to + added);
  pendingAttachments = [...images, ...pendingAttachments];
  syncBangShellState();
  renderComposerAttachments();
}

/** Put a refused message back into the box. */
function putBackRefused(text) {
  if (typeof text !== "string") return;
  // A page that was loaded again since does not know it. Its text names its images, which were uploaded.
  const unknown = { typed: text, images: [], startedTurn: false };
  const message = sentMessages.findLast(({ sent }) => sent === text) || unknown;
  sentMessages = sentMessages.filter((other) => other !== message);
  putBack(message);
  if (message.startedTurn) {
    active = false;
    firstSent = message.firstSent;
    setStatus("Ready", "Your message was not sent");
  }
}

(() => {
  const token = () => {
    try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
  };

  async function apiGet(path) {
    const headers = {};
    const tok = token();
    if (tok) headers.Authorization = `Bearer ${tok}`;
    const res = await fetch(path, { credentials: "same-origin", headers });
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

  let paletteEl = null;
  let chipsBarEl = null;
  let items = [];
  let activeIndex = 0;
  let reqSeq = 0;
  let debounceTimer = null;
  let pastedTraces = [];
  let traceCounter = 0;

  function activeAtToken(ta) {
    if (!ta) return null;
    const cursor = typeof ta.selectionStart === "number" ? ta.selectionStart : ta.value.length;
    const before = ta.value.slice(0, cursor);
    const m = /(?:^|\s)@([A-Za-z0-9_./:-]*)$/.exec(before);
    if (!m) return null;
    const start = cursor - m[1].length - 1;
    return { start, end: cursor, query: m[1] };
  }

  function hidePalette() {
    if (!paletteEl) return;
    paletteEl.hidden = true;
    paletteEl.replaceChildren();
    items = [];
    activeIndex = 0;
  }

  function hideLegacyAtPalette() {
    const legacy = document.getElementById("at-palette");
    if (legacy) legacy.hidden = true;
  }

  function applySuggestion(item) {
    const ta = document.getElementById("prompt");
    const tok = activeAtToken(ta);
    if (!ta || !tok || !item?.insert_text) return;
    ta.value = `${ta.value.slice(0, tok.start)}${item.insert_text} ${ta.value.slice(tok.end)}`;
    const nextPos = tok.start + item.insert_text.length + 1;
    ta.selectionStart = ta.selectionEnd = nextPos;
    hidePalette();
    hideLegacyAtPalette();
    ta.dispatchEvent(new Event("input", { bubbles: true }));
    hidePalette();
    hideLegacyAtPalette();
    ta.focus();
  }

  function renderPalette() {
    if (!paletteEl) return;
    if (items.length === 0) {
      hidePalette();
      return;
    }
    hideLegacyAtPalette();
    paletteEl.replaceChildren();
    items.forEach((item, idx) => {
      const btn = make("button", idx === activeIndex ? "slash-item active rc-ctx-item" : "slash-item rc-ctx-item");
      btn.type = "button";
      btn.setAttribute("role", "option");
      btn.setAttribute("aria-selected", idx === activeIndex ? "true" : "false");

      const left = make("span", "rc-ctx-left");
      const iconName =
        item.kind === "symbol" ? "code" : item.kind === "git" ? "git-pr" : "folder";
      if (typeof globalThis.rcIcon === "function") {
        left.append(globalThis.rcIcon(iconName, 13));
      }
      const nameEl = make(
        "strong",
        null,
        item.kind === "symbol" ? item.label : `@${item.label}`,
      );
      left.append(nameEl);

      const meta = make("span", "rc-ctx-tok", `~${item.est_tokens || 1} tok`);
      btn.append(left, meta);
      btn.addEventListener("mousedown", (ev) => {
        ev.preventDefault();
        applySuggestion(item);
      });
      paletteEl.append(btn);
    });
    paletteEl.hidden = false;
  }

  function scheduleSuggest(ta) {
    if (globalThis.RecodeBrowserOS?.isStandalone?.()) return;
    const tok = activeAtToken(ta);
    if (!tok) {
      hidePalette();
      return;
    }
    if (debounceTimer) clearTimeout(debounceTimer);
    const seq = ++reqSeq;
    debounceTimer = setTimeout(async () => {
      try {
        const res = await apiGet(`/api/context/suggest?q=${encodeURIComponent(tok.query)}&limit=10`);
        if (seq !== reqSeq || !activeAtToken(ta)) return;
        items = Array.isArray(res.items) ? res.items : [];
        activeIndex = 0;
        renderPalette();
      } catch {
        hidePalette();
      }
    }, 55);
  }

  function detectStackTrace(text) {
    if (!text || typeof text !== "string") return null;
    const trimmed = text.trim();
    const lines = trimmed.split(/\r?\n/);
    if (lines.length < 4 || trimmed.length > 48000) return null;

    const frameRe = /(?:\bat\s+\S.*?\(?([^()\s]+:\d+(?::\d+)?)\)?|File "([^"]+)", line (\d+)|-->\s+([^\s]+:\d+:\d+)|panicked at ([^\s]+:\d+:\d+)|^([A-Za-z0-9_./-]+:\d+:\d+):\s*(?:error|warning))/;
    const headerRe = /(?:Traceback \(most recent call last\):|^error(?:\[E\d+\])?:|thread '.*' panicked at|Exception in thread|\b(?:TypeError|ReferenceError|SyntaxError|RangeError|Error):)/m;

    let matchCount = 0;
    let topLoc = "";
    for (const ln of lines) {
      const m = frameRe.exec(ln.trim());
      if (m) {
        matchCount += 1;
        if (!topLoc) {
          topLoc = m[1] || (m[2] && m[3] ? `${m[2]}:${m[3]}` : "") || m[4] || m[5] || m[6] || "";
        }
      }
    }
    if (matchCount < 2 && !headerRe.test(trimmed)) return null;
    const shortLoc = topLoc ? topLoc.split("/").slice(-2).join("/") : `${lines.length} lines`;
    return {
      id: `trace-${++traceCounter}`,
      label: `Stack Trace · ${lines.length} lines (${shortLoc})`,
      raw: trimmed,
    };
  }

  function renderTraceChips() {
    if (!chipsBarEl) return;
    const composer = document.getElementById("composer");
    chipsBarEl.replaceChildren();
    if (pastedTraces.length === 0) {
      chipsBarEl.hidden = true;
      return;
    }
    chipsBarEl.hidden = false;
    composer?.classList.add("has-input");

    for (const tr of pastedTraces) {
      const chip = make("div", "rc-trace-chip");
      chip.title = tr.raw.slice(0, 400);
      if (typeof globalThis.rcIcon === "function") {
        chip.append(globalThis.rcIcon("alert", 13));
      }
      chip.append(make("span", "rc-trace-chip-label", tr.label));
      const rmBtn = make("button", "button quiet tiny rc-trace-chip-rm", "×");
      rmBtn.type = "button";
      rmBtn.title = "Remove pasted stack trace";
      rmBtn.addEventListener("click", () => {
        pastedTraces = pastedTraces.filter((x) => x.id !== tr.id);
        renderTraceChips();
      });
      chip.append(rmBtn);
      chipsBarEl.append(chip);
    }
  }

  function flushTracesIntoPrompt(ta) {
    if (!ta || pastedTraces.length === 0) return;
    const blocks = pastedTraces
      .map((t) => `\`\`\`text\n${t.raw}\n\`\`\``)
      .join("\n\n");
    const userMsg = ta.value.trim();
    ta.value = userMsg
      ? `${userMsg}\n\n${blocks}`
      : `Diagnose and fix this error:\n\n${blocks}`;
    pastedTraces = [];
    renderTraceChips();
  }

  function boot() {
    const composer = document.getElementById("composer");
    const promptEl = document.getElementById("prompt");
    if (!composer || !promptEl) return;

    paletteEl = make("div", "slash-palette at-palette rc-context-palette");
    paletteEl.id = "rc-context-palette";
    paletteEl.setAttribute("role", "listbox");
    paletteEl.setAttribute("aria-label", "Fuzzy file and symbol mentions");
    paletteEl.hidden = true;

    chipsBarEl = make("div", "rc-paste-chips");
    chipsBarEl.id = "rc-paste-chips";
    chipsBarEl.hidden = true;

    composer.insertBefore(paletteEl, promptEl);
    composer.insertBefore(chipsBarEl, promptEl);

    promptEl.addEventListener("input", () => scheduleSuggest(promptEl));
    promptEl.addEventListener("blur", () => {
      setTimeout(hidePalette, 140);
    });

    promptEl.addEventListener(
      "keydown",
      (ev) => {
        const open = Boolean(paletteEl && !paletteEl.hidden && items.length > 0);
        if (!open) return;
        hideLegacyAtPalette();
        if (ev.key === "ArrowDown") {
          ev.preventDefault();
          ev.stopImmediatePropagation();
          activeIndex = (activeIndex + 1) % items.length;
          renderPalette();
        } else if (ev.key === "ArrowUp") {
          ev.preventDefault();
          ev.stopImmediatePropagation();
          activeIndex = (activeIndex - 1 + items.length) % items.length;
          renderPalette();
        } else if (ev.key === "Escape") {
          ev.preventDefault();
          ev.stopImmediatePropagation();
          hidePalette();
        } else if (
          ev.key === "Tab" ||
          (ev.key === "Enter" && !ev.shiftKey && !ev.ctrlKey && !ev.metaKey)
        ) {
          ev.preventDefault();
          ev.stopImmediatePropagation();
          const chosen = items[activeIndex] || items[0];
          if (chosen) applySuggestion(chosen);
        }
      },
      { capture: true },
    );

    promptEl.addEventListener("paste", (ev) => {
      const text = ev.clipboardData?.getData("text/plain") || "";
      const trace = detectStackTrace(text);
      if (!trace || pastedTraces.length >= 4) return;
      ev.preventDefault();
      pastedTraces.push(trace);
      renderTraceChips();
    });

    composer.addEventListener(
      "submit",
      () => {
        if (pastedTraces.length > 0) flushTracesIntoPrompt(promptEl);
      },
      { capture: true },
    );
  }

  globalThis.RecodeComposerContext = {
    detectStackTrace,
    getPastedTraces: () => pastedTraces.slice(),
    /** Another chat is on the screen: shows its chips, and gives those of the one before. */
    changeTraces(traces) {
      const before = pastedTraces;
      pastedTraces = traces;
      renderTraceChips();
      return before;
    },
  };

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", boot, { once: true });
  } else {
    boot();
  }
})();
