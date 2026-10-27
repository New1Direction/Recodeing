import { ImOrbClient } from "./client.js";

const $ = (selector) => document.querySelector(selector);
const node = (tag, text, className) => {
  const el = document.createElement(tag);
  if (text !== undefined) el.textContent = text;
  if (className) el.className = className;
  return el;
};
const money = (n) => `$${Number(n ?? 0).toFixed(4)}`;
const stateClass = (state) => ({ Completed: "good", Failed: "bad", Cancelled: "muted", Paused: "warn", AwaitingApproval: "warn" })[state] ?? "active";
let client, controller, timer, serial = 0, selected = "", tab = "chat", cursor = 0;
let runs = [], events = [], detail = null, evidence = null;
let options = null, creating = false, messages = [], queued = [], messageCursor = 0, pending = null, sending = false;
const drafts = new Map();

function message(text, failed = false) {
  $("#connection").textContent = text;
  $("#connection").title = text;
  $("#connection").classList.toggle("error", failed);
}

function renderRuns() {
  const query = $("#filter").value.toLowerCase();
  const list = $("#runs");
  const signature = JSON.stringify([runs.map(r => [r.id, r.goal, r.orb, r.state]), selected, query]);
  if (list.dataset.signature === signature) return;
  list.dataset.signature = signature;
  list.replaceChildren();
  $("#run-count").textContent = runs.length;
  const groups = new Map();
  for (const run of runs.filter(r => `${r.goal} ${r.orb} ${r.state} ${r.id}`.toLowerCase().includes(query))) {
    if (!groups.has(run.orb)) {
      const group = node("section", undefined, "run-group");
      group.append(node("h3", run.orb));
      groups.set(run.orb, group);
      list.append(group);
    }
    const button = node("button", undefined, "run");
    button.setAttribute("aria-pressed", String(run.id === selected));
    button.title = `${run.goal} · ${run.state} · ${run.id}`;
    const icon = node("span", undefined, `run-icon ${stateClass(run.state)}`);
    icon.setAttribute("aria-hidden", "true");
    button.append(icon, node("span", run.goal, "run-title"), node("span", `, ${run.state}`, "sr-only"));
    button.addEventListener("click", () => selectRun(run.id));
    groups.get(run.orb).append(button);
  }
  if (!list.children.length) list.append(node("p", runs.length ? "No matching runs." : "No runs yet. Start a coding task in the CLI.", "empty"));
}

function selectRun(id) {
  if (id === selected && !creating) return;
  drafts.set(selected, $("#instruction").value);
  creating = false;
  $("#new-task").hidden = true;
  $("#summary").hidden = false;
  $("#run-menu").hidden = true;
  $("#run-menu").open = false;
  if (!pending) $("#command-status").textContent = "";
  selected = id;
  $("#instruction").value = drafts.get(id) ?? "";
  $("#continue-spend").checked = false;
  sessionStorage.setItem("imorb-run", id);
  cursor = 0;
  messageCursor = 0;
  messages = queued = [];
  events = [];
  detail = evidence = null;
  delete $("#summary").dataset.signature;
  $("#summary").replaceChildren(node("p", "Loading run…", "empty"));
  $("#thread-title").textContent = runs.find(run => run.id === id)?.goal ?? "Loading run…";
  $("#review").hidden = true;
  $("#run-tabs").hidden = true;
  $(".reading-area").scrollTop = 0;
  renderRuns();
  refresh();
}

