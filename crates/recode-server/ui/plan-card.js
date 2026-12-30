"use strict";
// The plan under a reply that has one: its steps to choose and to change, and two buttons that have it built, here or by a
// remote agent.
(() => {
  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function btn(label, cls, onClick, title) {
    const b = make("button", cls, label);
    b.type = "button";
    if (title) b.title = title;
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  function isPlanModeActive() {
    const activeChoice = document.querySelector('.orch-choice.active[data-orch="plan"]');
    if (activeChoice) return true;
    const pill = document.getElementById("top-orch-pill");
    return Boolean(pill && /\bplan\b/i.test(pill.textContent || ""));
  }

  function cleanStepText(raw) {
    return String(raw || "")
      .replace(/^\*\*|\*\*$/g, "")
      .replace(/^Step\s+\d+\s*[:.—-]\s*/i, "")
      .replace(/\*\*/g, "")
      .trim();
  }

  function extractPlanSteps(rawText, forcePlanMode = false) {
    const text = String(rawText || "").trim();
    if (!text) return [];
    const lines = text.split(/\r?\n/);
    const checkboxSteps = [];
    const numberedSteps = [];
    let hasPlanHeading = forcePlanMode;
    let inFence = false;

    for (const line of lines) {
      const trimmed = line.trim();
      if (trimmed.startsWith("```") || trimmed.startsWith("~~~")) {
        inFence = !inFence;
        continue;
      }
      if (inFence) continue;
      if (/^(?:#{1,4}\s*)?(?:implementation\s+plan|execution\s+plan|plan|proposed\s+steps)\b/i.test(trimmed)) {
        hasPlanHeading = true;
        continue;
      }
      const cbMatch = /^[-*]\s+\[([ xX])\]\s+(.+)$/.exec(trimmed);
      if (cbMatch) {
        const cleaned = cleanStepText(cbMatch[2]);
        if (cleaned.length >= 4 && cleaned.length <= 240) {
          checkboxSteps.push({ text: cleaned, checked: cbMatch[1].toLowerCase() !== "x" || forcePlanMode });
        }
        continue;
      }
      const numMatch = /^(\d{1,2})[.)]\s+(.+)$/.exec(trimmed);
      if (numMatch) {
        const cleaned = cleanStepText(numMatch[2]);
        if (cleaned.length >= 4 && cleaned.length <= 240) {
          numberedSteps.push({ text: cleaned, checked: true });
        }
      }
    }

    if (checkboxSteps.length >= 2) return checkboxSteps.slice(0, 12);
    if (hasPlanHeading && numberedSteps.length >= 2) return numberedSteps.slice(0, 12);
    return [];
  }

  function switchToStandardModeIfNeeded() {
    if (!isPlanModeActive()) return;
    const standardChoice = document.querySelector('.orch-choice[data-orch="smart"]');
    standardChoice?.click();
  }

  function formatApprovedPlanPrompt(selectedSteps) {
    const numbered = selectedSteps.map((s, idx) => `${idx + 1}. ${s}`).join("\n");
    return `Execute the following approved plan step by step and verify everything builds and passes tests:\n\n${numbered}`;
  }

  const MOST_STEPS = 14;

  function buildPlanCard(initialSteps) {
    const state = initialSteps.map((s) => ({ checked: s.checked !== false, text: s.text }));
    const chosen = () => state.filter((s) => s.checked).map((s) => s.text.trim()).filter(Boolean);

    const count = make("span", "bots-pill");
    const list = make("div", "rc-plan-steps");
    let isSent = false;
    const show = () => {
      const steps = chosen().length;
      count.textContent = `${steps} of ${state.length} steps`;
      build.disabled = isSent || steps === 0;
      remote.disabled = steps === 0;
      add.disabled = state.length >= MOST_STEPS;
    };

    const addRow = (item) => {
      const name = `Step ${list.childElementCount + 1}`;
      const isIn = Object.assign(make("input"), { type: "checkbox", checked: item.checked });
      const text = Object.assign(make("input", "field-input"), { type: "text", value: item.text, maxLength: 260 });
      text.setAttribute("aria-label", name);
      const row = make("div", item.checked ? "rc-plan-row" : "rc-plan-row is-unchecked");
      const tick = make("label", "tick");
      tick.append(isIn, make("span", null, name));
      isIn.addEventListener("change", () => {
        item.checked = isIn.checked;
        row.classList.toggle("is-unchecked", !item.checked);
        show();
      });
      text.addEventListener("input", () => {
        item.text = text.value;
        show();
      });
      row.append(tick, text);
      list.append(row);
      return text;
    };

    const add = btn("Add step", "button btn-xs", () => {
      const item = { checked: true, text: "Verify changes with tests" };
      state.push(item);
      addRow(item).focus();
      show();
    });
    const build = btn("Build these steps", "button primary btn-xs", () => {
      const words = formatApprovedPlanPrompt(chosen());
      isSent = true;
      show();
      switchToStandardModeIfNeeded();
      const go = async () => {
        // What cannot be sent is in the message box, and may be sent again from here.
        isSent = await submitPromptText(words) !== false;
        show();
      };
      setTimeout(globalThis.inThisChat?.(go) ?? go, 40);
    }, "Sends the steps that are ticked, and leaves plan mode");
    const remote = btn("Give them to a remote agent", "button btn-xs", () => {
      const words = formatApprovedPlanPrompt(chosen());
      if (globalThis.RecodeOrbFleet) globalThis.RecodeOrbFleet.open(words);
      else document.getElementById("nav-walkaway")?.click();
    }, "It works on them in a copy of the project, and you go on here");

    for (const item of state) addRow(item);
    show();
    const part = (tag, cls, ...content) => {
      const el = make(tag, cls);
      el.append(...content);
      return el;
    };
    return part("section", "rebot-card rc-plan-card",
      part("div", "rebot-card-top", make("strong", "rebot-card-title", "The plan"), count), list,
      part("div", "rebot-card-actions", build, remote, add));
  }

  function inspectLatestAssistantReply(thread, isPlanMode) {
    const entries = thread.querySelectorAll(".entry.assistant");
    const last = entries[entries.length - 1];
    if (!last || last.querySelector(".rc-plan-card")) return;
    // A thread that is not on the screen has no layout, and so no lines: what was written has them.
    const written = thread.hidden ? globalThis.recodeWrittenText?.(last) : "";
    const text = written || last.innerText || last.textContent || "";
    const steps = extractPlanSteps(text, isPlanMode);
    if (steps.length < 2) return;
    last.append(buildPlanCard(steps));
  }

  function watchPlanCompletions() {
    // The threads whose agent is at work. Each open chat has a thread of its own.
    const busy = new WeakSet();
    document.addEventListener("recode-status", ({ detail: { label, thread, mode } }) => {
      const txt = String(label || "").trim().toLowerCase();
      const busyNow =
        txt.includes("running") ||
        txt.includes("thinking") ||
        txt.includes("working") ||
        txt.includes("streaming");
      if (busyNow) {
        busy.add(thread);
        return;
      }
      if (!busy.has(thread) || !txt.includes("ready")) return;
      busy.delete(thread);
      setTimeout(() => inspectLatestAssistantReply(thread, mode === "plan"), 60);
    });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", watchPlanCompletions, { once: true });
  } else {
    watchPlanCompletions();
  }

  globalThis.RecodePlanCard = {
    extractPlanSteps,
    buildPlanCard,
  };
})();
