
function postMacShellMessage(payload) {
  window.webkit?.messageHandlers?.recodeWindow?.postMessage(payload);
}

function closeWorkspacePopover() {
  if (ui["workspace-popover"]) ui["workspace-popover"].hidden = true;
  ui["workspace-trigger"]?.setAttribute("aria-expanded", "false");
}

function openWorkspacePopover() {
  closeTransientPopovers("workspace-popover");
  if (!ui["workspace-popover"]) return;
  if (ui["workspace-native-picker"]) {
    ui["workspace-native-picker"].hidden =
      standaloneBrowserOs || !(document.documentElement.dataset.shell === "mac-app" || workspacesState?.native_picker);
  }
  // Without the Recodeing program the files are in this browser only.
  document.getElementById("export-zip-section").hidden = !standaloneBrowserOs;
  ui["workspace-popover"].hidden = false;
  ui["workspace-trigger"]?.setAttribute("aria-expanded", "true");
  setBanner(ui["workspace-feedback"], "");
  void loadWorkspaces();
}

function closeChangesModal() {
  if (ui["changes-modal"]) ui["changes-modal"].hidden = true;
  ui["changes-trigger"]?.setAttribute("aria-expanded", "false");
}

function openChangesModal() {
  closeTransientPopovers("changes-modal");
  if (!ui["changes-modal"]) return;
  ui["changes-modal"].hidden = false;
  ui["changes-trigger"]?.setAttribute("aria-expanded", "true");
  setBanner(ui["changes-feedback"], "");
  void loadChanges(true);
  void loadChangesPrStatus();
  renderChangesCommentsBar();
}

/** Opens the changes at the file `path`. */
function showChange(path) {
  selectedDiffPath = path;
  diffPathPicked = true;
  openChangesModal();
}

const cliName = (cli) => ({ claude: "Claude Code", codex: "Codex", pi: "Pi" })[cli] ?? cli;

function renderOnboarding(data) {
  const card = ui["onboarding-card"];
  const actions = ui["onboarding-actions"];
  if (!card || !actions) return;
  if (sessionMode !== "live" || onboardingDismissed || !data?.onboarding) {
    card.hidden = true;
    return;
  }
  const ob = data.onboarding;
  const hasCli = Array.isArray(ob.installed_clis) && ob.installed_clis.length > 0;
  if (ob.has_provider_key) {
    card.hidden = true;
    return;
  }
  card.hidden = false;
  actions.replaceChildren();
  if (hasCli) {
    if (ui["onboarding-desc"]) {
      ui["onboarding-desc"].textContent = safe(
        `${ob.installed_clis.map(cliName).join(" and ")} ${ob.installed_clis.length === 1 ? "is" : "are"} on this computer. Start with the plan you have there, or connect a model.`,
      );
    }
    for (const cli of ob.installed_clis) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "button primary btn-xs";
      btn.textContent = `Use ${cliName(cli)}`;
      btn.addEventListener("click", () => {
        if (ui["cli-worker-select"]) ui["cli-worker-select"].value = cli;
        pendingAction = saveOrchestratorConfig();
        card.hidden = true;
      });
      actions.append(btn);
    }
  }
}