function renderSummary() {
  const root = $("#summary");
  const signature = JSON.stringify(detail);
  if (root.dataset.signature === signature) return;
  root.dataset.signature = signature;
  root.replaceChildren();
  $("#thread-title").textContent = detail.goal;
  $("#thread-title").title = detail.goal;
  const meta = node("div", undefined, "run-heading");
  meta.append(node("span", `${detail.orb} / ${detail.kind}`, "metadata"), node("span", detail.state, `badge ${stateClass(detail.state)}`));
  root.append(node("h1", detail.goal), meta, node("p", `${detail.model} (${detail.id})`, "metadata"));
  if (detail.state_reason) root.append(node("p", detail.state_reason, "reason"));
  if (detail.unresolved_model_calls.length) {
    const warning = node("div", undefined, "notice");
    warning.append(node("strong", "The model request has an unknown outcome."), node("p", "Check the journal in the CLI before authorizing another request. Uncertain model retries require a separate CLI decision."));
    for (const call of detail.unresolved_model_calls) warning.append(node("code", `Turn ${call.turn}, attempt ${call.attempt}: ${call.state}`));
    root.append(warning);
  }
  for (const approval of detail.approvals.filter(a => a.state === "Pending")) {
    const card = node("section", undefined, "notice");
    card.append(node("h3", `Approval needed: ${approval.summary}`), node("pre", approval.payload), node("code", `Payload hash: ${approval.payload_sha256}`));
    if (options.control) {
      const reason = node("input");
      reason.placeholder = "Reason for this decision";
      reason.setAttribute("aria-label", `Decision reason for ${approval.summary}`);
      reason.value = drafts.get(`approval:${approval.id}`) ?? "";
      reason.addEventListener("input", () => drafts.set(`approval:${approval.id}`, reason.value));
      card.append(reason);
      for (const approve of [false, true]) {
        const button = node("button", approve ? "Approve this action" : "Deny", "command-button");
        button.addEventListener("click", () => {
          if (!reason.value.trim()) { reason.focus(); return; }
          if (approve && !confirm(`Approve exactly this action?\n${approval.summary}\nThis may have external effects. Inspect the payload first.`)) return;
          sendCommand({action:"approval",run:detail.id,id:approval.id,approve,reason:reason.value,payload_sha256:approval.payload_sha256});
        });
        card.append(button);
      }
    } else card.append(node("p", "Decide through the host CLI, or restart this workbench with --control."));
    root.append(card);
  }
  const stats = node("div", undefined, "stats");
  for (const [label, value, help] of [
    ["Recorded response cost", money(detail.cost_usd), "Not an invoice or total provider charge"],
    ["Lost-call reservation", money(detail.lost_cost_upper_usd), "Actual lost-call charge is unknown"],
    ["Run budget", money(detail.max_usd), `${detail.turns} / ${detail.max_turns} turns, ${detail.tool_calls} tool calls`],
  ]) {
    const stat = node("div", undefined, "stat");
    stat.append(node("span", label), node("strong", value), node("small", help));
    stats.append(stat);
  }
  root.append(stats);
  $("#review").hidden = false;
  $("#run-tabs").hidden = false;
}

