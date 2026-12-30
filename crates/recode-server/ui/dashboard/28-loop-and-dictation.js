
// ---------- Ralph autonomous verification loop ----------
const RALPH_DONE_MARKER = "RALPH_DONE";

function renderRalphUi() {
  const pill = ui["composer-ralph-pill"];
  if (!pill || globalThis.isAway?.()) return;
  pill.hidden = !ralphState.active;
  if (ui["composer-ralph-label"]) {
    ui["composer-ralph-label"].textContent = `Ralph loop ${ralphState.iter}/${ralphState.max} · ${ralphState.goal.slice(0, 60)}`;
  }
}

function ralphIterationPrompt() {
  const head =
    ralphState.iter === 1
      ? `Autonomous Ralph loop (iteration 1 of ${ralphState.max}). Goal:\n${ralphState.goal}`
      : `Ralph loop iteration ${ralphState.iter} of ${ralphState.max}. Continue toward the same goal:\n${ralphState.goal}`;
  return `${head}\n\nInspect the current state, make the next focused change, then run the relevant build, lint, and test checks and fix any failures. When every check passes and the goal is fully met, end your reply with the exact line ${RALPH_DONE_MARKER}. Otherwise summarize what remains.`;
}

async function startRalphLoop(goal, max) {
  const here = stayHere();
  ralphState.active = true;
  ralphState.goal = goal;
  ralphState.max = max;
  ralphState.iter = 1;
  ralphState.lastAssistantText = "";
  renderRalphUi();
  const ok = await submitPromptText(ralphIterationPrompt());
  if (!ok) here(() => stopRalphLoop("Could not send the first iteration."));
}

function stopRalphLoop(reason) {
  if (!ralphState.active) return;
  const iters = ralphState.iter;
  ralphState.active = false;
  renderRalphUi();
  entry("status", "Ralph loop stopped", `${iters} iteration${iters === 1 ? "" : "s"}`, reason);
}

async function maybeAdvanceRalphLoop() {
  if (!ralphState.active || ended || finishing) return;
  const here = globalThis.stayHere?.() ?? ((run) => run());
  if (ralphState.lastAssistantText.includes(RALPH_DONE_MARKER)) {
    const iters = ralphState.iter;
    ralphState.active = false;
    renderRalphUi();
    entry("status", "Ralph loop complete", `${iters} iteration${iters === 1 ? "" : "s"}`, "The agent reported every check passing.");
    showMagicToast("Ralph loop complete", ralphState.goal.slice(0, 80), "ok");
    return;
  }
  if (ralphState.iter >= ralphState.max) {
    stopRalphLoop(`Reached the ${ralphState.max}-iteration limit without a ${RALPH_DONE_MARKER} signal. Review the remaining work.`);
    return;
  }
  ralphState.iter += 1;
  ralphState.lastAssistantText = "";
  renderRalphUi();
  const ok = await submitPromptText(ralphIterationPrompt());
  if (!ok) here(() => stopRalphLoop("Could not send the next iteration."));
}

ui["composer-ralph-stop-btn"]?.addEventListener("click", () => stopRalphLoop("Stopped from the composer."));

// ---------- Voice dictation ----------
let dictation = null;
let dictationBase = "";

function setDictationUi(on) {
  const btn = ui["composer-mic-btn"];
  if (!btn) return;
  btn.classList.toggle("is-recording", on);
  btn.setAttribute("aria-pressed", on ? "true" : "false");
  btn.title = on ? "Stop dictation" : "Voice dictation (click to start/stop)";
}

ui["composer-mic-btn"]?.addEventListener("click", () => {
  if (dictation) {
    dictation.stop();
    return;
  }
  const Recognition = window.SpeechRecognition || window.webkitSpeechRecognition;
  if (!Recognition) {
    showMagicToast("Voice dictation unavailable", "This browser does not support speech recognition. Try Chrome, Edge, or Safari.", "");
    return;
  }
  const rec = new Recognition();
  rec.continuous = true;
  rec.interimResults = true;
  rec.lang = navigator.language || "en-US";
  dictationBase = ui.prompt.value ? `${ui.prompt.value.replace(/\s+$/, "")} ` : "";
  rec.addEventListener("result", (ev) => {
    let finalText = "";
    let interim = "";
    for (let i = 0; i < ev.results.length; i++) {
      const r = ev.results[i];
      if (r.isFinal) finalText += r[0].transcript;
      else interim += r[0].transcript;
    }
    ui.prompt.value = `${dictationBase}${finalText}${interim}`;
    syncPromptRows();
    syncComposerReadyState();
  });
  rec.addEventListener("error", (ev) => {
    if (ev.error === "not-allowed" || ev.error === "service-not-allowed") {
      showMagicToast("Microphone blocked", "Allow microphone access for this page to dictate.", "");
    }
  });
  rec.addEventListener("end", () => {
    // It was given up for another chat, whose box is as it was left.
    if (dictation !== rec) return;
    dictation = null;
    setDictationUi(false);
    ui.prompt.focus();
  });
  try {
    rec.start();
    dictation = rec;
    setDictationUi(true);
  } catch {
    dictation = null;
    setDictationUi(false);
  }
});

/* Live UI: the server reads this page's files from a folder on disk (RECODE_UI_DIR), so an edit
   shows on reload. The pill says so, so a page that differs from the release is no surprise. */
async function showLiveUiPill() {
  const pill = $("live-ui-pill");
  if (!pill) return;
  try {
    const res = await fetch("/api/auth", { credentials: "same-origin" });
    const data = res.ok ? await res.json() : null;
    pill.hidden = data?.live_ui !== true;
    // Pick and Set saves to the source file only when this says live UI is on.
    if (data) document.documentElement.dataset.liveUi = data.live_ui === true ? "on" : "off";
  } catch (error) {
    // Unknown is not "off": the pill stays as it was, and the reason goes to the console.
    console.warn("Could not ask whether live UI is on:", error);
  }
}
showLiveUiPill();
