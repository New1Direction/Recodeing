import { ImOrbClient } from "./client.js";

function takeLaunchCode() {
  const code = new URLSearchParams(location.hash.slice(1)).get("connect");
  if (location.hash) history.replaceState(null, "", location.pathname + location.search);
  return code;
}
let launchCode = takeLaunchCode();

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
let options = null, creating = false, setupOpen = false, messages = [], queued = [], messageCursor = 0, pending = null, sending = false;
let goals = [], selectedGoal = "", goalDetail = null;
let setupBusy = false, providerModels = [];
let installationNeedsReopen = false;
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
  if (!list.children.length) list.append(node("p", runs.length ? "No matching runs." : "No runs yet. Open Setup for your first task.", "empty"));
}

function selectRun(id) {
  if (id === selected && !creating && !selectedGoal) return;
  selectedGoal = "";
  goalDetail = null;
  drafts.set(selected, $("#instruction").value);
  creating = false;
  setupOpen = false;
  $("#setup").hidden = true;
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

function renderGoals() {
  const root = $("#goals");
  const signature = JSON.stringify([goals, selectedGoal]);
  if (root.dataset.signature === signature) return;
  root.dataset.signature = signature;
  $("#goal-count").textContent = goals.length;
  root.replaceChildren();
  for (const goal of goals) {
    const button = node("button", undefined, "run");
    button.setAttribute("aria-pressed", String(goal.id === selectedGoal));
    button.title = `${goal.id} · ${goal.state}`;
    button.append(node("span", goal.state, `badge ${stateClass(goal.state)}`), node("span", goal.objective, "run-title"));
    button.addEventListener("click", () => selectGoal(goal.id));
    root.append(button);
  }
  if (!goals.length) root.append(node("p", "No stored goals. Create an immutable plan through the CLI.", "empty"));
}

function selectGoal(id) {
  drafts.set(selected, $("#instruction").value);
  selected = "";
  selectedGoal = id;
  creating = false;
  setupOpen = false;
  detail = evidence = goalDetail = null;
  document.body.classList.remove("chat-mode");
  $("#setup").hidden = true;
  $("#new-task").hidden = $("#review").hidden = $("#run-menu").hidden = true;
  $("#run-menu").open = false;
  $("#summary").hidden = false;
  $("#run-tabs").hidden = false;
  delete $("#summary").dataset.signature;
  $("#summary").replaceChildren(node("p", "Loading goal…", "empty"));
  $(".reading-area").scrollTop = 0;
  renderComposer();
  renderRuns();
  renderGoals();
  refresh();
}

function renderGoal() {
  const goal = goalDetail;
  const root = $("#summary");
  const signature = JSON.stringify(goal);
  if (root.dataset.signature === signature) return;
  root.dataset.signature = signature;
  root.replaceChildren(node("h1", goal.objective));
  $("#thread-title").textContent = goal.objective;
  $("#thread-title").title = goal.objective;
  root.append(node("span", goal.state, `badge ${stateClass(goal.state)}`), node("p", `${goal.id} · Maximum parallel children: ${goal.max_parallel}`, "metadata"));
  if (goal.reason) root.append(node("p", goal.reason, "reason"));
  const stats = node("div", undefined, "stats");
  for (const [label, value, help] of [
    ["Recorded response cost", money(goal.usage.known_usd), "Known cost, not an invoice"],
    ["Lost-call reservation", money(goal.usage.lost_upper_usd), "Actual lost-call charge is unknown"],
    ["Goal budget", money(goal.max_usd), `${goal.progress.completed} / ${goal.progress.total} children completed`],
  ]) {
    const stat = node("div", undefined, "stat");
    stat.append(node("span", label), node("strong", value), node("small", help));
    stats.append(stat);
  }
  root.append(stats, node("p", "Plans are immutable and created through the CLI. Pausing stops new scheduling, not already active children. Starting work starts the supervisor automatically.", "hint"));
  if (options.control) {
    for (const action of ["Draft","Paused","Blocked"].includes(goal.state) ? ["start","cancel"] : goal.state === "Running" ? ["pause","cancel"] : []) {
      const button = node("button", action === "start" ? "Start / resume scheduling" : action === "pause" ? "Pause scheduling" : "Cancel goal", "command-button");
      button.addEventListener("click", () => {
        if (action === "start" && !confirm(`Authorize scheduling this stored plan using its remaining budget?\nGoal cap: ${money(goal.max_usd)}\nRecorded cost: ${money(goal.usage.known_usd)}\nLost-call reservation: ${money(goal.usage.lost_upper_usd)}\nNo budget increase.`)) return;
        if (action === "cancel" && !confirm("Cancel this goal and request cancellation of its active children? Recorded work and history will remain.")) return;
        sendCommand({action:`goal_${action}`,goal:goal.id,...(action === "start" ? {spend_confirmed:true} : {})});
      });
      root.append(button);
    }
  }
  root.append(node("h2", "Children & dependencies"));
  for (const step of goal.steps) {
    const card = node("section", undefined, "proof-card");
    card.append(node("h3", `${step.id} · ${step.role} · ${step.orb}`), node("p", `Step: ${step.state} · Run: ${step.run_state ?? "not started"}`), node("p", `Depends on: ${step.depends_on.join(", ") || "none"} · Integrate dependency changes: ${step.integrate_dependencies ? "yes" : "no"}`, "metadata"));
    if (step.state_reason) card.append(node("p", step.state_reason, "reason"));
    card.append(node("p", step.evidence_valid_now === true ? "Evidence valid now" : step.evidence_valid_now === false ? "Evidence invalid now — inspect child proof" : "No verified completion evidence yet", step.evidence_valid_now === true ? "good" : "warn"));
    if (step.run_id) {
      const button = node("button", "Open child chat & evidence");
      button.addEventListener("click", () => selectRun(step.run_id));
      card.append(button);
    }
    root.append(card);
  }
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
    const [page, goalPage, config] = await Promise.all([client.runs({ signal }), client.goals({ signal }), client.options({ signal })]);
    if (request !== serial) return;
    options = config;
    renderOptions();
    runs = page.runs;
    goals = goalPage.goals;
    if (!selected && !selectedGoal && !creating && !setupOpen && runs.length) selected = runs.some(r => r.id === sessionStorage.getItem("imorb-run")) ? sessionStorage.getItem("imorb-run") : runs[0].id;
    renderRuns();
    renderGoals();
    if (selectedGoal) {
      const goal = await client.goal(selectedGoal, { signal });
      if (request !== serial) return;
      goalDetail = goal;
      renderGoal();
      renderComposer();
      message(`Connected · ${options.control ? "operator access" : "read-only"} · goal journal`);
      timer = setTimeout(refresh, 1000);
    } else if (selected) {
      $("#setup").hidden = true;
      $("#summary").hidden = false;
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
      if (!creating) {
        $("#setup").hidden = false;
        $("#summary").hidden = true;
        $("#thread-title").textContent = "Setup";
        $("#run-tabs").hidden = !pending;
      }
      renderComposer();
      message(creating ? "New task · choose its limits" : "Connected · host setup");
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
  selectedGoal = "";
  goals = [];
  goalDetail = null;
  runs = events = [];
  messages = queued = [];
  messageCursor = 0;
  options = pending = null;
  creating = sending = setupOpen = false;
  drafts.clear();
  $("#instruction").value = "";
  $("#start-form").reset();
  $("#provider-key").value = "";
  providerModels = [];
  setupBusy = false;
  installationNeedsReopen = false;
  $("#installation-consent").checked = false;
  $("#installation-feedback").textContent = "";
  for (const input of document.querySelectorAll("#provider-form input, #provider-form select")) input.disabled = false;
  $("#setup-model").replaceChildren(new Option("Load models first", ""));
  $("#setup-error").textContent = "";
  $("#setup-jobs").replaceChildren();
  delete $("#setup-jobs").dataset.signature;
  $("#new-orb").replaceChildren();
  delete $("#new-orb").dataset.signature;
  $("#models").replaceChildren();
  $("#filter").value = "";
  $("#new-task").hidden = true;
  $("#setup").hidden = true;
  $("#open-setup").hidden = true;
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
  $("#goals").replaceChildren();
  $("#summary").replaceChildren();
  $("#panel").replaceChildren();
  for (const el of [$("#runs"), $("#goals"), $("#summary"), $("#panel")]) delete el.dataset.signature;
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
    renderOptions();
    $("#open-setup").hidden = false;
    try { pending = JSON.parse(sessionStorage.getItem("imorb-pending")); } catch { pending = null; }
    if (pending?.host !== options.host_id) { pending = null; sessionStorage.removeItem("imorb-pending"); }
    if (pending) $("#command-status").textContent = "An earlier command has no confirmed delivery. Check delivery before sending another.";
    refresh();
  } catch (error) { if (client === api) { disconnect(false); $("#login-error").textContent = error.message; } }
}

function renderOptions() {
  $(".readonly").textContent = options.control ? "Operator" : "Read-only";
  $("#new-run").hidden = !options.control;
  $("#new-run").disabled = installationBlocked() || !options.orbs.length || !options.setup?.provider;
  $("#new-run").title = installationBlocked() ? "Finish host installation in Setup first" : options.orbs.length && options.setup?.provider ? "Create a bounded coding task" : "Connect a provider and create a workspace in Setup first";
  $("#read-only-note").hidden = options.control;
  const select = $("#new-orb"), signature = JSON.stringify(options.orbs);
  if (select.dataset.signature !== signature) {
    const previous = select.value;
    select.dataset.signature = signature;
    const placeholder = node("option", options.orbs.length ? "Choose an orb" : "No orbs available");
    placeholder.value = "";
    select.replaceChildren(placeholder, ...options.orbs.map(orb => {const o=node("option", `${orb.name} · ${orb.state}`);o.value=orb.name;return o;}));
    select.value = options.orbs.some(orb => orb.name === previous) ? previous : !previous && options.orbs.length === 1 ? options.orbs[0].name : "";
  }
  const age = options.observed_at - options.agentd_heartbeat_at;
  const recent = options.agentd_heartbeat_at != null && age >= 0 && age < 15000;
  $("#setup-access").textContent = options.control ? "Operator access · task starts still require an explicit dollar cap and spending confirmation." : "Read-only access · provider and workspace changes are hidden. You can inspect setup, jobs and existing work. Ask the host operator to enable control access to make changes.";
  for (const form of document.querySelectorAll(".setup-mutation")) form.hidden = !options.control;
  $("#setup-orbs").textContent = options.orbs.length ? `${options.orbs.length} orb${options.orbs.length === 1 ? "" : "s"} listed on this host. Choose one in New task; its lifecycle state is shown there.` : "No orbs listed. Create a workspace below before starting a task.";
  const daemon = recent ? "Recent supervisor heartbeat observed (less than 15 seconds old)." : "No recent supervisor heartbeat. Starting a task starts it automatically.";
  $("#setup-daemon").textContent = daemon;
  $("#setup-daemon").className = recent ? "good" : "warn";
  const provider = options.setup?.provider;
  $("#new-model").value = provider?.model ?? "";
  $("#provider-status").textContent = provider ? `Saved: ${provider.provider} · ${provider.model}. Input ${money(provider.input_per_mtok)} / output ${money(provider.output_per_mtok)} per million tokens. No inference test performed.` : "No provider saved. Validate an API key and choose your default model below.";
  $("#new-task-readiness").textContent = installationBlocked() ? "Finish host installation in Setup before starting a task; your draft is kept." : options.orbs.length && provider ? `Default model: ${provider.model}. ${daemon}` : "Return to Setup to connect a provider and create a workspace; your draft is kept.";
  $("#setup-new-task").hidden = !options.control || !options.orbs.length || !provider;
  if (typeof options.installation?.needs_reopen === "boolean") installationNeedsReopen = options.installation.needs_reopen;
  renderInstallation();
  renderSetupJobs();
}

function installationBlocked() {
  return options?.installation != null && options.installation.state !== "Ready";
}

function renderInstallation() {
  const installation = options?.installation;
  $("#installation-card").hidden = installation == null;
  $("#installation-form").hidden = !options?.control || !["Needed", "Failed", "Interrupted"].includes(installation?.state);
  $("#installation-consent").disabled = sending || !!pending || $("#installation-form").hidden;
  $("#prepare-host").disabled = sending || !!pending || $("#installation-form").hidden || !$("#installation-consent").checked;
  if (installation == null) return;
  $("#installation-reopen").hidden = !installationNeedsReopen;
  $("#installation-status").textContent = installation.state === "Ready"
    ? "Host prerequisite checks passed. This does not verify your provider, billing or model access."
    : installation.state === "Running"
      ? "Installation is running. Leave this tab open and respond to the OS administrator authorization prompt. No model credits are spent."
      : `${installation.state === "Needed" ? "Host preparation is needed" : `Installation ${installation.state.toLowerCase()}`}. Review the host changes and explicitly authorize preparation. Nothing is retried automatically.`;
  $("#installation-error").textContent = installation.error ?? "";
  $("#installation-disclosure").textContent = `A dedicated, trusted Linux host is required. Preparation downloads the verified Bun ${installation.bun_version} runtime, starts and enables Docker, grants this user Docker group access (root-equivalent) and passwordless nftables permission, and makes persistent bridge-netfilter configuration changes. Expect an OS administrator authorization prompt. No model credits are spent.`;
}

function renderSetupJobs() {
  const root = $("#setup-jobs");
  const signature = JSON.stringify([options.setup?.jobs, options.control, sending, !!pending]);
  if (root.dataset.signature === signature) return;
  root.dataset.signature = signature;
  root.replaceChildren();
  for (const job of options.setup?.jobs ?? []) {
    const row = node("section", undefined, "setup-job");
    row.append(node("strong", job.name), node("span", job.state, `badge ${stateClass(job.state)}`));
    if (job.orb) row.append(node("p", `Orb: ${job.orb}`, "hint"));
    if (job.error) row.append(node("p", job.error, "error"));
    if (options.control && ["Failed", "Interrupted"].includes(job.state)) {
      const retry = node("button", "Retry workspace setup", "command-button");
      retry.disabled = sending || !!pending;
      retry.addEventListener("click", () => {
        if (confirm(`Retry setup for ${job.name}? This may run repository setup hooks and download dependencies/images again.`)) {
          sendCommand({action:"retry_workspace",job:job.id,setup_confirmed:true});
        }
      });
      row.append(retry);
    }
    root.append(row);
  }
}

function selectSetupModel() {
  const model = providerModels.find(model => model.id === $("#setup-model").value);
  $("#price-input").value = model?.input_per_mtok ?? "";
  $("#price-output").value = model?.output_per_mtok ?? "";
  $("#price-input").readOnly = model?.input_per_mtok != null;
  $("#price-output").readOnly = model?.output_per_mtok != null;
  $("#provider-pricing").open = !!model && (model.input_per_mtok == null || model.output_per_mtok == null);
}

async function providerRequest(action) {
  if (setupBusy || !client || !options?.control) return;
  if (!$("#provider-key").value.trim()) { $("#provider-key").reportValidity(); return; }
  if (action === "provider" && !providerModels.some(model => model.id === $("#setup-model").value)) {
    $("#provider-feedback").className = "error";
    $("#provider-feedback").textContent = "Validate your key and load models before saving.";
    return;
  }
  const api = client;
  setupBusy = true;
  $("#provider-feedback").className = "hint";
  $("#provider-feedback").textContent = "Validating with your provider…";
  for (const input of document.querySelectorAll("#provider-form input, #provider-form select")) input.disabled = true;
  renderComposer();
  try {
    const result = await api.setup(action, {
      provider:$("#setup-provider").value,key:$("#provider-key").value.trim(),
      ...(action === "provider" ? {model:$("#setup-model").value,
        input_per_mtok:Number($("#price-input").value),output_per_mtok:Number($("#price-output").value)} : {}),
    });
    if (client !== api) return;
    if (action === "models") {
      if (!Array.isArray(result.models) || !result.models.length) throw new Error("No models returned. Check your provider access.");
      const previous = $("#setup-model").value;
      providerModels = result.models;
      $("#setup-model").replaceChildren(...providerModels.map(model => new Option(model.name || model.id, model.id)));
      const preferred = providerModels.find(model => model.id === "claude-haiku-4-5" || model.id.startsWith("claude-haiku-4-5-20") || model.id === "anthropic/claude-haiku-4.5");
      if (providerModels.some(model => model.id === previous)) $("#setup-model").value = previous;
      else if (preferred) $("#setup-model").value = preferred.id;
      selectSetupModel();
      $("#provider-feedback").textContent = "Key validated using metadata only. Choose a model, confirm prices, then save.";
    } else {
      if (result.saved !== true) throw new Error("Save was not confirmed. Check the current setup before trying again.");
      $("#provider-key").value = "";
      $("#new-model").value = $("#setup-model").value;
      $("#provider-feedback").textContent = "Provider saved. Create a workspace or continue to New task below.";
      refresh();
    }
  } catch (error) {
    if (client === api) {
      $("#provider-feedback").className = "error";
      $("#provider-feedback").textContent = error.message;
    }
  } finally {
    if (client === api) {
      setupBusy = false;
      for (const input of document.querySelectorAll("#provider-form input, #provider-form select")) input.disabled = false;
      renderComposer();
    }
  }
}

function showSetup() {
  drafts.set(selected, $("#instruction").value);
  selected = selectedGoal = "";
  detail = evidence = goalDetail = null;
  creating = false;
  setupOpen = true;
  $("#setup").hidden = false;
  for (const id of ["#new-task", "#summary", "#review", "#run-menu"]) $(id).hidden = true;
  $("#run-tabs").hidden = !pending;
  $("#thread-title").textContent = "Setup";
  $(".reading-area").scrollTop = 0;
  renderComposer();
  refresh();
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
  $("#workspace-form button").disabled ||= installationBlocked() || !$("#workspace-consent").checked;
  for (const button of document.querySelectorAll("#setup-jobs button")) button.disabled ||= installationBlocked();
  renderInstallation();
  const orb = options?.orbs.find(orb => orb.name === $("#new-orb").value);
  $("#new-verify").required = !orb?.project;
  $("#new-run").disabled = installationBlocked() || !options?.orbs.length || !options?.setup?.provider || sending || !!pending;
  $("#setup-new-task").disabled = installationBlocked() || sending || !!pending;
  $("#start-run").disabled ||= installationBlocked() || !$("#new-orb").value || !$("#start-spend").checked;
  $("#send-message").disabled ||= $("#instruction").disabled || !$("#instruction").value.trim() || finished && !$("#continue-spend").checked;
  $("#check-delivery").hidden = !pending;
  $("#check-delivery").disabled = sending;
  for (const button of document.querySelectorAll("#provider-form button")) button.disabled = setupBusy || !options?.control;
}

function sizeInstruction() {
  const input = $("#instruction");
  input.style.height = "auto";
  input.style.height = `${Math.min(input.scrollHeight, 144)}px`;
}

async function sendCommand(command) {
  if (sending || !options?.control || (pending && command)) return;
  if (command && installationBlocked() && ["create_workspace", "retry_workspace", "start"].includes(command.action)) return;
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
    if (request.command.action === "prepare_host") {
      $("#installation-consent").checked = false;
      $("#installation-feedback").textContent = "";
      if (typeof result.needs_reopen === "boolean") installationNeedsReopen = result.needs_reopen;
      $("#command-status").textContent = "The host accepted your installation request. Status refreshes automatically.";
      refresh();
      return;
    }
    $("#continue-spend").checked = $("#start-spend").checked = false;
    $("#command-status").textContent = request.command.action === "message" ? "Instruction queued for the next safe turn." : "The host accepted your request.";
    if (result.job) {
      $("#setup-error").textContent = "";
      $("#workspace-consent").checked = false;
      showSetup();
    } else if (result.goal) {
      if (selectedGoal !== result.goal || creating) selectGoal(result.goal); else refresh();
    } else if (selected !== result.run || creating || selectedGoal) selectRun(result.run); else refresh();
  } catch (error) {
    if (client !== api) return;
    if (error.status && !error.deliveryUnknown) { pending = null; sessionStorage.removeItem("imorb-pending"); }
    $("#command-status").textContent = `${error.message}${pending ? " Delivery is not confirmed. Check delivery with the same request, or inspect the CLI journal; do not resend as a new command." : ""}`;
    if (["create_workspace", "retry_workspace"].includes(request.command.action)) {
      $("#setup-error").textContent = $("#command-status").textContent;
      $("#run-tabs").hidden = false;
    }
    if (request.command.action === "prepare_host") {
      $("#installation-consent").checked = false;
      $("#installation-feedback").textContent = $("#command-status").textContent;
      $("#run-tabs").hidden = false;
    }
  } finally { if (client === api) { sending = false; renderComposer(); } }
}