function renderWorkspacesUi(data) {
  if (!data) return;
  workspacesState = data;
  if (ui["workspace-name"]) ui["workspace-name"].textContent = safe(data.current_name || "Project");
  if (data.current_name) document.title = `${safe(data.current_name)}, Recodeing`;
  if (ui["workspace-native-picker"]) {
    ui["workspace-native-picker"].hidden =
      standaloneBrowserOs || !(document.documentElement.dataset.shell === "mac-app" || data.native_picker);
  }
  const currentPath = data.current_path || data.current;
  if (ui.project && currentPath) {
    ui.project.textContent = shortProjectLabel(currentPath);
    ui.project.title = safe(currentPath);
  }
  // Such as that it is the home folder, or read-only.
  const notice = document.getElementById("folder-notice");
  if (notice) {
    notice.textContent = (Array.isArray(data.notices) ? data.notices : []).map(safe).join(" ");
    notice.hidden = notice.textContent === "";
  }
  const list = ui["workspace-recent-list"];
  if (list) {
    list.replaceChildren();
    for (const item of Array.isArray(data.recent) ? data.recent : []) {
      const li = document.createElement("li");
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "workspace-item-btn";
      const missing = item.exists === false;
      btn.disabled = missing;
      const nameSpan = document.createElement("strong");
      nameSpan.textContent = safe(item.name || item.path);
      const pathSpan = document.createElement("span");
      pathSpan.className = "saved-take-meta";
      pathSpan.textContent = safe(
        item.current ? `Open now, ${item.path}` : missing ? `Not there any more, ${item.path}` : item.path,
      );
      btn.append(nameSpan, pathSpan);
      btn.addEventListener("click", () => {
        if (!item.current && !missing) pendingAction = switchWorkspacePath(item.path);
      });
      li.append(btn);
      list.append(li);
    }
  }

  const dogu = data.dogu || {};
  if (ui["dogu-status-badge"]) {
    ui["dogu-status-badge"].textContent = dogu.enabled ? "On" : dogu.installed ? "Off" : "Not installed";
    ui["dogu-status-badge"].className = dogu.enabled ? "provider-badge connected" : "provider-badge";
  }
  if (ui["dogu-toggle-btn"]) ui["dogu-toggle-btn"].textContent = dogu.enabled ? "Turn off" : "Turn on";
  if (ui["dogu-hint"]) {
    ui["dogu-hint"].textContent = dogu.installed
      ? "With dogu, agents call your MCP servers as code, so the tools take less room in a chat."
      : `dogu is not on this computer yet. Install it with ${dogu.install_cmd || "curl -fsSL https://raw.githubusercontent.com/New1Direction/dogu/main/install.sh | sh"}`;
  }
  renderOnboarding(data);
}

async function loadWorkspaces() {
  try {
    const res = await fetch("/api/workspaces", { credentials: "same-origin", headers: apiHeaders(false) });
    if (res.ok) renderWorkspacesUi(await res.json());
  } catch {}
}

/** Opens the folder at `path`, and says whether it is open now. Why not stands in the panel, or in a note when that is closed. */
async function switchWorkspacePath(path) {
  // The dashboard ends the chats of the folder that is left.
  if (openChats.some((chat) => stateOf(chat).active)
    && !confirm(`An agent is still working in ${safe(workspacesState?.current_name || "this folder")}. It stops when you open another folder.\n\nOpen the other folder?`)) return false;
  const go = globalThis.holdMessages?.();
  const wrong = (why) => {
    if (ui["workspace-popover"]?.hidden === false) setBanner(ui["workspace-feedback"], safe(why), "error");
    else showMagicToast("The folder did not open", why, "error");
    return false;
  };
  try {
    setBanner(ui["workspace-feedback"], "Opening…");
    const res = await fetch("/api/workspaces/switch", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ path }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) return wrong(data.message || `It could not be opened (HTTP ${res.status}).`);
    renderWorkspacesUi(data);
    clearTimelineEntries();
    if (ui["workspace-path-input"]) ui["workspace-path-input"].value = "";
    setBanner(ui["workspace-feedback"], `${data.current_name} is open.`, "ok");
    postMacShellMessage({ action: "syncWorkspace", path: data.current });
    globalThis.recodeProjectSwitched();
    return true;
  } catch {
    return wrong("The dashboard did not answer.");
  } finally {
    pendingAction = null;
    go?.();
  }
}
// Loads again what the page shows of a project, for the one that is open now. Its models replace the other's.
globalThis.recodeProjectSwitched = () => {
  globalThis.recodeForgetOtherChats?.();
  leaveFolder();
  if (sandboxRunning) appendSandboxOutput("[project switched: the sandbox above stays with the other project]");
  setSandboxBanner("", false);
  for (const load of [loadChanges, loadSavedTakes, loadLearnSuggestions, loadSandboxStatus, loadThemes, loadOrchestratorConfig, loadFilesList, () => loadProviders(true)]) void load();
};
globalThis.recodeSwitchWorkspace = (p) => (p ? (pendingAction = switchWorkspacePath(p)) : Promise.resolve(false));

