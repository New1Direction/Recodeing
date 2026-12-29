
// ---------- Leapfrog Upgrades: Toasts/Notifications, !Shell, Vision, Plan Gate, Diff Comments & PR/CI, Worktree Command Center, Hooks & Gates, Automations ----------
let desktopNotifyEnabled = false;
let pendingDiffComments = [];
let threadsState = [];
let threadsPollTimer = null;
let lastKnownRunningThreads = new Set();
let activeThreadsFilter = "all";
let gateConfigState = { hooks: [], rules: [], presets: {} };
let automationsData = { automations: [], runs: [], presets: [] };

function showMagicToast(title, detail = "", tone = "") {
  const stack = ui["magic-toast-stack"];
  if (!stack) return;
  const el = document.createElement("div");
  el.className = tone ? `magic-toast ${tone}` : "magic-toast";
  const t = document.createElement("strong");
  t.textContent = safe(title);
  el.append(t);
  if (detail) {
    const d = document.createElement("span");
    d.textContent = safe(detail);
    el.append(d);
  }
  stack.append(el);
  while (stack.childElementCount > 4) {
    stack.firstElementChild?.remove();
  }
  setTimeout(() => {
    el.remove();
  }, 3600);
}

function notifyUser(title, body = "") {
  showMagicToast(title, body, "ok");
  if (!desktopNotifyEnabled || typeof window.Notification !== "function") return;
  if (Notification.permission === "granted") {
    try {
      new Notification(title, { body });
    } catch {
      // Ignore blocked notifications in headless contexts.
    }
  }
}

ui["notify-toggle-btn"]?.addEventListener("click", async () => {
  if (!desktopNotifyEnabled && typeof window.Notification === "function" && Notification.permission === "default") {
    try { await Notification.requestPermission(); } catch {}
  }
  desktopNotifyEnabled = !desktopNotifyEnabled;
  ui["notify-toggle-btn"]?.setAttribute("aria-pressed", desktopNotifyEnabled ? "true" : "false");
  showMagicToast(
    desktopNotifyEnabled ? "Desktop alerts enabled" : "Desktop alerts muted",
    desktopNotifyEnabled ? "We'll alert you when parallel threads or automations finish." : "Silent mode active.",
    "ok",
  );
});

function syncPromptRows() {
  const ta = ui.prompt;
  if (!ta) return;
  ta.style.height = "auto";
  if (!ta.value) { ta.rows = 1; ta.style.height = ""; return; }
  const sh = Number(ta.scrollHeight || 0);
  if (sh > 0) ta.style.height = `${Math.min(180, Math.max(32, sh))}px`;
  else ta.rows = Math.min(6, Math.max(1, ta.value.split("\n").length));
}
if (ui.composer && typeof ResizeObserver !== "undefined") new ResizeObserver(syncPromptRows).observe(ui.composer);

function syncBangShellState() {
  if (!ui.prompt || globalThis.isAway?.()) return;
  if (!ui.prompt.value) syncPromptRows();
  const isBang = ui.prompt.value.trimStart().startsWith("!");
  ui.composer?.classList.toggle("is-shell-mode", isBang);
  if (ui["composer-bang-pill"]) ui["composer-bang-pill"].hidden = !isBang;
}