function renderPanel() {
  const panel = $("#panel");
  document.body.classList.toggle("chat-mode", tab === "chat");
  const toolEvents = events.filter(e => ["tool_call", "tool_dispatched", "tool_result", "tool_retry", "tool_ambiguous"].includes(e.type));
  const signature = JSON.stringify([selected, tab, tab === "chat" ? [messages, queued, detail.state, detail.state_reason, toolEvents] : tab === "activity" ? events : evidence]);
  if (panel.dataset.signature === signature) return;
  panel.dataset.signature = signature;
  const openEvents = new Set([...panel.querySelectorAll("details[open][data-seq]")].map(el => el.dataset.seq));
  const openTools = new Set([...panel.querySelectorAll("details[open][data-call]")].map(el => el.dataset.call));
  const focusedTool = panel.contains(document.activeElement) ? document.activeElement.closest("[data-call]")?.dataset.call : null;
  const scroller = $(".reading-area");
  const follow = scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop < 100;
  panel.replaceChildren();
  if (tab === "chat") {
    panel.append(node("h2", "Conversation", "sr-only"));
    for (const item of [...messages, ...queued.map(m => ({...m,role:"user",queued:true}))]) {
      const bubble = node("article", undefined, `chat-message ${item.role}`);
      bubble.append(node("span", item.queued ? "You · queued for the next safe turn" : item.role === "user" ? "You" : detail.model, "message-author"));
      for (const [i, part] of item.content.split(/```[^\n]*\n([\s\S]*?)```/g).entries()) bubble.append(node(i % 2 ? "pre" : "p", part, i % 2 ? "" : "message-text"));
      panel.append(bubble);
    }
    if (!messages.length) panel.append(node("p", "No conversation messages recorded yet.", "empty"));
    const tools = new Map();
    for (const event of toolEvents) {
      const id = event.data.call_id;
      tools.set(id, {...tools.get(id), ...event.data, type:event.type});
    }
    if (tools.size) {
      const activity = node("section", undefined, "chat-tools");
      activity.setAttribute("aria-label", "Recent tool activity");
      activity.append(node("h3", "Recent tools"));
      for (const [id, tool] of [...tools].slice(-6)) {
        const row = node("details", undefined, "tool-entry");
        row.dataset.call = id;
        row.open = openTools.has(id);
        let status = {tool_result:"Done", tool_ambiguous:"Outcome unknown", tool_dispatched:"Running"}[tool.type] ?? "Queued";
        if (tool.type === "tool_result") {
          if (tool.is_error || tool.timed_out || typeof tool.exit_code === "number" && tool.exit_code !== 0) status = "Failed";
          else if (tool.name === "execute_command" && tool.exit_code == null) status = "Finished";
        } else if (tool.type !== "tool_ambiguous") {
          if (detail.state === "Paused") status = "Paused";
          else if (!["Running", "Verifying", "AwaitingApproval"].includes(detail.state)) status = "No result recorded";
        }
        const label = {execute_command:"Run", read_file:"Read", edit_file:"Edit", list_files:"List"}[tool.name] ?? tool.name?.replaceAll("_", " ") ?? "Tool";
        const target = tool.args?.command ?? tool.args?.path ?? "";
        const heading = node("summary");
        heading.append(node("span", `${label}${target ? ` ${target}` : ""}`, "tool-title"), node("span", status, `tool-state ${status === "Failed" ? "bad" : status === "Done" ? "good" : "muted"}`));
        row.append(heading);
        if (target) row.append(node("pre", target));
        if (tool.output !== undefined) row.append(node("pre", tool.output || "No output recorded."));
        else row.append(node("p", tool.reason ?? "No result recorded yet.", "hint"));
        activity.append(row);
        if (focusedTool === id) requestAnimationFrame(() => heading.focus({preventScroll:true}));
      }
      panel.append(activity);
    }
    panel.append(node("p", `${detail.state}${detail.state_reason ? ` · ${detail.state_reason}` : ""}. Tool status updates from the journal; replies arrive after each model turn.`, "hint"));
    if (follow) requestAnimationFrame(() => { scroller.scrollTop = scroller.scrollHeight; });
  } else if (tab === "activity") {
    panel.append(node("h2", "Activity log"), node("p", "Showing the latest 1,000 loaded events. Reconnecting picks up where you left off; older events stay on the host.", "hint"));
    if (!events.length) panel.append(node("p", "No events recorded yet.", "empty"));
    for (const event of events) {
      const row = node("details", undefined, "event");
      row.dataset.seq = String(event.seq);
      row.open = openEvents.has(row.dataset.seq);
      const heading = node("summary");
      heading.append(node("code", `#${event.seq}`), node("strong", event.type.replaceAll("_", " ")), node("time", new Date(event.at).toLocaleTimeString()));
      row.append(heading, node("pre", JSON.stringify(event.data, null, 2)));
      panel.append(row);
    }
  } else if (tab === "changes") {
    panel.append(node("h2", "Changes sent for verification"), node("p", "This saved diff may differ from the current working tree.", "hint"));
    const diff = evidence.diff;
    if (!diff.available) panel.append(node("p", "No verification diff yet. Follow Activity for work in progress.", "empty"));
    else if (!diff.integrity_ok) panel.append(node("p", diff.error, "notice danger"));
    else {
      panel.append(node("p", `File hash matches the host record: ${diff.sha256}`, "integrity good"));
      const pre = node("pre", undefined, "diff");
      for (const line of diff.text.split("\n")) pre.append(node("span", `${line}\n`, line.startsWith("+") ? "addition" : line.startsWith("-") ? "deletion" : line.startsWith("@@") || line.startsWith("diff --git") ? "diff-heading" : ""));
      panel.append(pre);
    }
  } else {
    panel.append(node("h2", "Verification results"), node("p", "These results cover the checks below, not every possible bug. A Completed status does not mean the files are intact.", "hint"));
    for (const [title, artifact] of [["Proof bundle", evidence.proof], ["Completion receipt", evidence.receipt]]) {
      const card = node("section", undefined, "proof-card");
      card.append(node("h3", title));
      if (!artifact.available) card.append(node("p", "No file available. There is nothing to check yet.", "muted"));
      else if (!artifact.integrity_ok) card.append(node("p", `Integrity check failed. ${artifact.error}`, "notice danger"));
      else {
        card.append(node("p", "File hashes match the host record.", "integrity good"));
        if (artifact.manifest) {
          const count = artifact.manifest.files.length;
          card.append(node("p", `Recorded result: ${artifact.recorded_passed ? "passed" : "failed"}. ${count} evidence ${count === 1 ? "file" : "files"} checked.`));
          const details = node("details");
          details.append(node("summary", "Inspect manifest"), node("pre", JSON.stringify(artifact.manifest, null, 2)));
          card.append(details);
        } else {
          const details = node("details");
          details.append(node("summary", "Inspect receipt"), node("pre", artifact.text));
          card.append(details);
        }
      }
      panel.append(card);
    }
    for (const attempt of evidence.verifications) {
      const card = node("section", undefined, "proof-card");
      card.append(node("h3", `Verification #${attempt.attempt}: ${attempt.passed ? "Passed" : "Failed"}`), node("p", `In-orb exit: ${attempt.in_orb_exit ?? "unknown"}. Independent exit: ${attempt.independent_exit ?? "unknown"}.`));
      let criteria;
      try { criteria = JSON.parse(attempt.criteria); } catch { criteria = null; }
      if (Array.isArray(criteria)) {
        for (const criterion of criteria) card.append(node("p", `${criterion.ok === true ? "✓" : "!"} ${criterion.name ?? criterion.id ?? "Criterion"}`, criterion.ok === true ? "good" : "bad"));
      } else card.append(node("p", "Criteria unavailable or malformed; inspect the host journal.", "bad"));
      panel.append(card);
    }
  }
}