async function toggleDoguMcp() {
  const currentlyEnabled = Boolean(workspacesState?.dogu?.enabled);
  try {
    const res = await fetch("/api/dogu/toggle", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ enabled: !currentlyEnabled, sync: true }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setModelsFeedback(data.message || "dogu was not changed.", "error");
      return;
    }
    renderWorkspacesUi(data);
    setModelsFeedback(
      !currentlyEnabled
        ? "dogu is on, from the next chat on."
        : "dogu is off, from the next chat on.",
      "ok",
    );
  } catch {
    setModelsFeedback("The dashboard did not answer, so dogu was not changed.", "error");
  } finally {
    pendingAction = null;
  }
}

// renderChangesUi, which draws the Changes panel and the chat's changes bar, is in changes-panel.js.

async function loadChanges(showErrors = false) {
  try {
    const res = await fetch("/api/changes", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    const data = await res.json();
    renderChangesUi(data);
  } catch {
    if (showErrors) {
      setBanner(ui["changes-feedback"], "Could not inspect workspace changes.", "error");
    }
  }
}

async function pushChangesUi() {
  try {
    setBanner(ui["changes-feedback"], "Pushing to remote...");
    const res = await fetch("/api/changes/push", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["changes-feedback"], safe(data.message || "git push failed."), "error");
      return;
    }
    setBanner(ui["changes-feedback"], safe(data.output || "Pushed to remote."), "ok");
  } catch {
    setBanner(ui["changes-feedback"], "Network error while pushing.", "error");
  } finally {
    pendingAction = null;
  }
}

ui["changes-commit-btn"]?.addEventListener("click", () => {
  pendingAction = commitChangesUi();
});
// Asks the agent to split the uncommitted changes into a few clean commits. It runs as a
// normal task in the chat, under the same permission mode; it never pushes.
const TIDY_COMMITS_PROMPT = [
  "Tidy my uncommitted changes into a few clean commits.",
  "Group related changes into one commit each, in an order that builds up logically.",
  "When one file mixes unrelated changes, stage only part of it (for example `git apply --cached` with a partial patch).",
  "Write short, clear messages in this project's style (look at `git log` first).",
  "Only commit what is already changed: do not edit any file, push, or rewrite existing commits.",
  "When you are done, show the new commits with `git log --oneline` and say if anything was left uncommitted.",
].join(" ");
ui["changes-tidy-btn"]?.addEventListener("click", () => {
  if (active) {
    setBanner(ui["changes-feedback"], "The agent is working. Tidy the commits when it finishes.", "error");
    return;
  }
  if (typeof closeChangesModal === "function") closeChangesModal();
  void submitPromptText(TIDY_COMMITS_PROMPT);
});
ui["changes-commit-msg"]?.addEventListener("keydown", (ev) => {
  if (ev.key === "Enter") {
    ev.preventDefault();
    pendingAction = commitChangesUi();
  }
});
ui["changes-push-btn"]?.addEventListener("click", () => {
  pendingAction = pushChangesUi();
});

function setRoleStatus(role, badgeText, running, detail) {
  const badge = ui[`role-badge-${role}`];
  if (badge) {
    badge.textContent = safe(badgeText);
    badge.className = running ? "swarm-badge running" : "swarm-badge";
  }
  const desc = ui[`role-status-${role}`];
  if (desc && detail) {
    desc.textContent = safe(detail);
  }
}

function pushLiveFeed(text, meta = "") {
  const feed = ui["orch-live-feed"];
  if (!feed) return;
  if (!liveFeedInitialized) {
    feed.replaceChildren();
    liveFeedInitialized = true;
  }
  const row = document.createElement("div");
  row.className = "orch-live-feed-item";
  const left = document.createElement("span");
  left.textContent = safe(text);
  const right = document.createElement("span");
  right.className = "orch-live-feed-meta";
  right.textContent = safe(meta);
  row.append(left, right);
  feed.prepend(row);
  while (feed.children.length > 25) {
    feed.lastElementChild?.remove();
  }
}

