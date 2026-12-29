
function send(value) {
  if (!connected || !socket || socket.readyState !== WebSocket.OPEN)
    return false;
  const line = JSON.stringify(value);
  if (new TextEncoder().encode(line).length + 1 > 16 * 1024) {
    entry(
      "warning",
      "Message too large",
      "not sent",
      "Shorten your input and try again.",
    );
    return false;
  }
  socket.send(line);
  linesSent++;
  return true;
}

window.RecodeSessionControl = {
  send,
  isActive: () => Boolean(active),
  pause: () => send({ type: "pause" }),
  resume: () => send({ type: "resume" }),
};

function postNativeAttention(kind, title = "", body = "") {
  try { window.webkit?.messageHandlers?.recodeWindow?.postMessage({ action: "localAttention", kind, title, body }); } catch {}
}

function answer(value, dismiss = false) {
  if (!question || answerLine !== null) return;
  const payload = { type: "answer", id: question.id };
  if (dismiss) payload.dismissed = true;
  else payload.value = value;
  if (send(payload)) {
    postNativeAttention("clear");
    answerLine = linesSent;
    for (const button of ui["question-options"].querySelectorAll("button")) button.disabled = true;
    for (const input of ui["other-answer"].querySelectorAll("input, button")) input.disabled = true;
    ui["question-hint"].textContent = "Answer sent. Waiting for the agent to confirm it closed the request.";
  }
}

function validOption(value) {
  return (
    typeof value === "string" && value.length > 0 &&
    new TextEncoder().encode(value).length <= 2048 && !/[\p{Cc}\p{Cf}\p{Cs}\u2028\u2029]/u.test(value)
  );
}

function showQuestion(event) {
  const q = event.question;
  const kind = q && (q.kind || "permission");
  if (
    question || typeof event.id !== "string" || !event.id || new TextEncoder().encode(event.id).length > 256 ||
    !q || !["choice", "permission"].includes(kind) || typeof q.title !== "string" ||
    (q.detail !== undefined && q.detail !== null && typeof q.detail !== "string") ||
    !Array.isArray(q.options) || q.options.length < 2 || q.options.length > 5 || !q.options.every(validOption) ||
    typeof q.allow_other !== "boolean" ||
    (kind === "permission" && (q.allow_other || !(globalThis.RecodeChangeReview?.permissionAnswers?.(q.options) ?? (q.options.length === 2 && q.options[0] === "Allow once" && q.options[1] === "Deny"))))
  ) {
    entry("warning", "Unsupported decision", "no approval sent", "The agent requested a decision this dashboard cannot safely display. Stop the turn and inspect the session.");
    setStatus("Needs attention");
    return;
  }
  question = { id: event.id, kind, options: q.options, allowOther: q.allow_other };
  postNativeAttention("approval", kind === "permission" ? "Approval needed" : "Question waiting", safe(q.title));
  answerLine = null;
  ui.question.hidden = false;
  ui["question-kind"].textContent =
    kind === "permission" ? "PERMISSION REQUEST" : "AGENT QUESTION";
  ui["question-title"].textContent = safe(q.title);
  ui["question-detail"].hidden = !q.detail;
  ui["question-detail"].textContent = safe(q.detail || "");
  const shownChange = showQuestionDetail(kind, q.detail);
  ui["question-hint"].textContent =
    kind !== "permission"
      ? "Choose an option or dismiss the question."
      : shownChange
        ? "Above is exactly what would change. Approval applies once."
        : `Read the complete proposed call before deciding. Allow once covers this call only.${q.options.length === 3 ? " Always allow covers every later command of that program in this project." : ""}`;
  ui["question-options"].replaceChildren();
  q.options.forEach((option) => {
    const button = document.createElement("button");
    button.type = "button";
    button.className = `button ${kind === "permission" && option === "Allow once" ? "primary" : "secondary"}`;
    button.textContent = safe(option);
    button.addEventListener("click", () => answer(option));
    ui["question-options"].append(button);
  });
  const dismiss = document.createElement("button");
  dismiss.type = "button";
  dismiss.className = "button quiet";
  dismiss.textContent = "Dismiss";
  dismiss.addEventListener("click", () => answer(null, true));
  ui["question-options"].append(dismiss);
  ui["other-answer"].hidden = !(kind === "choice" && q.allow_other);
  ui["other-value"].value = "";
  setStatus(
    kind === "permission" ? "Approval needed" : "Answer needed",
    "Waiting for your decision",
  );
}

