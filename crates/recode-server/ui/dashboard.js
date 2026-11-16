"use strict";

// The fragment is a one-use local capability. Do not put it in the address bar or storage.
const token = location.hash.slice(1);
history.replaceState(null, "", location.pathname);
const $ = (id) => document.getElementById(id);
const ui = Object.fromEntries(
  [
    "connection",
    "connection-text",
    "state",
    "summary-state",
    "summary-detail",
    "project",
    "model",
    "queued",
    "context",
    "context-bar",
    "input-tokens",
    "cache-read",
    "cache-write",
    "output-tokens",
    "cost",
    "timeline",
    "empty-state",
    "thread-caption",
    "composer",
    "prompt",
    "delivery",
    "send",
    "cut",
    "finish",
    "question",
    "question-kind",
    "question-title",
    "question-detail",
    "question-hint",
    "question-options",
    "other-answer",
    "other-value",
  ].map((id) => [id, $(id)]),
);
let socket;
let connected = false;
let firstSent = false;
let active = false;
let finishing = false;
let ended = false;
let question = null;
let answerLine = null;
let linesSent = 0;
let entries = 0;
let trimmed = false;

function safe(value) {
  return Array.from(String(value ?? ""), (ch) => {
    const n = ch.codePointAt(0);
    const unsafe =
      (n !== 9 && n !== 10 && /[\p{Cc}\p{Cf}\p{Cs}]/u.test(ch)) ||
      n === 0x2028 ||
      n === 0x2029;
    return unsafe ? `\\u{${n.toString(16).padStart(4, "0")}}` : ch;
  }).join("");
}

function displayText(value, limit = 32000) {
  const text = safe(value);
  return text.length > limit
    ? `${text.slice(0, limit)}\n\n[Display shortened; this is not a complete result.]`
    : text;
}

function setStatus(label, description = "One local agent session") {
  ui.state.textContent = label;
  ui["summary-state"].textContent = label;
  ui["summary-detail"].textContent = description;
}

function controls() {
  ui.send.disabled = !connected || finishing || ended;
  ui.cut.disabled = !connected || !firstSent || !active || ended;
  ui.finish.disabled = !connected || !firstSent || finishing || ended;
  ui.delivery.disabled = !connected || finishing || ended;
  ui.prompt.disabled = !connected || finishing || ended;
}

function entry(kind, title, tag, text, detail) {
  const follow =
    ui.timeline.scrollHeight -
      ui.timeline.scrollTop -
      ui.timeline.clientHeight <
    80;
  ui["empty-state"].hidden = true;
  const row = document.createElement("article");
  row.className = `entry ${kind}`;
  const icon = document.createElement("div");
  icon.className = "entry-icon";
  icon.setAttribute("aria-hidden", "true");
  icon.textContent =
    { user: "+", assistant: "✳", tool: "◇", warning: "!" }[kind] || "·";
  const body = document.createElement("div");
  const head = document.createElement("div");
  head.className = "entry-head";
  const name = document.createElement("span");
  name.textContent = safe(title);
  head.append(name);
  if (tag) {
    const label = document.createElement("span");
    label.className = "entry-tag";
    label.textContent = safe(tag);
    head.append(label);
  }
  body.append(head);
  if (text) {
    const content = document.createElement("div");
    content.className = "entry-body";
    content.textContent = displayText(text);
    body.append(content);
  }
  if (detail) {
    const fold = document.createElement("details");
    const summary = document.createElement("summary");
    summary.textContent = "View details";
    const pre = document.createElement("pre");
    pre.textContent = displayText(detail);
    fold.append(summary, pre);
    body.append(fold);
  }
  row.append(icon, body);
  ui.timeline.append(row);
  entries++;
  if (entries > 400) {
    const oldest = ui.timeline.querySelector(".entry");
    if (oldest) oldest.remove();
    entries--;
    trimmed = true;
  }
  ui["thread-caption"].textContent = trimmed
    ? "Older entries removed from this view"
    : follow
      ? "Your work, in order"
      : "New activity below";
  if (follow) ui.timeline.scrollTop = ui.timeline.scrollHeight;
}

ui.timeline.addEventListener("scroll", () => {
  if (
    !trimmed &&
    ui.timeline.scrollHeight -
      ui.timeline.scrollTop -
      ui.timeline.clientHeight <
      80
  ) {
    ui["thread-caption"].textContent = "Your work, in order";
  }
});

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

function answer(value, dismiss = false) {
  if (!question || answerLine !== null) return;
  const payload = { type: "answer", id: question.id };
  if (dismiss) payload.dismissed = true;
  else payload.value = value;
  if (send(payload)) {
    answerLine = linesSent;
    for (const button of ui["question-options"].querySelectorAll("button"))
      button.disabled = true;
    for (const input of ui["other-answer"].querySelectorAll("input, button"))
      input.disabled = true;
    ui["question-hint"].textContent =
      "Answer sent. Waiting for the agent to confirm it closed the request.";
  }
}