function observeOrchestrationEvent(event) {
  if (!event || typeof event !== "object") return;
  const kind = event.type === "system" ? event.subtype : event.type;
  const isOver = event.type === "dashboard" && (event.subtype === "closed" || event.subtype === "error");
  if (kind === "tool_started") {
    const name = String(event.name || "");
    if (name === "delegate_investigation" || name === "delegate_investigations") {
      setRoleStatus("investigator", "Working", true);
      setRoleStatus("scout", "Working", true);
      pushLiveFeed("Helpers look around in the project");
    } else if (name === "delegate_edit" || name === "delegate_edit_batch") {
      setRoleStatus("builder", "Working", true);
      pushLiveFeed("A helper makes changes in a copy");
    }
  } else if (kind === "user" && Array.isArray(event.message?.content)) {
    for (const block of event.message.content) {
      if (block?.type === "tool_result" && typeof block.content === "string") {
        try {
          const parsed = JSON.parse(block.content);
          if (parsed?.verification) {
            const v = parsed.verification;
            setRoleStatus(
              "reviewer",
              v.passed ? "Passed" : "Failed",
              false,
              `${v.command}, ${v.attempts === 1 ? "1 try" : `${v.attempts} tries`}${v.escalated ? `, the last with ${v.model_used}` : ""}`,
            );
            pushLiveFeed(
              `${v.command} ${v.passed ? "passed" : "failed"}`,
              v.model_used,
            );
          } else if (parsed?.worker_runtime && parsed.worker_runtime !== "native") {
            pushLiveFeed(
              `A helper finished. Files changed: ${parsed.changed_path_count || 0}`,
              parsed.worker_runtime,
            );
          }
        } catch {
          // Non-JSON tool output; ignore.
        }
      }
    }
  } else if (isOver || kind === "turn_finished" || kind === "idle" || kind === "turn_failed") {
    const isStopped = isOver || kind === "turn_failed" || event.stop_reason === "cancelled";
    for (const r of ["investigator", "scout", "builder", "reviewer"]) {
      const badge = ui[`role-badge-${r}`];
      if (badge?.classList.contains("running")) {
        setRoleStatus(r, isStopped ? "Stopped" : "Idle", false);
      }
    }
    if (kind === "turn_finished" && !isStopped) {
      pushLiveFeed("The turn is finished");
    }
  }
}

function switchOrchSubtab(tab) {
  const rulesGroup = {
    toolbox: { tab: ui["orch-tab-toolbox"], panel: ui["orch-panel-toolbox"] },
    routing: { tab: ui["orch-tab-routing"], panel: ui["orch-panel-routing"] },
    hooks: { tab: ui["orch-tab-hooks"], panel: ui["orch-panel-hooks"] },
  };
  const labsGroup = {
    arena: { tab: ui["orch-tab-arena"], panel: ui["orch-panel-arena"] },
    automations: { tab: ui["orch-tab-automations"], panel: ui["orch-panel-automations"] },
    shared: { tab: ui["orch-tab-shared"], panel: ui["orch-panel-shared"] },
  };
  const targetGroup = Object.hasOwn(labsGroup, tab) ? labsGroup : rulesGroup;
  for (const [k, item] of Object.entries(targetGroup)) {
    const activeTab = k === tab;
    if (item.tab) {
      item.tab.classList.toggle("active", activeTab);
      item.tab.setAttribute("aria-selected", activeTab ? "true" : "false");
      if (activeTab) item.tab.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    }
    if (item.panel) item.panel.hidden = !activeTab;
  }
  if (tab === "toolbox") {
    void loadToolbox();
    void loadLearnSuggestions();
  }
  if (tab === "hooks") {
    void loadGateConfig();
  }
  if (tab === "automations") {
    void loadAutomations();
  }
}

function syncArenaMixSelects(models) {
  for (const [sel, preferredIdx] of [
    [ui["arena-mix-a"], 0],
    [ui["arena-mix-b"], 1],
  ]) {
    if (!sel) continue;
    const prev = sel.value;
    sel.replaceChildren();
    for (const item of Array.isArray(models) ? models : []) {
      const opt = document.createElement("option");
      opt.value = `${item.provider}::${item.model}`;
      opt.textContent = safe(`${item.provider} / ${item.model}`);
      sel.append(opt);
    }
    if (prev && Array.from(sel.options).some((o) => o.value === prev)) {
      sel.value = prev;
    } else if (sel.options[preferredIdx]) {
      sel.selectedIndex = preferredIdx;
    }
  }
}

