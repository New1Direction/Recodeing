// Tasks that work on their own, each in a copy of the project, and are tested before anyone looks at them. The Board
// (ui/coordinator.js) lists them with everything else that runs. Here is how one is started, and the page of one.

const THREAD_STATES = {
  running: "Working",
  verified_ready: "Ready to review",
  needs_review: "Needs a look",
  done: "Done",
  merged: "Merged",
  rejected: "Turned down",
  cancelled: "Stopped",
  interrupted: "Interrupted",
  failed: "Failed",
};
const TEST_RESULTS = { passed: "Tests pass", failed: "Tests fail", skipped: "Not tested" };
const TRY_NAMES = { fast: "The fast model", strong: "The stronger model" };

/** The task whose page is open on the Board, and how it was when it was drawn. */
let shownThread = null;
let shownThreadAs = "";

const counted = (number, thing) => `${number} ${thing}${number === 1 ? "" : "s"}`;

function reviewResult(t) {
  const findings = t.review_findings?.length || 0;
  if (findings > 0) return `The review found ${counted(findings, "problem")}`;
  return { clean: "The review found nothing", not_reviewed: "Not reviewed", flagged: "The review found problems" }[t.review_status];
}

/** How a task stands, in one line. */
function threadStanding(t) {
  const size = t.diff_files > 0 ? `+${t.diff_added} −${t.diff_removed} in ${counted(t.diff_files, "file")}` : "";
  return [THREAD_STATES[t.status] || safe(t.status), TEST_RESULTS[t.verify_status], reviewResult(t), size].filter(Boolean).join(", ");
}

function threadAction(label, run, look = "") {
  const button = document.createElement("button");
  button.type = "button";
  button.className = `button ${look}`.trim();
  button.textContent = label;
  button.addEventListener("click", run);
  return button;
}

/** What can be done with a task as it is now. */
function threadActions(t) {
  const isWorking = t.status === "running";
  const isDecided = t.status === "merged" || t.status === "rejected";
  const hasOwnBranch = Boolean(t.isolated_worktree && String(t.branch || "").startsWith("recode/"));
  const actions = [];
  if (hasOwnBranch && !isWorking && !isDecided) {
    actions.push(threadAction(t.in_folder ? "Bring into the folder" : "Merge", () => void mergeWorktreeThread(t), "primary"));
    // A folder without a repository has nothing to open one from.
    if (!t.in_folder) actions.push(threadAction("Open a pull request", () => void openThreadPr(t)));
    actions.push(threadAction("Turn down", () => void rejectWorktreeThread(t.id)));
  }
  if (!isWorking && !isDecided) actions.push(threadAction("Check again", () => void verifyWorktreeThread(t.id)));
  actions.push(threadAction("Show in the chat", () => {
    switchView("session");
    entry("assistant", safe(t.title || t.branch), threadStanding(t), safe(t.output_tail || t.prompt));
  }));
  if (isWorking) actions.push(threadAction("Stop", () => void cancelWorktreeThread(t.id)));
  else actions.push(threadAction("Remove", () => void deleteWorktreeThread(t.id), "quiet"));
  return actions;
}

/** The tries of a task, when there was more than one. */
function tryLine(one) {
  const result = one.verify_ok && one.verify_exit_code != null ? "tests pass" : one.verify_ok || one.verify_skipped ? "not tested" : "tests fail";
  const name = TRY_NAMES[one.label] || safe(one.label).replace(/^cand-/, "Try ");
  const seconds = Math.max(1, Math.round((Number(one.elapsed_ms) || 0) / 1000));
  return `${name} (${safe(one.model)}): ${result}, +${one.diff_added} −${one.diff_removed}, ${seconds} s${one.winner ? ". This one was kept." : ""}`;
}

function findingLine(one) {
  const place = one.line != null ? `${safe(one.path)}:${one.line}` : safe(one.path);
  return `${place}, ${safe(one.severity)}: ${safe(one.title)}. ${safe(one.detail)}`;
}

function threadCard(t) {
  const node = (tag, className, text = "") => Object.assign(document.createElement(tag), { className, textContent: text });
  const list = (title, lines) => {
    const box = node("div", "thread-lines");
    const items = document.createElement("ul");
    items.append(...lines.map((line) => node("li", "", line)));
    box.append(node("h3", "", title), items);
    return box;
  };
  const card = node("article", "thread-card");
  const head = node("div", "thread-card-head");
  const words = document.createElement("div");
  words.append(node("h2", "", safe(t.title || t.prompt)), node("p", "", threadStanding(t)));
  if (t.branch) words.append(node("p", "", !t.isolated_worktree ? "In your project folder" : t.in_folder ? "In a copy of its own" : `On the branch ${safe(t.branch)}`));
  const actions = node("div", "secondary-actions");
  actions.append(...threadActions(t));
  head.append(words, actions);
  card.append(head);
  for (const note of [t.copy_note, t.access_note]) if (note) card.append(node("p", "thread-note", safe(note)));
  card.append(node("pre", "thread-output", safe(t.error || t.output_tail || (t.status === "running" ? "Working…" : "It said nothing."))));
  const tries = Array.isArray(t.attempts) ? t.attempts : [];
  if (tries.length > 1) card.append(list("What was tried", tries.map(tryLine)));
  const findings = Array.isArray(t.review_findings) ? t.review_findings : [];
  if (findings.length > 0) card.append(list("What the review found", findings.map(findingLine)));
  if (t.verify_output) {
    const tests = node("details", "thread-tests");
    tests.open = t.verify_status === "failed";
    tests.append(node("summary", "", t.verify_command ? `What "${safe(t.verify_command)}" said` : "What the tests said"), node("pre", "thread-output", safe(t.verify_output)));
    card.append(tests);
  }
  return card;
}

