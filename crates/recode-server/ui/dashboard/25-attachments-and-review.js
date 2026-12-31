
// ---------- Leapfrog Upgrades: Toasts/Notifications, !Shell, Vision, Plan Gate, Diff Comments & PR/CI, Worktree Command Center, Hooks & Gates, Automations ----------
let desktopNotifyEnabled = false;
let threadsState = [];
let threadsPollTimer = null;
let lastKnownRunningThreads = new Set();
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
  const leadProvider = modelInUse?.provider || "";
  const leadModel =
    modelInUse?.model ||
    (ui["model"]?.textContent && ui["model"].textContent !== "—" ? ui["model"].textContent : "");
  const subP = helperInUse?.provider;
  const subM = helperInUse?.model;
  if (subP && subM && (subP !== leadProvider || subM !== leadModel)) {
    return {
      leadProvider,
      leadModel,
      partnerProvider: subP,
      partnerModel: subM,
    };
  }
  const { opus, neon } = frontierPairOf(usableModels(providersState));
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
            showProviders({
              ...data,
              orchestrator_provider: partnerInfo.partnerProvider,
              orchestrator_model: partnerInfo.partnerModel,
            });
            showNotSaved(data);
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