function validOption(value) {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    new TextEncoder().encode(value).length <= 2048 &&
    !/[\p{Cc}\p{Cf}\p{Cs}\u2028\u2029]/u.test(value)
  );
}

function showQuestion(event) {
  const q = event.question;
  const kind = q && (q.kind || "permission");
  if (
    question ||
    typeof event.id !== "string" ||
    !event.id ||
    new TextEncoder().encode(event.id).length > 256 ||
    !q ||
    !["choice", "permission"].includes(kind) ||
    typeof q.title !== "string" ||
    (q.detail !== undefined &&
      q.detail !== null &&
      typeof q.detail !== "string") ||
    !Array.isArray(q.options) ||
    q.options.length < 2 ||
    q.options.length > 5 ||
    !q.options.every(validOption) ||
    typeof q.allow_other !== "boolean" ||
    (kind === "permission" &&
      (q.allow_other ||
        q.options.length !== 2 ||
        q.options[0] !== "Allow once" ||
        q.options[1] !== "Deny"))
  ) {
    entry(
      "warning",
      "Unsupported decision",
      "no approval sent",
      "The agent requested a decision this dashboard cannot safely display. Stop the turn and inspect the session.",
    );
    setStatus("Needs attention");
    return;
  }
  question = {
    id: event.id,
    kind,
    options: q.options,
    allowOther: q.allow_other,
  };
  answerLine = null;
  ui.question.hidden = false;
  ui["question-kind"].textContent =
    kind === "permission" ? "PERMISSION REQUEST" : "AGENT QUESTION";
  ui["question-title"].textContent = safe(q.title);
  ui["question-detail"].hidden = !q.detail;
  ui["question-detail"].textContent = safe(q.detail || "");
  ui["question-hint"].textContent =
    kind === "permission"
      ? "Read the complete proposed call before deciding. Approval applies once."
      : "Choose an option or dismiss the question.";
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

function textBlocks(content) {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content
    .filter(
      (block) =>
        block && block.type === "text" && typeof block.text === "string",
    )
    .map((block) => block.text)
    .join("\n");
}

function numberOrUnknown(value) {
  return Number.isSafeInteger(value) && value >= 0
    ? value.toLocaleString()
    : "Unknown";
}

function showMeter(event) {
  const total = event.total_usage || {};
  ui["input-tokens"].textContent = numberOrUnknown(total.input_tokens);
  ui["cache-read"].textContent = numberOrUnknown(total.cache_read_input_tokens);
  ui["cache-write"].textContent = numberOrUnknown(
    total.cache_creation_input_tokens,
  );
  ui["output-tokens"].textContent = numberOrUnknown(total.output_tokens);
  ui.cost.textContent =
    typeof event.total_cost_usd === "number" &&
    Number.isFinite(event.total_cost_usd) &&
    event.total_cost_usd >= 0
      ? `$${event.total_cost_usd.toFixed(4)}`
      : "Unknown";
  const used = event.context_used,
    windowSize = event.context_window;
  ui.context.textContent =
    Number.isSafeInteger(used) && used >= 0
      ? `${numberOrUnknown(used)}${Number.isSafeInteger(windowSize) && windowSize > 0 ? ` / ${numberOrUnknown(windowSize)}` : ""}`
      : "Unknown";
  ui["context-bar"].style.width =
    Number.isSafeInteger(used) &&
    used >= 0 &&
    Number.isSafeInteger(windowSize) &&
    windowSize > 0
      ? `${Math.min(100, (used / windowSize) * 100)}%`
      : "0%";
}

function onEvent(event) {
  if (!event || typeof event !== "object") return;
  if (event.type === "dashboard") {
    if (event.subtype === "input_rejected") {
      entry("warning", "Input not accepted", "not sent", event.message);
      finishing = true;
      for (const input of ui.question.querySelectorAll("button, input"))
        input.disabled = true;
      setStatus(
        "Session needs attention",
        "Stop the turn or close this session",
      );
      controls();
    } else if (event.subtype === "error") {
      entry(
        "warning",
        "Session interrupted",
        "inspect before retrying",
        event.message,
      );
      finishing = true;
      active = false;
      for (const input of ui.question.querySelectorAll("button, input"))
        input.disabled = true;
      setStatus("Interrupted");
      controls();
    } else if (event.subtype === "closed") {
      ended = true;
      active = false;
      setStatus("Session ended", "Start a new dashboard for another session");
      controls();
    }
    return;
  }
  if (event.type === "system") {
    switch (event.subtype) {
      case "init":
        ui.project.textContent =
          typeof event.cwd === "string" ? safe(event.cwd) : "Unknown";
        ui.model.textContent =
          typeof event.model === "string" ? safe(event.model) : "Unknown";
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
          setStatus("Working", "The agent is processing your task");
        }
        break;
      case "idle":
        active = false;
        setStatus("Ready", "Waiting for your next instruction");
        controls();
        break;
      case "pending":
        ui.queued.textContent = numberOrUnknown(event.count);
        break;
      case "meter":
        showMeter(event);
        break;
      case "tool_started":
        entry(
          "tool",
          event.name || "Tool",
          "started",
          "The tool passed the gate and started.",
          event.input ? JSON.stringify(event.input, null, 2) : "",
        );
        break;
      case "gate":
        if (event.verdict === "blocked")
          entry(
            "warning",
            event.tool_name || "Tool",
            "blocked",
            event.message || "The permission gate blocked this call.",
          );
        break;
      case "notice":
        if (typeof event.text === "string")
          entry("tool", "Session", event.level || "notice", event.text);
        break;
      case "turn_failed":
        entry(
          "warning",
          "Turn failed",
          event.error_code || "error",
          event.error || "The turn ended with an error.",
        );
        setStatus("Turn failed");
        break;
      case "turn_finished":
        if (event.stop_reason === "cancelled")
          entry(
            "warning",
            "Turn stopped",
            "cancellation requested",
            "Earlier actions may still have had effects. Inspect the project before retrying.",
          );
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
  if (
    event.type === "user" &&
    event.message &&
    Array.isArray(event.message.content)
  ) {
    for (const block of event.message.content) {
      if (block.type === "text" && typeof block.text === "string") {
        entry(
          "user",
          "You",
          event.delivery === "punch_in" ? "steering" : "task",
          block.text,
        );
        active = true;
        controls();
      } else if (block.type === "tool_result") {
        const content = textBlocks(block.content);
        entry(
          block.is_error ? "warning" : "tool",
          event.tool?.name || "Tool result",
          block.is_error ? "error" : "complete",
          "",
          content || "No text result reported.",
        );
      }
    }
  } else if (
    event.type === "assistant" &&
    event.message &&
    Array.isArray(event.message.content)
  ) {
    for (const block of event.message.content) {
      if (block.type === "text" && typeof block.text === "string")
        entry("assistant", "Recode", "agent", block.text);
      else if (block.type === "tool_use")
        entry(
          "tool",
          block.name || "Tool",
          "proposed",
          "",
          block.input ? JSON.stringify(block.input, null, 2) : "",
        );
    }
  } else if (event.type === "result") {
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

ui.composer.addEventListener("submit", (event) => {
  event.preventDefault();
  const text = ui.prompt.value;
  if (!text.trim()) return;
  if (
    send({
      type: "user",
      delivery: ui.delivery.value,
      message: { content: text },
    })
  ) {
    firstSent = true;
    active = true;
    ui.prompt.value = "";
    setStatus("Working", "Waiting for the agent to accept your task");
    controls();
  }
});
ui.prompt.addEventListener("keydown", (event) => {
  if ((event.ctrlKey || event.metaKey) && event.key === "Enter") {
    event.preventDefault();
    ui.composer.requestSubmit();
  }
});
document.querySelectorAll(".suggestion").forEach((button) =>
  button.addEventListener("click", () => {
    ui.prompt.value = button.dataset.prompt;
    ui.prompt.focus();
  }),
);
ui.cut.addEventListener("click", () => {
  if (
    confirm(
      "Request cancellation and end this session? Actions already started may still have effects.",
    )
  )
    send({ type: "cut" });
});
ui.finish.addEventListener("click", () => {
  if (
    confirm(
      "Finish the current turn and discard queued messages? Already running work can continue.",
    )
  ) {
    if (send({ type: "shutdown_after_turn" })) {
      finishing = true;
      setStatus("Finishing", "Queued messages will be discarded");
      controls();
    }
  }
});
ui["other-answer"].addEventListener("submit", (event) => {
  event.preventDefault();
  const value = ui["other-value"].value.trim();
  if (question?.kind === "choice" && question.allowOther && validOption(value))
    answer(value);
});

if (!/^[0-9a-f]{64}$/.test(token)) {
  setStatus(
    "Link unavailable",
    "Open the single-use link from the launching terminal",
  );
  ui["connection-text"].textContent = "No access link";
  controls();
} else {
  socket = new WebSocket(`ws://${location.host}/session`, [
    `recode-v1.${token}`,
  ]);
  socket.addEventListener("open", () => {
    connected = true;
    ui.connection.classList.add("online");
    ui["connection-text"].textContent = "Connected";
    setStatus("Ready", "Send a task to start the agent");
    controls();
  });
  socket.addEventListener("message", (event) => {
    try {
      onEvent(JSON.parse(event.data));
    } catch {
      entry(
        "warning",
        "Invalid session event",
        "inspect before retrying",
        "The dashboard could not read an event.",
      );
      socket.close();
    }
  });
  socket.addEventListener("error", () => {
    ui["connection-text"].textContent = "Connection failed";
  });
  socket.addEventListener("close", () => {
    connected = false;
    ui.connection.classList.remove("online");
    ui.connection.classList.add("offline");
    ui["connection-text"].textContent = "Disconnected";
    if (!ended) {
      setStatus(
        "Disconnected",
        "Inspect any work before starting a new session",
      );
      entry(
        "warning",
        "Session disconnected",
        "outcome may be unknown",
        "The session is not automatically restarted. Actions already started may still have had effects.",
      );
    }
    controls();
  });
}
controls();