async function runInlineBangShell(command) {
  switchView("session");
  entry("user", "You", "!shell", `!${command}`);
  const row = entry("tool", `!${command}`, "running", "Executing in workspace…", "", {
    standalone: true,
  });
  // Tool rows render as collapsible activity rows, which have no `.entry-main` or `.entry-tag`.
  const bodyWrap = row.querySelector(".entry-main") || row.querySelector(".activity-detail");
  try {
    const postShell = (confirmed) =>
      fetch("/api/shell/exec", {
        method: "POST",
        credentials: "same-origin",
        headers: apiHeaders(true),
        body: JSON.stringify({ command, confirmed }),
      });
    let res = await postShell(false);
    let data = await res.json().catch(() => ({}));
    if (res.status === 409 && data.error === "needs_confirmation") {
      // Guarded (Ask): the server runs nothing until the person confirms this one command.
      if (confirm(`Run this command on your machine, outside the sandbox?\n\n${command}`)) {
        res = await postShell(true);
        data = await res.json().catch(() => ({}));
      } else {
        const declinedTag = row.querySelector(".entry-tag") || row.querySelector(".activity-state");
        if (declinedTag) {
          declinedTag.textContent = "not run";
          declinedTag.classList.remove("state-running");
        }
        row.querySelector(".entry-body")?.remove();
        return;
      }
    }
    const legacyBody = row.querySelector(".entry-body");
    if (legacyBody) legacyBody.remove();
    const ok = Boolean(data.ok);
    const statusTag = row.querySelector(".entry-tag") || row.querySelector(".activity-state");
    if (statusTag) {
      statusTag.textContent = res.ok && ok ? "done" : "error";
      statusTag.classList.remove("state-running");
    }
    row.querySelector("details.activity-row")?.setAttribute("open", "");
    const card = document.createElement("div");
    card.className = "shell-result-card";
    const head = document.createElement("div");
    head.className = "shell-result-head";
    const pill = document.createElement("span");
    pill.className = ok ? "shell-exit-pill ok" : "shell-exit-pill err";
    pill.textContent = res.ok ? `exit ${Number(data.exit_code ?? 0)} · ${Number(data.duration_ms || 0)}ms` : `HTTP ${res.status}`;
    head.append(pill);
    if (!ok || !res.ok) {
      const fixBtn = document.createElement("button");
      fixBtn.type = "button";
      fixBtn.className = "button secondary tiny";
      fixBtn.textContent = "Fix in Chat";
      fixBtn.addEventListener("click", () => {
        const snippet = String(data.stderr || data.stdout || data.message || "").slice(0, 600);
        if (ui.prompt) {
          ui.prompt.value = `This command failed (\`${command}\`, exit ${data.exit_code ?? 1}):\n\`\`\`\n${snippet}\n\`\`\`\nPlease diagnose and fix it.`;
          ui.prompt.focus();
        }
      });
      head.append(fixBtn);
    }
    const pre = document.createElement("pre");
    pre.className = "shell-result-pre";
    const outCombined = [data.stdout, data.stderr, !res.ok ? data.message : ""].filter(Boolean).join("\n").trim();
    pre.textContent = outCombined || "(no output)";
    card.append(head, pre);
    bodyWrap?.append(card);
  } catch {
    showMagicToast("Shell command failed", "Could not reach /api/shell/exec.", "");
  }
}

function renderComposerAttachments() {
  const strip = ui["composer-attachments"];
  if (!strip || globalThis.isAway?.()) return;
  strip.replaceChildren();
  if (pendingAttachments.length === 0) {
    strip.hidden = true;
    controls();
    return;
  }
  strip.hidden = false;
  for (const att of pendingAttachments) {
    const chip = document.createElement("div");
    chip.className = "composer-att-chip";
    const img = document.createElement("img");
    img.className = "composer-att-thumb";
    img.src = att.dataUrl;
    img.alt = safe(att.name);
    img.title = "Open";
    img.addEventListener("click", () => openImageViewer(att.dataUrl, safe(att.name)));
    const label = document.createElement("span");
    label.textContent = safe(att.name);
    const rm = document.createElement("button");
    rm.type = "button";
    rm.className = "button quiet tiny";
    rm.textContent = "×";
    rm.addEventListener("click", () => {
      pendingAttachments = pendingAttachments.filter((x) => x !== att);
      renderComposerAttachments();
    });
    chip.append(img, label, rm);
    strip.append(chip);
  }
  controls();
}

function attachImageFile(file) {
  if (!file || !String(file.type || "").startsWith("image/")) return;
  const label = safe(file.name || "pasted image");
  if (pendingAttachments.length >= MAX_PENDING_IMAGES) {
    showMagicToast("Attachment limit", `At most ${MAX_PENDING_IMAGES} images per message.`, "");
    return;
  }
  blobToDataUrl(file)
    .then((rawUrl) => {
      if (!rawUrl.startsWith("data:image/")) throw new Error("That file is not an image.");
      return chatImages.encodeForUpload(rawUrl);
    })
    .then(inThisChat(({ dataUrl, mime, width, height }) => {
      if (pendingAttachments.length >= MAX_PENDING_IMAGES) {
        showMagicToast("Attachment limit", `At most ${MAX_PENDING_IMAGES} images per message.`, "");
        return;
      }
      const ext = mime === "image/png" ? "png" : "jpg";
      const name = file.name || `screenshot-${pendingAttachments.length + 1}.${ext}`;
      pendingAttachments = [...pendingAttachments, { name, mime, dataUrl, width, height }];
      renderComposerAttachments();
      showMagicToast("Image attached", `${label} (${width}×${height})`, "ok");
    }))
    .catch((error) => showMagicToast("Image not attached", `${label}: ${safe(error.message)}`, ""));
}