$("#new-run").addEventListener("click", () => {
  if (pending || sending || installationBlocked() || !options?.control || !options.orbs.length || !options.setup?.provider) return;
  serial++;
  controller?.abort();
  clearTimeout(timer);
  drafts.set(selected, $("#instruction").value);
  creating = true;
  setupOpen = false;
  selected = "";
  selectedGoal = "";
  goalDetail = null;
  detail = evidence = null;
  $("#setup").hidden = true;
  $("#new-task").hidden = false;
  $("#summary").hidden = $("#review").hidden = $("#run-menu").hidden = true;
  $("#run-menu").open = false;
  $("#run-tabs").hidden = false;
  $("#thread-title").textContent = "New task";
  $("#command-status").textContent = "";
  $("#new-model").value = options.setup.provider.model;
  $(".reading-area").scrollTop = 0;
  renderRuns();
  renderComposer();
  refresh();
});
$("#open-setup").addEventListener("click", showSetup);
$("#cancel-new-task").addEventListener("click", showSetup);
$("#setup-new-task").addEventListener("click", () => $("#new-run").click());
$("#load-models").addEventListener("click", () => providerRequest("models"));
$("#provider-form").addEventListener("submit", event => { event.preventDefault(); providerRequest("provider"); });
$("#setup-model").addEventListener("change", selectSetupModel);
$("#provider-form").addEventListener("invalid", event => {
  if ($("#provider-pricing").contains(event.target)) $("#provider-pricing").open = true;
}, true);
$("#workspace-consent").addEventListener("change", renderComposer);
$("#installation-consent").addEventListener("change", renderComposer);
$("#installation-form").addEventListener("submit", event => {
  event.preventDefault();
  if (!options?.control || sending || pending || !$("#installation-consent").checked || !["Needed", "Failed", "Interrupted"].includes(options.installation?.state)) return;
  if (!confirm(`${$("#installation-disclosure").textContent}\n\nFinish installation with these host changes?`)) return;
  $("#installation-feedback").textContent = "";
  sendCommand({action:"prepare_host",setup_confirmed:true});
});
for (const id of ["#provider-key", "#setup-provider"]) $(id).addEventListener("input", () => {
  providerModels = [];
  $("#setup-model").replaceChildren(new Option("Load models first", ""));
  $("#provider-feedback").textContent = "";
  selectSetupModel();
});
$("#workspace-form").addEventListener("submit", event => {
  event.preventDefault();
  const source = $("#workspace-source").value.trim();
  if (!source.startsWith("/") && !/^https:\/\/github\.com\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+\/?$/.test(source)) {
    $("#setup-error").textContent = "Use an absolute host folder or a public https://github.com/owner/repo URL.";
    return;
  }
  if (!$("#workspace-consent").checked) return;
  sendCommand({action:"create_workspace",name:$("#workspace-name").value.trim(),source,setup_confirmed:true});
});
$("#new-orb").addEventListener("change", renderComposer);
$("#start-form").addEventListener("invalid", event => {
  if ($("#task-advanced").contains(event.target)) $("#task-advanced").open = true;
}, true);
$("#start-spend").addEventListener("change", renderComposer);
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
async function connectLaunchCode(code) {
  $("#login-error").textContent = "Connecting with the one-time launch code…";
  $("#connect-form button").disabled = true;
  try {
    const result = await new ImOrbClient(location.origin, "").connectCode(code);
    if (typeof result.token !== "string" || !result.token) throw new Error("No access token returned. Use the manual token connection below.");
    await connect(result.token);
  } catch (error) { $("#login-error").textContent = `${error.message} Use a fresh launcher link or connect manually below.`; }
  finally { $("#connect-form button").disabled = false; }
}
addEventListener("hashchange", () => {
  const code = takeLaunchCode();
  if (code) connectLaunchCode(code);
});
if (launchCode) {
  const code = launchCode;
  launchCode = null;
  await connectLaunchCode(code);
} else {
  const savedToken = sessionStorage.getItem("imorb-token");
  if (savedToken) connect(savedToken);
}
