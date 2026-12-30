"use strict";
// Interactive Executable Plan Cards in Chat (`Plan` mode or structured multi-step plans ->
// per-step checkboxes + inline step editing + 1-click "Approve & Build" in Standard mode or
// "Run in Cloud / Worktree"). Pure DOM construction only.
(() => {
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

  function buildPlanCard(initialSteps) {
    const state = initialSteps.map((s) => ({
      checked: s.checked !== false,
      text: s.text,
    }));

    const card = make("section", "wr-card rc-plan-card");
    const head = make("div", "wr-top rc-plan-head");
    const titleEl = make("strong", "rc-plan-title");
    const countPill = make("span", "ft-chapter-pill");

    const syncHeader = () => {
      const activeCount = state.filter((s) => s.checked && s.text.trim()).length;
      setIco(titleEl, "list", "Executable Plan", 14);
      countPill.textContent = `${activeCount} of ${state.length} step${state.length === 1 ? "" : "s"} selected`;
    };

    const listEl = make("div", "rc-plan-steps");
    const drawRows = () => {
      listEl.replaceChildren();
      state.forEach((item, idx) => {
        const row = make("div", item.checked ? "rc-plan-row" : "rc-plan-row is-unchecked");
        const cb = make("input", "rc-plan-cb");
        cb.type = "checkbox";
        cb.checked = item.checked;
        cb.setAttribute("aria-label", `Include step ${idx + 1}`);
        cb.addEventListener("change", () => {
          item.checked = cb.checked;
          row.classList.toggle("is-unchecked", !item.checked);
          syncHeader();
        });

        const num = make("span", "rc-plan-num", `${idx + 1}.`);
        const input = make("input", "rc-plan-step-input");
        input.type = "text";
        input.value = item.text;
        input.maxLength = 260;
        input.setAttribute("aria-label", `Edit plan step ${idx + 1}`);
        input.addEventListener("input", () => {
          item.text = input.value;
          syncHeader();
        });

        row.append(cb, num, input);
        listEl.append(row);
      });
      syncHeader();
    };

    const addStepBtn = btn("+ Add Step", "button quiet btn-xs", () => {
      if (state.length >= 14) return;
      state.push({ checked: true, text: "Verify changes with tests" });
      drawRows();
      const inputs = listEl.querySelectorAll(".rc-plan-step-input");
      inputs[inputs.length - 1]?.focus();
    });

    head.append(titleEl, countPill, addStepBtn);
    drawRows();

    const collectChecked = () =>
      state
        .filter((s) => s.checked)
        .map((s) => s.text.trim())
        .filter(Boolean);

    const actions = make("div", "wr-actions");
    const approveBtn = icoBtn(
      "bolt",
      "Approve & Build Checked Steps",
      "button primary btn-xs",
      (b) => {
        const chosen = collectChecked();
        if (chosen.length === 0) return;
        switchToStandardModeIfNeeded();
        const promptEl = document.getElementById("prompt");
        const composer = document.getElementById("composer");
        if (!promptEl) return;
        promptEl.value = formatApprovedPlanPrompt(chosen);
        promptEl.dispatchEvent(new Event("input", { bubbles: true }));
        setIco(b, "check", `Executing ${chosen.length} step(s)...`, 13);
        const busy = !document.getElementById("send-later")?.hidden || document.getElementById("send")?.disabled;
        if (composer && !busy) {
          const go = () => composer.requestSubmit();
          setTimeout(globalThis.inThisChat?.(go) ?? go, 40);
        } else {
          promptEl.focus();
        }
      },
      "Switch from Plan to Standard mode and execute all checked steps",
    );

    const orbBtn = icoBtn(
      "cloud",
      "Run in worktree or remote agent",
      "button secondary btn-xs",
      () => {
        const chosen = collectChecked();
        if (chosen.length === 0) return;
        const promptText = formatApprovedPlanPrompt(chosen);
        if (globalThis.RecodeOrbFleet?.openModal) {
          globalThis.RecodeOrbFleet.openModal(promptText);
        } else {
          document.getElementById("nav-walkaway")?.click();
        }
      },
      "Dispatch the approved plan into an isolated background worktree or remote agent",
    );

    actions.append(approveBtn, orbBtn);
    card.append(head, listEl, actions);
    return card;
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