/** Draws the task that is open, when it is another one or has changed. */
function drawShownThread() {
  const place = ui["threads-list"];
  if (!place) return;
  const shown = threadsState.find((one) => one.id === shownThread);
  const as = shown ? JSON.stringify(shown) : "";
  if (as === shownThreadAs) return;
  shownThreadAs = as;
  place.replaceChildren(...(shown ? [threadCard(shown)] : []));
  if (shownThread && !shown) globalThis.RecodeCoordinator?.closeTask();
}

function showThread(id) {
  shownThread = id;
  shownThreadAs = null;
  drawShownThread();
}

/** The last tasks, below the Board in the side bar. */
function drawThreadsInRail() {
  const mini = ui["rail-threads-list"];
  if (!mini) return;
  mini.hidden = threadsState.length === 0;
  mini.replaceChildren(...threadsState.slice(0, 5).map((t) => {
    const pill = threadAction("", () => void globalThis.RecodeCoordinator?.openTask(t.id));
    pill.className = "rail-thread-pill";
    pill.title = threadStanding(t);
    const dot = Object.assign(document.createElement("span"), { className: `thread-dot ${safe(t.status || "done")}` });
    const label = Object.assign(document.createElement("span"), { className: "rail-thread-pill-title", textContent: safe(t.title || t.branch || t.id) });
    pill.append(dot, label);
    return pill;
  }));
}

function renderThreadsUi(threads) {
  threadsState = Array.isArray(threads) ? threads : [];
  const working = threadsState.filter((t) => t.status === "running");
  for (const t of threadsState) {
    if (lastKnownRunningThreads.has(t.id) && t.status !== "running") {
      notifyUser(THREAD_STATES[t.status] || "A task has ended", t.title || t.id);
    }
  }
  lastKnownRunningThreads = new Set(working.map((t) => t.id));
  drawThreadsInRail();
  drawShownThread();
  if (working.length > 0 && !threadsPollTimer) {
    threadsPollTimer = setInterval(() => void loadThreads(), 3500);
  } else if (working.length === 0 && threadsPollTimer) {
    clearInterval(threadsPollTimer);
    threadsPollTimer = null;
  }
}

/** A folder without Git cannot be copied, so there the one agent works in the folder itself. */
function offerOwnCopy(isThere) {
  const tick = ui["thread-worktree-toggle"];
  if (!tick || tick.disabled === !isThere) return;
  tick.disabled = !isThere;
  tick.checked = isThere;
  tick.parentElement.title = isThere
    ? "Your own files stay as they are until you merge"
    : "Agents get a copy of their own only in a project with Git for now. Here one at a time works in the folder itself.";
}

async function loadThreads() {
  try {
    const res = await fetch("/api/threads", { credentials: "same-origin", headers: apiHeaders(false) });
    if (!res.ok) return;
    const data = await res.json();
    offerOwnCopy(data.git_available !== false);
    renderThreadsUi(data.threads || []);
  } catch {
    // The next look may work.
  }
}

const sayOnBoard = (text, tone = "") => setBanner(ui["thread-feedback"], text, tone);
const NO_ANSWER = "The dashboard did not answer. Is Recodeing still running?";
/** Why the dashboard refused, in its own words. Some answers carry a short name for programs beside them. */
const reasonIn = (data, otherwise) => safe(data.message || data.error || otherwise);

/** A request that changes a task. The whole address stands at the call, where scripts/page_calls.py looks for it. */
function askThread(method, address, body = undefined) {
  const sent = body && { body: JSON.stringify(body) };
  return fetch(address, { method, credentials: "same-origin", headers: apiHeaders(true), ...sent });
}

/** Asks for a change, and says how it went. `done` gives the words for a success. */
async function changeThread(asks, doing, done) {
  sayOnBoard(doing);
  try {
    const res = await asks();
    const data = await res.json().catch(() => ({}));
    if (!res.ok) return sayOnBoard(reasonIn(data, `The dashboard answered ${res.status}.`), "error");
    const [text, tone = "ok"] = done(data);
    sayOnBoard(text, tone);
    await loadThreads();
  } catch {
    sayOnBoard(NO_ANSWER, "error");
  }
}

