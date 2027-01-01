"use strict";
// The effort menu and keep rolling, beside the mode menu. Both are passed to the agent the chat
// starts (POST /api/orchestrator), which restarts it, so neither changes while a turn runs.
// dashboard.js owns the page state these read and set (ui, activeEffort, activeOrchestrator,
// sessionMode, active, pendingAction) and the helpers they call (switchOrchestrator,
// apiHeaders, setStatus, entry). It calls initRunChoices once at start and loadRunChoices when
// a session is ready or has another model. This file loads just before dashboard.js, so the functions exist by then.

const EFFORT_LABELS = {
  default: "Auto",
  low: "Low",
  medium: "Med",
  high: "High",
  xhigh: "XHigh",
  max: "Max",
  persistent: "Persistent",
};
const KEEP_ROLLING_MINUTES = 120;
/** `{ command, minutes }` while keep rolling is on, as the server last reported it. */
let keepRolling = null;
/** Whether the chat's model can decide itself how long it works on a message, as the server last reported it. */
let hasPersistentMode = false;

function effortTitle(effort) {
  if (effort === "default") return "Effort: the connection's default. Click to choose.";
  if (effort !== "persistent") return `Effort: ${effort}. Click to choose.`;
  return "Persistent: the model decides itself how long it works on a message, for up to 24 hours. Click to choose.";
}

function renderEffortUi() {
  if (globalThis.isAway?.()) return;
  const effort = EFFORT_LABELS[activeEffort] ? activeEffort : "default";
  if (ui["effort-label"]) ui["effort-label"].textContent = EFFORT_LABELS[effort];
  if (ui["effort-btn"]) {
    ui["effort-btn"].dataset.effort = effort;
    ui["effort-btn"].title = effortTitle(effort);
  }
  for (const choice of document.querySelectorAll("#effort-menu [data-effort]")) {
    const on = choice.dataset.effort === effort;
    choice.classList.toggle("active", on);
    choice.setAttribute("aria-checked", on ? "true" : "false");
    if (choice.dataset.effort === "persistent") choice.hidden = !hasPersistentMode && !on;
  }
  globalThis.__recodeSessionPrefs = { mode: activeOrchestrator, effort };
}

function renderKeepRollingUi() {
  if (globalThis.isAway?.()) return;
  const pill = document.getElementById("keep-rolling-btn");
  if (pill) {
    pill.dataset.on = keepRolling ? "true" : "false";
    pill.textContent = keepRolling ? "Rolling" : "Keep rolling";
    pill.title = keepRolling
      ? `Keep rolling until \`${keepRolling.command}\` passes, up to ${keepRolling.minutes} min${keepRolling.lock_tests ? " · tests locked" : ""}${keepRolling.sandboxed ? " · sandboxed" : ""}. Click to change.`
      : "Keep rolling: keep working until a check command passes.";
  }
  const off = document.getElementById("keep-rolling-off");
  if (off) off.hidden = !keepRolling;
}

/** A change restarts the agent: refuse it while a turn runs, and say why. */
function runChoicesBusy() {
  if (!active) return false;
  entry(
    "warning",
    "Wait for this turn",
    "busy",
    "Changing effort or keep rolling restarts the agent. Wait for the turn to end, or stop it first.",
  );
  return true;
}

/** The small menus of the message box, each with the button that opens it. */
const RUN_CHOICE_MENUS = [
  ["effort-menu", "effort-btn"],
  ["keep-rolling-pop", "keep-rolling-btn"],
  ["composer-plus-menu", "composer-plus-btn"],
];

function closeRunChoiceMenus(except) {
  for (const [menuId, buttonId] of RUN_CHOICE_MENUS) {
    if (menuId === except) continue;
    const menu = document.getElementById(menuId);
    if (menu) menu.hidden = true;
    document.getElementById(buttonId)?.setAttribute("aria-expanded", "false");
  }
}

/** Opens a menu of the message box above its button, inside the box. On a phone it goes from edge to edge (mobile.css). */
function placeOverButton(menu, button) {
  const box = menu.offsetParent?.getBoundingClientRect?.();
  const at = button?.getBoundingClientRect?.();
  if (!box?.width || !at?.width) return;
  const most = box.width - menu.offsetWidth - 10;
  const phone = innerWidth <= 780;
  menu.style.left = phone ? "" : `${Math.max(10, Math.min(at.left - box.left, most))}px`;
  menu.style.right = phone ? "" : "auto";
}

function toggleRunChoiceMenu(menuId, buttonId) {
  const menu = document.getElementById(menuId);
  if (!menu) return false;
  const opening = menu.hidden;
  if (opening) globalThis.RecodeClosePopovers?.("run-choices");
  closeRunChoiceMenus(menuId);
  menu.hidden = !opening;
  const button = document.getElementById(buttonId);
  if (opening) placeOverButton(menu, button);
  button?.setAttribute("aria-expanded", String(opening));
  return opening;
}