async function runArenaComparison() {
  const task = ui["arena-task-input"]?.value?.trim() || "";
  if (!task) {
    setBanner(ui["arena-feedback"], "Write down a task first.", "error");
    return;
  }
  // The lists hold the server's models, so they are empty until it has answered.
  if (!providersState) await loadProviders(false);
  const [pA, mA] = (ui["arena-mix-a"]?.value || "").split("::");
  const [pB, mB] = (ui["arena-mix-b"]?.value || "").split("::");
  if (!mA || !mB) {
    setBanner(ui["arena-feedback"], "Choose two models first.", "error");
    return;
  }
  try {
    setBanner(ui["arena-feedback"], "Both are at work…");
    const res = await fetch("/api/arena/run", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({
        task,
        verify_command: ui["verify-cmd-input"]?.value?.trim() || null,
        mix_a: { provider: pA, model: mA },
        mix_b: { provider: pB, model: mB },
      }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["arena-feedback"], data.message || "The comparison did not run.", "error");
      return;
    }
    const container = ui["arena-results"];
    if (container) {
      container.replaceChildren();
      for (const [title, arm] of [
        ["First model", data.arm_a],
        ["Second model", data.arm_b],
      ]) {
        if (!arm) continue;
        const card = document.createElement("section");
        card.className = "swarm-card";
        const head = document.createElement("div");
        head.className = "orch-config-sub";
        head.textContent = safe(
          arm.elapsed_ms !== null && arm.elapsed_ms !== undefined
            ? `${title}, ${arm.ok ? "finished" : "failed"} after ${(arm.elapsed_ms / 1000).toFixed(1)} s`
            : `${title}, not run`,
        );
        const h = document.createElement("h2");
        h.textContent = safe(arm.label || title);
        const pre = document.createElement("p");
        pre.textContent = safe(arm.excerpt || "");
        card.append(head, h, pre);
        container.append(card);
      }
    }
    setBanner(
      ui["arena-feedback"],
      data.note || "Both are finished.",
      data.mode === "live" ? "ok" : "",
    );
  } catch {
    setBanner(ui["arena-feedback"], "The dashboard did not answer.", "error");
  } finally {
    pendingAction = null;
  }
}

function renderLearnSuggestions(data) {
  if (!data) return;
  showCount(ui["learn-takes-badge"], data.inspected_takes, `From ${data.inspected_takes === 1 ? "1 chat" : `${data.inspected_takes} chats`}`);
  const list = ui["learn-suggestions-list"];
  if (!list) return;
  list.replaceChildren();
  const sugs = Array.isArray(data.suggestions) ? data.suggestions : [];
  if (sugs.length === 0) {
    const p = document.createElement("p");
    p.className = "toolbox-empty";
    p.textContent = "Nothing to suggest now.";
    list.append(p);
    return;
  }
  for (const s of sugs) {
    const label = document.createElement("label");
    label.className = "learn-item";
    const cb = document.createElement("input");
    cb.type = "checkbox";
    cb.checked = true;
    cb.dataset.ruleMarkdown = s.rule_markdown;
    const textWrap = document.createElement("div");
    const strong = document.createElement("strong");
    strong.textContent = safe(s.title);
    const small = document.createElement("small");
    small.textContent = safe(s.rationale);
    const code = document.createElement("code");
    code.textContent = safe(s.rule_markdown);
    textWrap.append(strong, small, code);
    label.append(cb, textWrap);
    list.append(label);
  }
}

async function loadLearnSuggestions() {
  try {
    const res = await fetch("/api/learn/suggestions", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    const data = await res.json();
    renderLearnSuggestions(data);
  } catch {
    // Non-fatal UI refresh failure.
  }
}

async function applySelectedLearnRules() {
  const list = ui["learn-suggestions-list"];
  if (!list) return;
  const selected = Array.from(list.querySelectorAll("input[type='checkbox']:checked"))
    .map((cb) => cb.dataset.ruleMarkdown || "")
    .filter(Boolean);
  if (selected.length === 0) {
    setBanner(ui["learn-feedback"], "Choose at least one.", "error");
    return;
  }
  try {
    setBanner(ui["learn-feedback"], "Adding…");
    const res = await fetch("/api/learn/apply", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ rules: selected }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["learn-feedback"], data.message || "Nothing was added.", "error");
      return;
    }
    setBanner(
      ui["learn-feedback"],
      `Added ${Number(data.applied || 0)} to ${data.rules_file || ".recode/rules.md"}.`,
      "ok",
    );
    void loadLearnSuggestions();
  } catch {
    setBanner(ui["learn-feedback"], "Nothing was added: the dashboard did not answer.", "error");
  } finally {
    pendingAction = null;
  }
}