// Draws a question's detail: commands and calls in exact code boxes, never as raw markdown.
// For a permission request that edits files, also shows the lines it would remove and add,
// and folds the exact call under "Full request". Returns whether it showed a change preview.
function showQuestionDetail(kind, detail) {
  for (const old of ui.question.querySelectorAll(".review-rendered, .proposed-changes, .proposed-full")) {
    old.remove();
  }
  const review = globalThis.RecodeChangeReview;
  if (!review || typeof detail !== "string" || !detail) return false;
  const call = kind === "permission" ? review.parseProposedCall(detail) : null;
  const changes = call ? review.proposedChanges(call) : null;
  const preview = changes ? review.renderProposedChanges(document, changes) : null;
  // The exact call is folded away when the card already shows it: as a change preview, or as
  // the command the gate printed above it.
  const shownAbove = preview || (call && ["execute_command", "vm_exec"].includes(call.tool));
  const marker = shownAbove ? detail.lastIndexOf("Exact proposed tool call:\n") : -1;
  const summary = marker >= 0 ? detail.slice(0, marker).trim() : detail;
  ui["question-detail"].hidden = true;
  const nodes = [];
  if (summary) nodes.push(review.renderReviewDetail(document, safe(summary)));
  if (preview) nodes.push(preview);
  if (marker >= 0) {
    const full = document.createElement("details");
    full.className = "proposed-full";
    full.open = Boolean(preview && changes.truncated);
    const label = document.createElement("summary");
    label.textContent = "Full request";
    full.append(label, review.renderReviewDetail(document, safe(detail.slice(marker))));
    nodes.push(full);
  }
  ui["question-detail"].after(...nodes);
  return Boolean(preview);
}

function textBlocks(content) {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content.filter((b) => b && b.type === "text" && typeof b.text === "string").map((b) => b.text).join("\n");
}

function numberOrUnknown(value) {
  return Number.isSafeInteger(value) && value >= 0 ? value.toLocaleString() : "—";
}

function showMeter(event) {
  const total = event.total_usage || {};
  ui["input-tokens"].textContent = numberOrUnknown(total.input_tokens);
  ui["cache-read"].textContent = numberOrUnknown(total.cache_read_input_tokens);
  ui["cache-write"].textContent = numberOrUnknown(total.cache_creation_input_tokens);
  ui["output-tokens"].textContent = numberOrUnknown(total.output_tokens);
  const cost = globalThis.RecodeDollars.micro(event.total_cost_usd);
  ui.cost.textContent = globalThis.RecodeDollars.text(cost, "four", "—");
  const used = event.context_used;
  const windowSize = event.context_window;
  const hasWin = Number.isSafeInteger(windowSize) && windowSize > 0;
  const hasContext = Number.isSafeInteger(used) && used >= 0;
  const pct = hasContext && hasWin ? Math.min(100, (used / windowSize) * 100) : null;
  ui.context.textContent = hasContext ? `${numberOrUnknown(used)}${hasWin ? ` / ${numberOrUnknown(windowSize)}` : ""}` : "—";
  if (ui["context-label"]) ui["context-label"].hidden = !hasContext;
  ui["context-bar"].style.width = pct !== null ? `${pct}%` : "0%";
  globalThis.RecodeSnow?.setContext(pct);
  const tokTotal = total.input_tokens == null || total.output_tokens == null ? null : total.input_tokens + total.output_tokens;
  latestMeterSnapshot = {
    pct: pct !== null ? `${Math.round(pct)}%` : "--",
    tokens: tokTotal === null ? "unknown" : tokTotal >= 1000 ? `${(tokTotal / 1000).toFixed(1)}k` : String(tokTotal),
    cost: globalThis.RecodeDollars.text(cost),
  };
  window.RecodeBackdrop?.updateGasStationBoard(latestMeterSnapshot);
}