/** Sends a keep-rolling change; `until` is `{ command, minutes }` or `null` to turn it off. */
async function sendKeepRolling(until) {
  if (sessionMode !== "live" && sessionMode !== "demo") return;
  const here = globalThis.stayHere?.() ?? ((run) => run());
  setStatus("Updating", until ? `Keep rolling until \`${until.command}\` passes` : "Keep rolling off");
  try {
    const res = await fetch("/api/orchestrator", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ until }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      here(() => entry("warning", "Keep rolling not changed", `HTTP ${res.status}`, data.message || ""));
      return;
    }
    here(() => {
      keepRolling = data.until || null;
      renderKeepRollingUi();
    });
  } finally {
    here(() => {
      setStatus("Ready", "Waiting for your next instruction");
      pendingAction = null;
    });
  }
}

/** Reads the chat's effort and keep rolling from the server, so a reload shows what is in force. */
async function loadRunChoices() {
  const here = globalThis.stayHere?.() ?? ((run) => run());
  try {
    const res = await fetch("/api/orchestrator", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    const data = await res.json();
    here(() => {
      if (typeof data.effort === "string" && EFFORT_LABELS[data.effort]) activeEffort = data.effort;
      keepRolling = data.until || null;
      hasPersistentMode = data.persistent === true;
    });
  } catch {
    // The controls keep what they show; the next change reports any failure.
  }
  here(() => {
    renderEffortUi();
    renderKeepRollingUi();
  });
}

function initRunChoices() {
  renderEffortUi();
  renderKeepRollingUi();
  ui["effort-btn"]?.setAttribute("aria-haspopup", "menu");
  ui["effort-btn"]?.addEventListener("click", (event) => {
    event.stopPropagation();
    if (!runChoicesBusy()) toggleRunChoiceMenu("effort-menu", "effort-btn");
  });
  for (const choice of document.querySelectorAll("#effort-menu [data-effort]")) {
    choice.addEventListener("click", () => {
      closeRunChoiceMenus();
      const effort = choice.dataset.effort;
      if (effort && effort !== activeEffort && !runChoicesBusy()) {
        pendingAction = switchOrchestrator(activeOrchestrator, effort);
      }
    });
  }
  document.getElementById("composer-plus-btn")?.addEventListener("click", (event) => {
    event.stopPropagation();
    toggleRunChoiceMenu("composer-plus-menu", "composer-plus-btn");
  });
  // Whatever is chosen there, the menu has done its work.
  document.getElementById("composer-plus-menu")?.addEventListener("click", () => closeRunChoiceMenus("keep-rolling-pop"));
  document.getElementById("composer-keep-rolling")?.addEventListener("click", () => {
    document.getElementById("keep-rolling-btn")?.click();
  });
  document.getElementById("keep-rolling-btn")?.addEventListener("click", (event) => {
    event.stopPropagation();
    if (runChoicesBusy() || !toggleRunChoiceMenu("keep-rolling-pop", "keep-rolling-btn")) return;
    const command = document.getElementById("keep-rolling-cmd");
    const minutes = document.getElementById("keep-rolling-min");
    const lockBox = document.getElementById("keep-rolling-lock-tests");
    const sandBox = document.getElementById("keep-rolling-sandboxed");
    if (command) command.value = keepRolling?.command || command.value;
    if (minutes) minutes.value = String(keepRolling?.minutes || minutes.value || KEEP_ROLLING_MINUTES);
    if (lockBox) lockBox.checked = Boolean(keepRolling?.lock_tests);
    if (sandBox) sandBox.checked = Boolean(keepRolling?.sandboxed);
    command?.focus();
  });
  document.getElementById("keep-rolling-on")?.addEventListener("click", () => {
    const command = document.getElementById("keep-rolling-cmd")?.value.trim() || "";
    const minutes = Number(document.getElementById("keep-rolling-min")?.value || KEEP_ROLLING_MINUTES);
    const lockTests = Boolean(document.getElementById("keep-rolling-lock-tests")?.checked);
    const sandboxed = Boolean(document.getElementById("keep-rolling-sandboxed")?.checked);
    if (!command) {
      entry("warning", "Keep rolling", "no check", "Type the command that passes when the work is done, such as `cargo test`.");
      return;
    }
    closeRunChoiceMenus();
    const payload = { command, minutes };
    if (lockTests) payload.lock_tests = true;
    if (sandboxed) payload.sandboxed = true;
    if (!runChoicesBusy()) pendingAction = sendKeepRolling(payload);
  });
  document.getElementById("keep-rolling-off")?.addEventListener("click", () => {
    closeRunChoiceMenus();
    if (!runChoicesBusy()) pendingAction = sendKeepRolling(null);
  });
  document.getElementById("keep-rolling-cmd")?.addEventListener("keydown", (event) => {
    if (event.key === "Enter") document.getElementById("keep-rolling-on")?.click();
    if (event.key === "Escape") closeRunChoiceMenus();
  });
  document.addEventListener("click", (event) => {
    const path = event.composedPath();
    for (const [id, btnId] of RUN_CHOICE_MENUS) {
      const menu = document.getElementById(id);
      const btn = document.getElementById(btnId);
      if (menu && !menu.hidden && !path.includes(menu) && !(btn && path.includes(btn))) closeRunChoiceMenus();
    }
  }, true);
}