ui["composer-attach-btn"]?.addEventListener("click", () => {
  ui["composer-file-input"]?.click();
});

ui["composer-file-input"]?.addEventListener("change", (event) => {
  const files = Array.from(event.target?.files || []);
  for (const f of files) attachImageFile(f);
  if (event.target) event.target.value = "";
});

/* An image pasted with ⌘V anywhere in the chat goes to the composer, not only one pasted into
   the message box. A paste into any other field (the Files editor, a search box) is left to it. */
function pasteTargetsChat(target) {
  const field =
    target instanceof Element
      ? target.closest("input, textarea, select, [contenteditable]:not([contenteditable='false'])")
      : null;
  if (field) return field === ui.prompt;
  return currentView === "session";
}

// WebKit enables Paste outside a text field only when a beforepaste handler asks for it.
document.addEventListener("beforepaste", (event) => {
  if (currentView === "session" && pasteTargetsChat(event.target)) event.preventDefault();
});

document.addEventListener("paste", (event) => {
  const files = chatImages.imageFiles(event.clipboardData);
  if (files.length === 0 || !pasteTargetsChat(event.target)) return;
  event.preventDefault();
  for (const file of files) attachImageFile(file);
  ui.prompt?.focus();
});

for (const zone of [ui.composer, document.querySelector(".timeline-frame")]) {
  zone?.addEventListener("dragover", (event) => {
    if (event.dataTransfer?.types?.includes("Files")) {
      event.preventDefault();
      ui.composer?.classList.add("is-dragover");
    }
  });
  zone?.addEventListener("dragleave", () => {
    ui.composer?.classList.remove("is-dragover");
  });
  zone?.addEventListener("drop", (event) => {
    ui.composer?.classList.remove("is-dragover");
    const files = chatImages.imageFiles(event.dataTransfer);
    if (files.length > 0) {
      event.preventDefault();
      for (const file of files) attachImageFile(file);
      ui.prompt?.focus();
    }
  });
}

function resolvePlanExecutionPartner() {
  const leadProvider = providersState?.orchestrator_provider || "";
  const leadModel =
    providersState?.orchestrator_model ||
    (ui["model"]?.textContent && ui["model"].textContent !== "—" ? ui["model"].textContent : "");
  const subP = providersState?.subagent_provider;
  const subM = providersState?.subagent_model;
  if (subP && subM && (subP !== leadProvider || subM !== leadModel)) {
    return {
      leadProvider,
      leadModel,
      partnerProvider: subP,
      partnerModel: subM,
    };
  }
  const { opus, neon } = findFrontierPairingChoices(providersState?.models);
  if (opus && neon) {
    const isCurrentlyOpus =
      leadProvider === opus.provider &&
      (leadModel === opus.model || String(leadModel).includes("opus"));
    const chosen = isCurrentlyOpus ? neon : opus;
    return {
      leadProvider: leadProvider || (isCurrentlyOpus ? opus.provider : neon.provider),
      leadModel: leadModel || (isCurrentlyOpus ? opus.model : neon.model),
      partnerProvider: chosen.provider,
      partnerModel: chosen.model,
    };
  }
  return null;
}