async function refresh() {
  clearTimeout(timer);
  controller?.abort();
  controller = new AbortController();
  const signal = controller.signal;
  const request = ++serial;
  try {
    const page = await client.runs({ signal });
    if (request !== serial) return;
    runs = page.runs;
    if (!selected && !creating && runs.length) selected = runs.some(r => r.id === sessionStorage.getItem("imorb-run")) ? sessionStorage.getItem("imorb-run") : runs[0].id;
    renderRuns();
    if (selected) {
      const [run, proof, page, conversation] = await Promise.all([client.run(selected, { signal }), client.evidence(selected, { signal }), client.events(selected, { after: cursor, limit: 200, signal }), client.messages(selected, {after:messageCursor,limit:200,signal})]);
      if (request !== serial) return;
      detail = run;
      evidence = proof;
      events = [...events, ...page.events].slice(-1000);
      cursor = page.next_cursor;
      messages = [...messages, ...conversation.messages].slice(-1000);
      queued = conversation.queued;
      messageCursor = conversation.next_cursor;
      renderSummary();
      renderPanel();
      renderComposer();
      message(`Connected · ${options.control ? "operator access" : "read-only"} · event ${cursor}`);
      timer = setTimeout(refresh, page.has_more || conversation.has_more ? 0 : 1000);
    } else {
      if (!creating) $("#summary").replaceChildren(node("h1", "No coding runs yet"), node("p", options.control ? "Choose New task to start working in an existing orb." : "Start a run with orbd host agent start, or restart this workbench with --control.", "empty"));
      message(creating ? "New task · choose its limits" : "Connected · no runs recorded");
      timer = setTimeout(refresh, 2000);
    }
  } catch (error) {
    if (request !== serial || error.name === "AbortError") return;
    if (error.status === 401) { disconnect(false); $("#login-error").textContent = error.message; }
    else { message(`${error.message} Displayed data may be stale; reconnecting from event ${cursor}.`, true); timer = setTimeout(refresh, 3000); }
  }
}