function renderStoredOrLiveMessage(event) {
  if (event.type === "user" && event.message && Array.isArray(event.message.content)) {
    for (const block of event.message.content) {
      if (block.type === "text" && typeof block.text === "string") {
        if (ui["session-config"]) ui["session-config"].open = false;
        chatMediaTracker?.resetTurn();
        const shown = chatImages.splitImageRefs(block.text);
        setActiveThreadTitle(shown.text || block.text);
        entry("user", "You", event.delivery === "punch_in" ? "steering" : "task", shown.text, "", { attachments: shown.images });
        firstSent = true;
        active = true;
        controls();
      } else if (block.type === "tool_result") {
        const content = textBlocks(block.content);
        const diff = event.tool?.display?.kind === "diff" && typeof event.tool.display.unified === "string" ? event.tool.display : null;
        const callKey = block.tool_use_id || event.tool?.id || event.tool?.name || null;
        if (event.tool?.name === "swarm") void ensureSwarmsLoaded().then((api) => api?.refreshNow()).catch(() => {});
        upsertToolEntry(callKey, event.tool?.name || "", block.is_error ? "error" : "done", content || "No text result reported.", diff);
        // A page the agent published, or media from a tool/E2E run, shows as a card in the chat.
        const openGallery = () => switchView("pressings");
        insertTimelineCard(!block.is_error && globalThis.RecodeChatVisuals?.pressingCard(event.tool, content, { openGallery }));
        void chatMediaTracker?.handleToolResult(document, callKey, event.tool?.name, Boolean(block.is_error), content, insertTimelineCard);
      }
    }
  } else if (event.type === "assistant" && event.message && Array.isArray(event.message.content)) {
    flushStreamingNow();
    let usedThinkingEl = false;
    let usedTextEl = false;
    // What a fork from this reply names. A helper's reply is not part of the saved conversation.
    const replyId = event.parent_tool_use_id ? "" : safe(event.message.id || "");
    for (const block of event.message.content) {
      if (block.type === "thinking" && typeof block.thinking === "string" && block.thinking) {
        if (!usedThinkingEl && streaming.thinkingEl) {
          const content = streaming.thinkingEl.querySelector(".entry-body");
          if (content) content.textContent = displayText(block.thinking);
          streaming.thinkingEl.classList.remove("streaming");
          writeThinkingStep(streaming.thinkingEl, block.thinking, false);
          streaming.thinkingEl = null;
          streaming.thinkingText = "";
          usedThinkingEl = true;
        } else {
          const row = entry("thinking", "Thought", "reasoning", block.thinking);
          writeThinkingStep(row, block.thinking, false);
        }
      } else if (block.type === "text" && typeof block.text === "string") {
        ralphState.lastAssistantText = block.text;
        if (!usedTextEl && streaming.textEl) {
          writeReply(streaming.textEl, block.text);
          streaming.textEl.classList.remove("streaming");
          streaming.textEl.dataset.replyId = replyId;
          streaming.textEl = null;
          streaming.textContent = "";
          usedTextEl = true;
        } else {
          entry("assistant", "Recode", "agent", block.text, "", { markdown: true }).dataset.replyId = replyId;
        }
      } else if (block.type === "tool_use") {
        const useKey = block.id || block.name || null;
        chatMediaTracker?.recordCall(useKey, block.name, block.input, false);
        upsertToolEntry(useKey, block.name || "Tool", "queued", block.input || null, null);
      }
    }
    resetStreaming();
  } else if (event.type === "system" && event.subtype === "notice" && typeof event.text === "string") {
    showNotice(event.level, event.text);
  }
}