ui["workspace-trigger"]?.addEventListener("click", (event) => {
  event.stopPropagation();
  if (ui["workspace-popover"]?.hidden) openWorkspacePopover();
  else closeWorkspacePopover();
});
ui["workspace-close"]?.addEventListener("click", closeWorkspacePopover);
ui["workspace-choose-folder-btn"]?.addEventListener("click", () => {
  if (document.documentElement.dataset.shell === "mac-app") {
    closeWorkspacePopover();
    postMacShellMessage({ action: "chooseProject" });
  } else {
    void globalThis.RecodeAgentReady?.pickNativeWorkspace?.();
  }
});
ui["workspace-path-form"]?.addEventListener("submit", (event) => {
  event.preventDefault();
  const path = ui["workspace-path-input"]?.value?.trim() || "";
  if (!path) return;
  pendingAction = switchWorkspacePath(path);
});
document.getElementById("onboarding-connect")?.addEventListener("click", openModelsModal);
ui["onboarding-dismiss"]?.addEventListener("click", () => {
  onboardingDismissed = true;
  if (ui["onboarding-card"]) ui["onboarding-card"].hidden = true;
});
ui["dogu-toggle-btn"]?.addEventListener("click", () => {
  pendingAction = toggleDoguMcp();
});

ui["changes-trigger"]?.addEventListener("click", (event) => {
  event.stopPropagation();
  if (ui["changes-modal"]?.hidden) openChangesModal();
  else closeChangesModal();
});
ui["changes-close"]?.addEventListener("click", closeChangesModal);
ui["changes-refresh-btn"]?.addEventListener("click", () => void loadChanges(true));
ui["checkpoint-save-btn"]?.addEventListener("click", () => {
  pendingAction = createCheckpoint();
});
ui["checkpoint-rewind-btn"]?.addEventListener("click", () => {
  pendingAction = rewindToCheckpoint();
});

ui["orch-tab-routing"]?.addEventListener("click", () => switchOrchSubtab("routing"));
ui["orch-tab-hooks"]?.addEventListener("click", () => switchOrchSubtab("hooks"));
ui["orch-tab-arena"]?.addEventListener("click", () => switchOrchSubtab("arena"));
ui["orch-tab-automations"]?.addEventListener("click", () => switchOrchSubtab("automations"));
ui["orch-tab-shared"]?.addEventListener("click", () => switchOrchSubtab("shared"));
ui["orch-tab-toolbox"]?.addEventListener("click", () => switchOrchSubtab("toolbox"));
ui["arena-run-btn"]?.addEventListener("click", () => {
  pendingAction = runArenaComparison();
});
ui["learn-apply-btn"]?.addEventListener("click", () => {
  pendingAction = applySelectedLearnRules();
});
ui["learn-refresh-btn"]?.addEventListener("click", () => void loadLearnSuggestions());

ui["theme-filter-pills"]?.querySelectorAll("[data-theme-filter]").forEach((pill) => {
  pill.addEventListener("click", () => {
    themeFilter = pill.dataset.themeFilter || "all";
    renderThemePopoverControls();
  });
});

ui["backdrop-toggle"]?.addEventListener("change", () => {
  backdropEnabled = Boolean(ui["backdrop-toggle"].checked);
  const current = loadedThemes.find((t) => t.id === activeThemeId);
  if (current) {
    applyTheme(current, activeFontOverride);
  }
});

ui["scene-time-pills"]?.querySelectorAll("[data-scene-time]").forEach((pill) => {
  pill.addEventListener("click", () => {
    sceneTimeOverride = pill.dataset.sceneTime || "auto";
    const current = loadedThemes.find((t) => t.id === activeThemeId);
    if (current) {
      applyTheme(current, activeFontOverride);
    } else {
      renderThemePopoverControls();
    }
  });
});

setInterval(() => {
  if (sceneTimeOverride !== "auto" || !backdropEnabled || !ui["backdrop-layer"]) return;
  const current = loadedThemes.find((t) => t.id === activeThemeId);
  if (current?.backdrop) {
    window.RecodeBackdrop?.render(
      ui["backdrop-layer"],
      current.backdrop,
      sceneTimeOverride,
      latestMeterSnapshot,
    );
  }
}, 5 * 60 * 1000);