function disconnect(clearPending = true) {
  serial++;
  controller?.abort();
  clearTimeout(timer);
  client = null;
  selected = "";
  runs = events = [];
  messages = queued = [];
  messageCursor = 0;
  options = pending = null;
  creating = sending = false;
  drafts.clear();
  $("#instruction").value = "";
  $("#start-form").reset();
  $("#new-orb").replaceChildren();
  $("#models").replaceChildren();
  $("#filter").value = "";
  $("#new-task").hidden = true;
  $("#summary").hidden = false;
  $("#new-run").hidden = true;
  $("#composer").hidden = true;
  $("#command-status").textContent = "";
  $("#check-delivery").hidden = true;
  cursor = 0;
  detail = evidence = null;
  sessionStorage.removeItem("imorb-token");
  if (clearPending) sessionStorage.removeItem("imorb-pending");
  $("#workspace").hidden = true;
  $("#disconnect").hidden = true;
  $("#toggle-runs").hidden = true;
  $("#find-runs").hidden = true;
  $("#review").hidden = true;
  $("#run-tabs").hidden = true;
  $("#run-menu").hidden = true;
  $("#run-menu").open = false;
  $("#thread-title").textContent = "Workbench";
  $("#thread-title").removeAttribute("title");
  document.body.classList.remove("sidebar-collapsed");
  $("#toggle-runs").setAttribute("aria-expanded", "true");
  $("#login").hidden = false;
  $("#runs").replaceChildren();
  $("#summary").replaceChildren();
  $("#panel").replaceChildren();
  for (const el of [$("#runs"), $("#summary"), $("#panel")]) delete el.dataset.signature;
  message("Disconnected. Running tasks continue on the host.");
}

async function connect(token) {
  client = new ImOrbClient(location.origin, token);
  const api = client;
  sessionStorage.setItem("imorb-token", token);
  $("#login-error").textContent = "";
  $("#token").value = "";
  $("#login").hidden = true;
  $("#workspace").hidden = false;
  $("#disconnect").hidden = false;
  $("#toggle-runs").hidden = false;
  $("#find-runs").hidden = false;
  try {
    const config = await api.options();
    if (client !== api) return;
    options = config;
    $(".readonly").textContent = options.control ? "Operator" : "Read-only";
    $("#new-run").hidden = !options.control;
    $("#read-only-note").hidden = options.control;
    $("#new-orb").replaceChildren(...options.orbs.map(orb => {const o=node("option", `${orb.name} · ${orb.state}`);o.value=orb.name;return o;}));
    try { pending = JSON.parse(sessionStorage.getItem("imorb-pending")); } catch { pending = null; }
    if (pending?.host !== options.host_id) { pending = null; sessionStorage.removeItem("imorb-pending"); }
    if (pending) $("#command-status").textContent = "An earlier command has no confirmed delivery. Check delivery before sending another.";
    refresh();
  } catch (error) { if (client === api) { disconnect(false); $("#login-error").textContent = error.message; } }
}