function maybeAppendPlanApproveBar() {
  if (activeOrchestrator !== "plan") return;
  const assistants = ui.timeline?.querySelectorAll(".entry.assistant");
  const last = assistants && assistants.length > 0 ? assistants[assistants.length - 1] : null;
  if (!last || last.querySelector(".plan-approve-bar")) return;
  const main = last.querySelector(".entry-main");
  if (!main) return;
  const bar = document.createElement("div");
  bar.className = "plan-approve-bar";
  const lbl = document.createElement("strong");
  lbl.textContent = "Ready to execute this plan?";
  const actions = document.createElement("div");
  actions.className = "secondary-actions";

  const execSmart = document.createElement("button");
  execSmart.type = "button";
  execSmart.className = "button primary btn-xs";
  execSmart.textContent = "Approve & Execute";
  execSmart.addEventListener("click", async () => {
    const here = stayHere();
    bar.remove();
    await switchOrchestrator("smart");
    await here(() => submitPromptText("Approved. Execute the plan carefully and verify changes."));
  });

  const partnerInfo = resolvePlanExecutionPartner();
  if (partnerInfo) {
    const execPartner = document.createElement("button");
    execPartner.type = "button";
    execPartner.className = "button secondary btn-xs";
    execPartner.textContent = `Execute on ${partnerInfo.partnerModel}`;
    execPartner.title = partnerInfo.leadModel
      ? `Execute on ${partnerInfo.partnerModel} with ${partnerInfo.leadModel} reviewing the changes`
      : `Execute on ${partnerInfo.partnerModel}`;
    execPartner.addEventListener("click", async () => {
      const here = stayHere();
      bar.remove();
      const swapBody = {
        provider: partnerInfo.partnerProvider,
        model: partnerInfo.partnerModel,
      };
      if (partnerInfo.leadProvider && partnerInfo.leadModel) {
        swapBody.subagent_provider = partnerInfo.leadProvider;
        swapBody.subagent_model = partnerInfo.leadModel;
      }
      try {
        const res = await fetch("/api/orchestrator/models", {
          method: "POST",
          credentials: "same-origin",
          headers: apiHeaders(true),
          body: JSON.stringify(swapBody),
        });
        if (res.ok) {
          const data = await res.json();
          here(() => {
            renderProvidersModal(data);
            showNotSaved(data);
            const merged = mergeAvailableModels(availableModels, data.available_models);
            if (merged.length > 0) {
              syncModelSwitcher(
                partnerInfo.partnerProvider,
                partnerInfo.partnerModel,
                merged,
              );
            }
            if (ui.model) {
              ui.model.textContent = safe(
                `${partnerInfo.partnerProvider} / ${partnerInfo.partnerModel}`,
              );
            }
          });
        }
      } catch {
        // Proceed cleanly on active model if routing swap failed.
      }
      await here(() => switchOrchestrator("smart"));
      await here(() => submitPromptText(
        "Approved. Execute the plan above carefully, run targeted verification checks, and report concrete evidence.",
      ));
    });
    actions.append(execSmart, execPartner);
  } else {
    actions.append(execSmart);
  }

  const execDeep = document.createElement("button");
  execDeep.type = "button";
  execDeep.className = "button secondary btn-xs";
  execDeep.textContent = "Execute thoroughly";
  execDeep.addEventListener("click", async () => {
    const here = stayHere();
    bar.remove();
    await switchOrchestrator("deep", "high");
    await here(() => submitPromptText("Approved. Execute the plan thoroughly and verify with checks."));
  });

  const revise = document.createElement("button");
  revise.type = "button";
  revise.className = "button quiet btn-xs";
  revise.textContent = "Revise Plan";
  revise.addEventListener("click", () => {
    if (ui.prompt) {
      ui.prompt.value = "Revise the plan to ";
      ui.prompt.focus();
    }
  });

  actions.append(execDeep, revise);
  bar.append(lbl, actions);
  main.append(bar);
}

// Inline Diff Line Comments & PR/CI Bar
function getDiffCommentsForLine(path, line) {
  return pendingDiffComments.filter((c) => c.path === path && c.line === line);
}

function removeDiffComment(id) {
  pendingDiffComments = pendingDiffComments.filter((c) => c.id !== id);
  renderChangesCommentsBar();
}

function renderChangesCommentsBar() {
  const bar = ui["changes-comments-bar"];
  const count = ui["changes-comments-count"];
  if (!bar) return;
  if (pendingDiffComments.length === 0) {
    bar.hidden = true;
    return;
  }
  bar.hidden = false;
  if (count) {
    count.textContent = `${pendingDiffComments.length} review comment${pendingDiffComments.length === 1 ? "" : "s"}`;
  }
}

function openInlineDiffCommentEditor(container, afterRow, path, line, codeLine) {
  const existing = container.querySelector(".diff-inline-editor");
  if (existing) existing.remove();
  const editor = document.createElement("div");
  editor.className = "diff-inline-editor";
  const input = document.createElement("input");
  input.type = "text";
  input.placeholder = `Review note on ${path}:${line}…`;
  const saveBtn = document.createElement("button");
  saveBtn.type = "button";
  saveBtn.className = "button primary tiny";
  saveBtn.textContent = "Save";
  const cancelBtn = document.createElement("button");
  cancelBtn.type = "button";
  cancelBtn.className = "button quiet tiny";
  cancelBtn.textContent = "Cancel";
  const commit = () => {
    const note = input.value.trim();
    if (!note) return;
    pendingDiffComments.push({
      id: `dcmt-${Date.now()}-${Math.random().toString(16).slice(2, 6)}`,
      path,
      line,
      code: String(codeLine || "").slice(0, 120),
      note,
    });
    renderChangesCommentsBar();
    renderChangesUi(changesState);
  };
  saveBtn.addEventListener("click", commit);
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      commit();
    } else if (e.key === "Escape") {
      editor.remove();
    }
  });
  cancelBtn.addEventListener("click", () => editor.remove());
  editor.append(input, saveBtn, cancelBtn);
  afterRow.after(editor);
  input.focus();
}