async function spawnWorktreeThread(prompt, branch = "", isolated = true) {
  const how = {
    isolated_worktree: isolated,
    mode: activeOrchestrator,
    strategy: ui["thread-strategy-select"]?.value || "cascade",
    verify_command: String(ui["thread-verify-input"]?.value || "").trim() || undefined,
    adversarial_review: true,
  };
  if (ui["thread-batch-toggle"]?.checked) {
    const tasks = String(ui["thread-batch-input"]?.value || "").split(/\r?\n/).map((line) => line.trim()).filter(Boolean).slice(0, 8);
    if (tasks.length === 0) return sayOnBoard("Write down the tasks, one on each line.", "error");
    return changeThread(() => askThread("POST", "/api/threads/batch", { ...how, tasks }), `Starting ${counted(tasks.length, "task")}…`, (data) => {
      const left = Array.isArray(data.not_started) ? data.not_started : [];
      ui["thread-batch-input"].value = left.map((one) => one.task).join("\n");
      if (left.length > 0) return [`Started ${data.count} of ${tasks.length}. ${safe(left[0].error)}`, "error"];
      return [`Started ${counted(Number(data.count || tasks.length), "task")}.`];
    });
  }
  const task = String(prompt || "").trim();
  if (!task) return sayOnBoard("Write down what should be done.", "error");
  return changeThread(() => askThread("POST", "/api/threads", { ...how, prompt: task, branch: branch || undefined }), "Starting…", (data) => {
    if (ui["thread-prompt-input"]) ui["thread-prompt-input"].value = "";
    if (ui["thread-branch-input"]) ui["thread-branch-input"].value = "";
    return [`Started${data.thread?.branch ? ` on the branch ${safe(data.thread.branch)}` : ""}.`];
  });
}

function verifyWorktreeThread(id) {
  const asks = () => askThread("POST", `/api/threads/${encodeURIComponent(id)}/verify`, {
    verify_command: String(ui["thread-verify-input"]?.value || "").trim() || undefined,
  });
  return changeThread(asks, "Running the tests again…", (data) => {
    const result = data.thread?.verify_status;
    return [`${TEST_RESULTS[result] || "Checked"}.`, result === "failed" ? "error" : "ok"];
  });
}

function mergeWorktreeThread(t) {
  const asks = () => askThread("POST", `/api/threads/${encodeURIComponent(t.id)}/merge`, {});
  const what = t.in_folder ? "its work" : safe(t.branch);
  return changeThread(asks, `Bringing in ${what}…`, (data) => {
    if (!data.merged) return [reasonIn(data, "Nothing was merged."), "error"];
    return [t.in_folder ? `Its work is in the folder ${safe(data.into)} now.` : `Merged ${what} into ${safe(data.into)}.`];
  });
}

function openThreadPr(t) {
  const asks = () => askThread("POST", `/api/threads/${encodeURIComponent(t.id)}/pr`, {});
  return changeThread(asks, `Pushing ${safe(t.branch)} and opening a pull request…`, (data) => (
    data.url ? [`The pull request is open: ${safe(data.url)}`] : [reasonIn(data, "No pull request was opened."), "error"]
  ));
}

function rejectWorktreeThread(id) {
  const asks = () => askThread("POST", `/api/threads/${encodeURIComponent(id)}/reject`, { cleanup: true });
  return changeThread(asks, "Turning it down…", () => ["Turned down. Its copy of the project is gone."]);
}

async function cancelWorktreeThread(id) {
  await askThread("POST", `/api/threads/${encodeURIComponent(id)}/cancel`, {}).catch(() => {});
  await loadThreads();
}

/** Its copy and its branch go too. The server names the work that would be lost, and the person decides. */
async function deleteWorktreeThread(id, mayLose = false) {
  try {
    const agreed = mayLose ? "?discard_work=true" : "";
    const res = await askThread("DELETE", `/api/threads/${encodeURIComponent(id)}${agreed}`);
    const data = await res.json().catch(() => ({}));
    if (data.code === "unsaved_work" && !mayLose) {
      if (confirm(`${reasonIn(data, "Its work is nowhere else.")}\n\nRemove the task and lose this work?`)) await deleteWorktreeThread(id, true);
      return;
    }
    if (!res.ok) sayOnBoard(reasonIn(data, "The task was not removed."), "error");
  } catch {
    sayOnBoard(NO_ANSWER, "error");
  }
  await loadThreads();
}

ui["thread-batch-toggle"]?.addEventListener("change", () => {
  const isBatch = Boolean(ui["thread-batch-toggle"].checked);
  ui["thread-prompt-input"].hidden = isBatch;
  ui["thread-batch-input"].hidden = !isBatch;
  ui["thread-spawn-btn"].textContent = isBatch ? "Start all" : "Start";
});

ui["thread-spawn-btn"]?.addEventListener("click", () => {
  void spawnWorktreeThread(
    ui["thread-prompt-input"]?.value || "",
    ui["thread-branch-input"]?.value || "",
    ui["thread-worktree-toggle"] ? Boolean(ui["thread-worktree-toggle"].checked) : true,
  );
});

for (const field of [ui["thread-prompt-input"], ui["thread-branch-input"], ui["thread-verify-input"]]) {
  field?.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || event.isComposing) return;
    event.preventDefault();
    ui["thread-spawn-btn"]?.click();
  });
}

// Hooks & Permission Rules Editor