function renderComposer() {
  $("#run-menu").hidden = creating || !detail;
  $("#composer").hidden = !options?.control || creating || !detail;
  $("#composer-help").hidden = $("#run-controls").hidden = $("#composer").hidden;
  const finished = ["Completed", "Failed"].includes(detail?.state);
  $("#continue-spend-label").hidden = !finished;
  $("#send-label").textContent = finished ? "Continue" : "Send";
  $("#instruction").disabled = !finished && !["Running","Paused","AwaitingApproval"].includes(detail?.state);
  $("#composer-help").textContent = detail?.state === "Paused" ? "Messages queue while paused. Resume when you're ready." : detail?.state === "Verifying" ? "Verification is running. You can pause or stop it." : "Ctrl/⌘ + Enter to send · Shift + Enter for a new line";
  sizeInstruction();
  const controls = $("#run-controls");
  const signature = JSON.stringify([selected, detail?.state, detail?.pause_requested, detail?.cancel_requested]);
  if (controls.dataset.signature !== signature) {
    controls.dataset.signature = signature;
    controls.replaceChildren();
    for (const action of detail?.state === "Paused" ? ["resume","cancel"] : ["Running","AwaitingApproval","Verifying"].includes(detail?.state) ? ["pause","cancel"] : []) {
      const button = node("button", action === "cancel" ? "Stop" : action === "resume" ? "Resume" : detail.pause_requested ? "Pause requested" : "Pause", "command-button");
      button.type = "button";
      button.dataset.waiting = String(action === "pause" && detail.pause_requested || action === "cancel" && detail.cancel_requested);
      button.addEventListener("click", () => {
        $("#run-menu").open = false;
        $("#run-menu summary").focus();
        if (action !== "cancel" || confirm("Stop this run? Work and history already recorded will remain.")) sendCommand({action,run:selected});
      });
      controls.append(button);
    }
  }
  for (const b of document.querySelectorAll(".command-button")) b.disabled = sending || !!pending || b.dataset.waiting === "true";
  $("#send-message").disabled ||= $("#instruction").disabled || !$("#instruction").value.trim() || finished && !$("#continue-spend").checked;
  $("#check-delivery").hidden = !pending;
  $("#check-delivery").disabled = sending;
}

function sizeInstruction() {
  const input = $("#instruction");
  input.style.height = "auto";
  input.style.height = `${Math.min(input.scrollHeight, 144)}px`;
}

async function sendCommand(command) {
  if (sending || !options?.control || (pending && command)) return;
  const api = client;
  const request = pending ?? {id:crypto.randomUUID(),command,host:options.host_id};
  pending = request;
  sessionStorage.setItem("imorb-pending", JSON.stringify(request));
  sending = true;
  $("#command-status").textContent = "Sending to the host…";
  renderComposer();
  try {
    const result = await api.command(request.command, request.id);
    if (client !== api) return;
    pending = null;
    sessionStorage.removeItem("imorb-pending");
    if (["message","continue"].includes(request.command.action)) {
      drafts.delete(request.command.run);
      if (selected === request.command.run) $("#instruction").value = "";
    }
    $("#continue-spend").checked = $("#start-spend").checked = false;
    $("#command-status").textContent = request.command.action === "message" ? "Instruction queued for the next safe turn." : "The host accepted your request.";
    if (selected !== result.run || creating) selectRun(result.run); else refresh();
  } catch (error) {
    if (client !== api) return;
    if (error.status && !error.deliveryUnknown) { pending = null; sessionStorage.removeItem("imorb-pending"); }
    $("#command-status").textContent = `${error.message}${pending ? " Delivery is not confirmed. Check delivery with the same request, or inspect the CLI journal; do not resend as a new command." : ""}`;
  } finally { if (client === api) { sending = false; renderComposer(); } }
}