ui["changes-comments-clear-btn"]?.addEventListener("click", () => {
  pendingDiffComments = [];
  renderChangesCommentsBar();
  renderChangesUi(changesState);
});

ui["changes-comments-send-btn"]?.addEventListener("click", async () => {
  if (pendingDiffComments.length === 0) return;
  const formatted = pendingDiffComments
    .map((c) => `- \`${c.path}:${c.line}\` (\`${c.code.trim()}\`): ${c.note}`)
    .join("\n");
  pendingDiffComments = [];
  renderChangesCommentsBar();
  closeChangesModal();
  switchView("session");
  await submitPromptText(`Please address these inline diff review comments:\n${formatted}`);
});

async function loadChangesPrStatus() {
  const bar = ui["changes-pr-bar"];
  if (!bar) return;
  try {
    const res = await fetch("/api/changes/pr-status", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) {
      bar.hidden = true;
      return;
    }
    const data = await res.json();
    if (!data.is_git_repo || !data.gh_available) {
      bar.hidden = true;
      return;
    }
    bar.hidden = false;
    const checksWrap = ui["changes-pr-checks"];
    checksWrap?.replaceChildren();
    if (data.has_pr && data.pr) {
      if (ui["changes-pr-info"]) {
        ui["changes-pr-info"].textContent = `PR #${data.pr.number} · ${safe(data.pr.state)}`;
      }
      if (ui["changes-pr-create-btn"]) ui["changes-pr-create-btn"].hidden = true;
      let anyFail = false;
      for (const ch of Array.isArray(data.pr.checks) ? data.pr.checks.slice(0, 8) : []) {
        const conc = String(ch.conclusion || ch.state || "").toUpperCase();
        const isFail = conc === "FAILURE" || conc === "ERROR" || conc === "TIMED_OUT";
        const isPass = conc === "SUCCESS";
        if (isFail) anyFail = true;
        const p = document.createElement("span");
        p.className = isFail ? "ci-check-pill fail" : isPass ? "ci-check-pill pass" : "ci-check-pill pending";
        p.textContent = `${isFail ? "✗" : isPass ? "✓" : "•"} ${safe(ch.name || "check")}`;
        checksWrap?.append(p);
      }
      if (ui["changes-ci-fix-btn"]) ui["changes-ci-fix-btn"].hidden = !anyFail;
    } else {
      if (ui["changes-pr-info"]) {
        ui["changes-pr-info"].textContent = data.branch ? `Branch: ${safe(data.branch)} (no open PR)` : "No open PR";
      }
      if (ui["changes-pr-create-btn"]) {
        ui["changes-pr-create-btn"].hidden = !data.branch || data.branch === "main" || data.branch === "master";
      }
      if (ui["changes-ci-fix-btn"]) ui["changes-ci-fix-btn"].hidden = true;
    }
  } catch {
    if (bar) bar.hidden = true;
  }
}

ui["changes-pr-create-btn"]?.addEventListener("click", async () => {
  const msg = ui["changes-commit-msg"]?.value?.trim() || "feat: update workspace changes";
  setBanner(ui["changes-feedback"], "Creating GitHub Pull Request…");
  try {
    const res = await fetch("/api/changes/pr-create", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ title: msg }),
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok) {
      setBanner(ui["changes-feedback"], safe(data.url || data.message || "PR created."), "ok");
      void loadChangesPrStatus();
    } else {
      setBanner(ui["changes-feedback"], safe(data.error || "Could not create PR."), "error");
    }
  } catch {
    setBanner(ui["changes-feedback"], "Network error creating PR.", "error");
  }
});

ui["changes-ci-fix-btn"]?.addEventListener("click", async () => {
  const here = stayHere();
  setBanner(ui["changes-feedback"], "Fetching failing CI logs…");
  try {
    const res = await fetch("/api/changes/ci-logs", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({}),
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok && data.log) {
      closeChangesModal();
      switchView("session");
      await here(() => submitPromptText(`Fix the failing CI workflow (${safe(data.name || "CI")}, run ${safe(data.run_id || "")}):\n\`\`\`\n${String(data.log).slice(-3200)}\n\`\`\``));
    } else {
      setBanner(ui["changes-feedback"], safe(data.error || "Could not load CI logs."), "error");
    }
  } catch {
    setBanner(ui["changes-feedback"], "Network error fetching CI logs.", "error");
  }
});