function onEvent(event) {
  if (!event || typeof event !== "object") return;
  renderReceipt(receiptTracker.observe(event));
  observeOrchestrationEvent(event);
  if (event.type === "dashboard") {
    if (event.subtype === "ready") {
      showReady(event);
    } else if (event.subtype === "input_rejected") {
      entry("warning", "Input not accepted", "not sent", event.message);
      putBackRefused(event.refused);
      if (sessionMode !== "live") {
        finishing = true;
        for (const input of ui.question.querySelectorAll("button, input")) input.disabled = true;
        setStatus("Needs attention", "Stop the turn or close this session");
      }
      controls();
    } else if (event.subtype === "error") {
      resetStreaming();
      entry("warning", "Session interrupted", "inspect before retrying", event.message);
      finishing = true;
      active = false;
      for (const input of ui.question.querySelectorAll("button, input")) input.disabled = true;
      setStatus("Interrupted");
      controls();
    } else if (event.subtype === "closed") {
      resetStreaming();
      finalizeActiveToolRows();
      settleActivity();
      ended = true;
      active = false;
      setStatus("Session ended", "Start a new dashboard for another session");
      controls();
    }
    return;
  }
  if (event.type === "stream_event") {
    if (event.parent_tool_use_id) return;
    const inner = event.event;
    if (inner && inner.type === "content_block_delta" && inner.delta) {
      if (inner.delta.type === "thinking_delta" && typeof inner.delta.thinking === "string" && inner.delta.thinking) {
        updateLiveStreamingEntry("thinking", inner.delta.thinking);
      } else if (inner.delta.type === "text_delta" && typeof inner.delta.text === "string" && inner.delta.text) {
        updateLiveStreamingEntry("text", inner.delta.text);
      }
    }
    return;
  }
  if (event.type === "system") {
    switch (event.subtype) {
      case "init":
        setStatus("Working", "The agent is processing your task");
        break;
      case "ask":
        showQuestion(event);
        break;
      case "ask_closed":
        if (question && event.id === question.id) {
          question = null;
          answerLine = null;
          ui.question.hidden = true;
          postNativeAttention("clear");
          setStatus("Working", "The agent is processing your task");
        }
        break;
      case "idle":
        resetStreaming();
        finalizeActiveToolRows();
        settleActivity();
        active = false;
        setStatus("Ready", "Waiting for your next instruction");
        controls();
        loadSavedTakes();
        void loadChanges(false);
        maybeAppendPlanApproveBar();
        void maybeAdvanceRalphLoop();
        break;
      case "pending": {
        const count = Number.isSafeInteger(event.count) && event.count > 0 ? event.count : 0;
        ui.queued.textContent = String(count);
        if (ui["queued-row"]) ui["queued-row"].hidden = count === 0;
        break;
      }
      case "meter":
        showMeter(event);
        break;
      case "tool_started": {
        // The call's id ties this row to its call and result. Keying by name let a second
        // run of the same tool take over the first one's row, hiding that the first failed.
        const startKey = chatActivity.stepKey(event) || event.name || null;
        chatMediaTracker?.recordCall(startKey, event.name, event.input, true);
        upsertToolEntry(startKey, event.name || "Tool", "running", event.input || null, null);
        break;
      }
      case "gate":
        if (event.verdict === "blocked") {
          entry(
            "warning",
            event.tool_name || "Tool",
            "blocked",
            event.message || "The permission gate blocked this call.",
          );
        }
        break;
      case "notice":
        if (typeof event.text === "string") {
          if (/^Model response for step \d+ is arriving\.?$/.test(event.text.trim())) {
            setStatus("Working", event.text.trim());
          } else {
            showNotice(event.level, event.text);
          }
        }
        break;
      case "turn_failed":
        resetStreaming();
        finalizeActiveToolRows();
        entry("warning", "Turn failed", event.error_code || "error", event.error || "The turn ended with an error.");
        setStatus("Turn failed");
        postNativeAttention("failed", "Turn failed", safe(event.error || "The turn ended with an error."));
        break;
      case "turn_finished":
        resetStreaming();
        finalizeActiveToolRows();
        settleActivity();
        void loadChanges(false);
        if (event.stop_reason === "cancelled") {
          active = false;
          entry("warning", "Turn stopped", "cancellation requested", "Earlier actions may still have had effects. Inspect the project before retrying.");
          setStatus("Stopped", "Turn cancelled");
          controls();
        } else {
          postNativeAttention("completed", "Turn finished", safe(activeThreadTitle || "Ready for your review."));
        }
        break;
      case "input_error":
        entry(
          "warning",
          "Input rejected",
          event.error_code || "error",
          event.error || "The agent rejected an input.",
        );
        if (question && answerLine !== null && event.line === answerLine) {
          answerLine = null;
          for (const input of ui.question.querySelectorAll("button, input"))
            input.disabled = false;
          ui["question-hint"].textContent =
            "That answer was rejected. Review the request and try again or dismiss it.";
        }
        break;
    }
    return;
  }
  if (event.type === "user" || event.type === "assistant") {
    renderStoredOrLiveMessage(event);
  } else if (event.type === "result") {
    resetStreaming();
    finalizeActiveToolRows();
    settleActivity();
    if (event.subtype === "error_cancelled")
      entry(
        "warning",
        "Session stopped",
        "cancelled",
        "Actions already started may still have had effects. Inspect the project before retrying.",
      );
    else if (event.is_error)
      entry(
        "warning",
        "Session ended with an error",
        event.error_code || "error",
        event.error || "Inspect the project before retrying.",
      );
    ended = true;
    active = false;
    controls();
  }
}