$("#new-run").addEventListener("click", () => {
  if (pending || sending) return;
  serial++;
  controller?.abort();
  clearTimeout(timer);
  drafts.set(selected, $("#instruction").value);
  creating = true;
  selected = "";
  detail = evidence = null;
  $("#new-task").hidden = false;
  $("#summary").hidden = $("#review").hidden = $("#run-menu").hidden = true;
  $("#run-menu").open = false;
  $("#run-tabs").hidden = false;
  $("#thread-title").textContent = "New task";
  $("#command-status").textContent = "";
  $("#models").replaceChildren(...[...new Set(runs.map(r => r.model))].map(model => {const o=node("option");o.value=model;return o;}));
  if (!$("#new-model").value) $("#new-model").value = runs[0]?.model ?? "";
  $(".reading-area").scrollTop = 0;
  renderRuns();
  renderComposer();
  refresh();
});
$("#start-form").addEventListener("submit", e => {
  e.preventDefault();
  sendCommand({action:"start",orb:$("#new-orb").value,goal:$("#new-goal").value,model:$("#new-model").value.trim(),verify:$("#new-verify").value.trim(),max_usd:Number($("#new-budget").value),spend_confirmed:$("#start-spend").checked,protect:$("#new-protect").value.split(",").map(s=>s.trim()).filter(Boolean)});
});
$("#composer").addEventListener("submit", e => {
  e.preventDefault();
  if (!detail || !$("#instruction").value.trim() || $("#instruction").disabled) return;
  const finished = ["Completed","Failed"].includes(detail.state);
  if (finished && !$("#continue-spend").checked) { $("#command-status").textContent = "Confirm use of the remaining budget before continuing."; return; }
  sendCommand({action:finished ? "continue" : "message",run:selected,message:$("#instruction").value,...(finished ? {spend_confirmed:true} : {})});
});
$("#instruction").addEventListener("input", () => { drafts.set(selected, $("#instruction").value); renderComposer(); });
$("#continue-spend").addEventListener("change", renderComposer);
$("#instruction").addEventListener("keydown", e => { if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && !e.isComposing) { e.preventDefault(); $("#composer").requestSubmit(); } });
$("#check-delivery").addEventListener("click", () => sendCommand());

$("#connect-form").addEventListener("submit", event => { event.preventDefault(); connect($("#token").value.trim()); });
$("#disconnect").addEventListener("click", () => { if (!pending || confirm("Command delivery is uncertain. Inspect the CLI journal before resending anything. Disconnect and clear this tab's saved request?")) disconnect(); });
$("#toggle-runs").addEventListener("click", () => {
  const collapsed = document.body.classList.toggle("sidebar-collapsed");
  $("#toggle-runs").setAttribute("aria-expanded", String(!collapsed));
});
$("#find-runs").addEventListener("click", () => {
  document.body.classList.remove("sidebar-collapsed");
  $("#toggle-runs").setAttribute("aria-expanded", "true");
  $("#filter").focus();
});
$("#filter").addEventListener("input", renderRuns);
$("#run-menu").addEventListener("keydown", event => {
  if (event.key === "Escape") {
    event.preventDefault();
    $("#run-menu").open = false;
    $("#run-menu summary").focus();
  }
});
document.addEventListener("click", event => {
  if (!$("#run-menu").contains(event.target)) $("#run-menu").open = false;
});
for (const button of document.querySelectorAll("[role=tab]")) {
  button.addEventListener("click", event => {
    tab = button.dataset.tab;
    for (const other of document.querySelectorAll("[role=tab]")) {
      other.setAttribute("aria-selected", String(other === button));
      other.tabIndex = other === button ? 0 : -1;
    }
    $("#panel").setAttribute("aria-label", button.textContent);
    if (evidence) renderPanel();
    // Arrow-key activation stays inside the open list; selecting a view closes it.
    if (event.isTrusted) {
      $("#run-menu").open = false;
      $("#run-menu summary").focus();
    }
  });
  button.addEventListener("keydown", event => {
    const tabs = [...document.querySelectorAll("[role=tab]")];
    if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    const index = event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1 : (tabs.indexOf(button) + (["ArrowRight", "ArrowDown"].includes(event.key) ? 1 : -1) + tabs.length) % tabs.length;
    tabs[index].focus(); tabs[index].click();
  });
}
const savedToken = sessionStorage.getItem("imorb-token");
if (savedToken) connect(savedToken);