/** Uploads each image into the project. Stops at the first failure and says why, so a message
    never goes out without an image it showed in the composer. */
async function uploadAttachments(attachments) {
  const notes = [];
  for (const att of attachments) {
    let res;
    let data = {};
    try {
      res = await fetch("/api/attachments", {
        method: "POST",
        credentials: "same-origin",
        headers: apiHeaders(true),
        body: JSON.stringify({
          name: att.name,
          mime: att.mime,
          data_base64: att.dataUrl,
          width: att.width,
          height: att.height,
        }),
      });
      data = await res.json().catch(() => ({}));
    } catch (error) {
      return { ok: false, message: `${att.name} could not be uploaded: ${error.message || "no connection"}.` };
    }
    if (!res.ok || typeof data.relative_path !== "string") {
      const why = data.message || `the server answered HTTP ${res.status}`;
      return { ok: false, message: `${att.name} could not be uploaded: ${why}` };
    }
    rememberImage(data.relative_path.split("/").pop(), att.dataUrl);
    notes.push(`@${data.relative_path} (screenshot ${att.width || "?"}x${att.height || "?"})`);
  }
  return { ok: true, notes };
}

async function submitPromptText(text) {
  const cleanText = String(text || "");
  if (!cleanText.trim() && pendingAttachments.length === 0) return false;
  if (cleanText.trim()) recordPromptHistory(cleanText);
  hideAtPalette();
  timelineFollowing = true;

  if (cleanText.trimStart().startsWith("!") && pendingAttachments.length === 0) {
    const shellCmd = cleanText.trimStart().slice(1).trim();
    if (!shellCmd) return false;
    ui.prompt.value = "";
    syncBangShellState();
    await runInlineBangShell(shellCmd);
    return true;
  }
  if (sessionMode === "live" && providersState && window.RecodeAgentReady?.connectedAccounts?.(providersState).length === 0) {
    openModelsModal();
    setModelsFeedback("Connect a model to send your message. It is kept in the message box.");
    return false;
  }

  const snapAttachments = pendingAttachments.slice();
  if (standaloneBrowserOs) {
    if (ui["session-config"]) ui["session-config"].open = false;
    firstSent = true;
    active = true;
    ui.prompt.value = "";
    pendingAttachments = [];
    renderComposerAttachments();
    syncBangShellState();
    setActiveThreadTitle(cleanText);
    entry("user", "You", "", cleanText || "[Image attachment]", "", { attachments: snapAttachments });
    const byok = window.RecodeWebGPU?.getByokConfig?.();
    const isByok = Boolean(window.RecodeWebGPU?.isByokActive?.());
    const assistantLabel = isByok
      ? `Browser OS · BYOK ${safe(byok?.provider)}/${safe(byok?.model)}`
      : "Browser OS · Wasm + WebGPU";
    const outRow = entry("assistant", assistantLabel, isByok ? "byok" : "local", "Thinking…");
    const wasmMod = await window.RecodeBrowserOS?.ensureWasm().catch(() => null);
    let enrichedPrompt = cleanText || "Inspect the attached image(s) carefully.";
    if (wasmMod) {
      try {
        const mentioned = Array.from(cleanText.matchAll(/@([A-Za-z0-9_./-]+)/g)).map((m) => m[1]);
        const unique = Array.from(new Set(mentioned)).slice(0, 4);
        const blocks = [];
        for (const p of unique) {
          const rd = JSON.parse(wasmMod.ws_read_file(p));
          if (rd?.ok && typeof rd.content === "string") {
            blocks.push(`Referenced @${p}:\n\`\`\`\n${rd.content.slice(0, 2400)}\n\`\`\``);
          }
        }
        if (blocks.length > 0) {
          enrichedPrompt = `${enrichedPrompt}\n\n${blocks.join("\n\n")}`;
        }
      } catch {
        // Ignore read error on non-existent mentions.
      }
    }
    const linuxExec = async (cmd) => window.RecodeBrowserLinux?.exec(cmd, wasmMod);
    const result = await showBrowserAnswer(outRow, (onPiece) =>
      window.RecodeWebGPU?.runBrowserPrompt(enrichedPrompt, wasmMod, onPiece, linuxExec, snapAttachments),
    );
    active = false;
    setStatus(
      "Ready",
      result?.tokPerSec
        ? `${assistantLabel} @ ${result.tokPerSec} tok/s`
        : `${assistantLabel} finished task`,
    );
    void loadChanges();
    maybeAppendPlanApproveBar();
    controls();
    return true;
  }

  let outgoingText = cleanText.trim();
  if (snapAttachments.length > 0) {
    const uploaded = await uploadAttachments(snapAttachments);
    if (!uploaded.ok) {
      // Nothing is sent: the text and the images stay in the composer to try again.
      showMagicToast("Message not sent", safe(uploaded.message), "");
      return false;
    }
    outgoingText = outgoingText
      ? `${outgoingText}\n\n${uploaded.notes.join("\n")}`
      : `Inspect ${uploaded.notes.join(" and ")}`;
    pendingAttachments = [];
    renderComposerAttachments();
  }

  if (activeOrchestrator === "auto") {
    await routePromptIfAuto(outgoingText);
  }
  if (
    send({
      type: "user",
      delivery: ui.delivery.value,
      message: { content: outgoingText },
    })
  ) {
    if (ui["session-config"]) ui["session-config"].open = false;
    rememberSent({ sent: outgoingText, typed: cleanText, images: snapAttachments, startedTurn: !active, firstSent });
    if (!active)
      receiptTracker.observe({
        type: "user",
        message: { content: [{ type: "text", text: outgoingText }] },
        attachments: snapAttachments,
      });
    firstSent = true;
    active = true;
    ui.prompt.value = "";
    syncBangShellState();
    setStatus("Working", "Waiting for the agent to accept your task");
    controls();
    return true;
  }
  return false;
}

ui.composer.addEventListener("submit", async (event) => {
  event.preventDefault();
  closeOrchestratorMenu();
  hideSlashPalette();
  try {
    if (pendingAction) {
      try {
        await pendingAction;
      } catch {
        // Handled by caller.
      }
    }
    const text = ui.prompt.value;
    if (!text.trim() && pendingAttachments.length === 0) return;
    // The send button, like Enter, steers a running turn.
    if (!deliveryChosenByKey && active && ui.delivery) ui.delivery.value = "punch_in";
    const parsed = text.trim() ? window.RecodeCommands?.parseInput(text) : null;
    if (parsed && parsed.kind === "command") {
      ui.prompt.value = "";
      syncPromptRows();
      await executeSlashCommand(parsed);
      return;
    }
    await submitPromptText(text);
    syncPromptRows();
  } finally {
    deliveryChosenByKey = false;
    if (ui.delivery) ui.delivery.value = "line_up";
  }
});
