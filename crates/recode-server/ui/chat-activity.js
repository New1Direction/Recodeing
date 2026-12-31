/* Chat activity: the agent's steps in a turn, told in plain words and gathered into one row.
 *
 * While a turn works, its steps (thinking and tool calls) sit in one group whose summary is a
 * live line saying what is happening now. When the reply starts, or the turn ends, the group
 * settles into a closed "View activity" row. Its steps stay one click away, and a failed step
 * stays marked on the row. The pure helpers are tested in tests/chat-activity.test.cjs; the
 * page (dashboard.js) decides when steps arrive and when a group settles. */
(function (root, factory) {
  if (typeof module === "object" && module.exports) module.exports = factory();
  else root.RecodeChatActivity = factory();
})(typeof self !== "undefined" ? self : this, function () {
  "use strict";

  /** Longest target shown on a step's line, in characters. The whole text is in its details. */
  const MAX_TARGET_CHARS = 90;
  /** Longer paths, and absolute ones, show only their last two parts. */
  const MAX_PATH_CHARS = 48;
  /** Longest tooltip, in characters. */
  const MAX_TITLE_CHARS = 600;

  // ---- plain words for each step ---------------------------------------------------------------

  const text = (value) => (typeof value === "string" ? value : "");

  /** One line with no control, direction or separator characters. */
  function oneLine(value) {
    return text(value)
      .replace(/[\p{Cc}\p{Cf}\p{Cs}\u2028\u2029]/gu, " ")
      .replace(/\s+/g, " ")
      .trim();
  }

  function shorten(value, max = MAX_TARGET_CHARS) {
    return value.length > max ? `${value.slice(0, max).trimEnd()}…` : value;
  }

  function firstLine(value) {
    return oneLine(text(value).split("\n").find((line) => line.trim()) || "");
  }

  function shortPath(value) {
    const path = oneLine(value);
    const absolute = path.startsWith("/") || path.startsWith("~");
    if (!absolute && path.length <= MAX_PATH_CHARS) return path;
    const parts = path.split("/").filter(Boolean);
    return parts.length > 2 ? `…/${parts.slice(-2).join("/")}` : path;
  }

  const pathOf = (input) => text(input.path) || text(input.file_path) || text(input.notebook_path);

  function editedFiles(input) {
    const edits = Array.isArray(input.edits) ? input.edits : [];
    const first = edits.map((edit) => text(edit && edit.path)).find(Boolean) || pathOf(input);
    const more = edits.length > 1 ? ` and ${edits.length - 1} more` : "";
    return first ? `${shortPath(first)}${more}` : "";
  }

  function hostOf(value) {
    try {
      return new URL(text(value)).host;
    } catch {
      return oneLine(value);
    }
  }

  function taskCount(input) {
    if (Array.isArray(input.tasks)) return input.tasks.length === 1 ? "1 task" : `${input.tasks.length} tasks`;
    return firstLine(input.description) || firstLine(input.prompt) || firstLine(input.task);
  }

  const command = (input) => firstLine(input.command);
  const query = (input) => firstLine(input.pattern) || firstLine(input.query);
  const path = (input) => shortPath(pathOf(input));

  // name -> [while running, once done, its target, whether the target is code-like]
  const SHELL = ["Running", "Ran", command, true];
  const SANDBOX = ["Running in a sandbox", "Ran in a sandbox", command, true];
  const READ = ["Reading", "Read", path, true];
  const WRITE = ["Writing", "Wrote", path, true];
  const EDIT = ["Editing", "Edited", editedFiles, true];
  const LIST = ["Listing", "Listed", path, true];
  const FIND = ["Finding files matching", "Found files matching", query, true];
  const SEARCH = ["Searching for", "Searched for", query, true];
  const FETCH = ["Fetching", "Fetched", (input) => hostOf(input.url), false];
  const WEB = ["Searching the web for", "Searched the web for", (input) => firstLine(input.query), false];
  const HELPERS = ["Asking helpers", "Asked helpers", taskCount, false];
  const HELPER = ["Asking a helper", "Asked a helper", taskCount, false];
  const TOOLS = {
    execute_command: SHELL,
    Bash: SHELL,
    vm_exec: SANDBOX,
    command_status: ["Checking a command", "Checked a command", () => "", false],
    stop_command: ["Stopping a command", "Stopped a command", () => "", false],
    read_file: READ,
    Read: READ,
    batch_read: ["Reading files", "Read files", () => "", false],
    write_file: WRITE,
    Write: WRITE,
    edit_file: EDIT,
    Edit: EDIT,
    MultiEdit: EDIT,
    NotebookEdit: EDIT,
    patch: EDIT,
    patch_files: EDIT,
    delete_file: ["Deleting", "Deleted", path, true],
    move_file: ["Moving", "Moved", (input) => shortPath(input.from), true],
    preview_patch: ["Previewing changes to", "Previewed changes to", editedFiles, true],
    list_files: LIST,
    LS: LIST,
    find_files: FIND,
    Glob: FIND,
    glob: FIND,
    search_code: SEARCH,
    Grep: SEARCH,
    grep: SEARCH,
    recall_search: ["Searching past work for", "Searched past work for", query, false],
    recall_read: ["Reading past work", "Read past work", () => "", false],
    fetch_page: FETCH,
    WebFetch: FETCH,
    search_web: WEB,
    WebSearch: WEB,
    inspect_media: ["Looking at", "Looked at", path, true],
    ask_choice: ["Asking you", "Asked you", (input) => firstLine(input.question), false],
    AskUserQuestion: ["Asking you", "Asked you", () => "", false],
    delegate_investigations: HELPERS,
    delegate_investigation: HELPER,
    delegate_edits: HELPERS,
    delegate_edit: HELPER,
    Task: HELPER,
    TodoWrite: ["Updating the plan", "Updated the plan", () => "", false],
  };

  /** An unknown tool: its name in words, and the first familiar field as its target. */
  function generic(name) {
    const words = oneLine(name).replace(/[_-]+/g, " ").trim() || "Tool";
    const label = words.charAt(0).toUpperCase() + words.slice(1);
    const target = (input) => command(input) || path(input) || query(input) || hostOf(input.url || "");
    return [label, label, target, true];
  }

  /**
   * What a tool call is doing, in plain words.
   * @param {string} name the tool's name
   * @param {object | null} input the call's input
   * @param {"queued"|"running"|"done"|"error"|"unknown"} phase "unknown": the turn ended before
   *   its result arrived, so whether it worked is not known
   * @returns {{verb: string, target: string, detail: string, mono: boolean, phase: string}}
   */
  function describeStep(name, input, phase) {
    const [now, past, pick, mono] = TOOLS[name] || generic(name);
    const args = input && typeof input === "object" ? input : {};
    const target = shorten(oneLine(pick(args)));
    const running = phase === "queued" || phase === "running";
    return {
      verb: running ? now : past,
      target,
      detail: text(args.command) || pathOf(args) || text(args.url) || "",
      mono: Boolean(mono && target),
      phase: running ? "running" : PHASES.has(phase) ? phase : "done",
    };
  }

  const PHASES = new Set(["done", "error", "unknown"]);

  /**
   * A thought's line: its bold heading when it starts with one (reasoning summaries often do),
   * otherwise its first sentence, shortened.
   * @param {string} thought
   */
  function thoughtHeadline(thought) {
    const first = firstLine(thought);
    const heading = first.match(/^\*\*(.+?)\*\*$/);
    if (heading) return shorten(oneLine(heading[1]));
    const sentence = first.match(/^.+?[.!?](?=\s|$)/);
    return shorten(withoutMarks(sentence ? sentence[0] : first));
  }

  /** A line without the Markdown marks that would show as raw characters in a label: a heading's
      #s, bold's ** (also a ** whose closing half has not arrived yet) and code's backticks.
      Underscores stay: they are part of names such as __init__.py. */
  function withoutMarks(line) {
    return line.replace(/^#{1,6}\s+/, "").replace(/\*\*|`/g, "").trim();
  }

  /**
   * A notice from the session, such as a retry, as one plain line.
   * @param {string} notice
   * @param {string} level "info", "warn" or "error"
   */
  function describeNote(notice, level) {
    return {
      verb: shorten(firstLine(notice)),
      target: "",
      detail: text(notice),
      mono: false,
      phase: level === "error" ? "error" : "done",
    };
  }

  const count = (n, one, many) => (n === 0 ? "" : n === 1 ? `1 ${one}` : `${n} ${many}`);

  /**
   * The group's summary: what is happening now while it is live, a quiet row once settled.
   * @param {{kind: string, phase: string, verb: string, target: string, mono: boolean}[]} steps
   * @param {boolean} settled
   */
  function summarize(steps, settled) {
    const tools = steps.filter((step) => step.kind === "tool").length;
    const errors = count(steps.filter((step) => step.phase === "error").length, "failed", "failed");
    const unknown = count(steps.filter((step) => step.phase === "unknown").length, "with no result", "with no result");
    const failed = [errors, unknown].filter(Boolean).join(", ");
    const meta = count(tools, "step", "steps");
    if (settled) {
      const verb = tools || steps.some((step) => step.kind !== "thinking") ? "View activity" : "View thinking";
      return { live: false, verb, target: "", mono: false, meta, failed };
    }
    const last = steps[steps.length - 1];
    const now = last && last.phase === "running" ? last : { verb: "Thinking", target: "", mono: false };
    return { live: true, verb: now.verb, target: now.target, mono: now.mono, meta, failed };
  }

  /** The id that ties a tool's start, call and result together. Never its name: two runs of
      the same tool would share a row. */
  function stepKey(event) {
    if (!event || typeof event !== "object") return null;
    return text(event.tool_use_id) || text(event.call_id) || text(event.id) || null;
  }

  // ---- the page ----------------------------------------------------------------------------

  /** Fills `el` with a verb and, when there is one, its target. */
  function fillLine(el, step) {
    const doc = el.ownerDocument;
    const verb = doc.createElement("span");
    verb.className = "activity-verb";
    verb.textContent = step.verb;
    el.replaceChildren(verb);
    if (step.target) {
      const target = doc.createElement(step.mono ? "code" : "span");
      target.className = "activity-target";
      target.textContent = step.target;
      el.append(" ", target);
    }
  }

  const STATE_TEXT = { running: "", done: "", error: "failed", unknown: "no result" };

  /** Records a step on its row and draws its line. */
  function writeStep(row, step) {
    row.dataset.stepKind = step.kind;
    row.dataset.stepPhase = step.phase;
    row.dataset.stepVerb = step.verb;
    row.dataset.stepTarget = step.target || "";
    row.dataset.stepMono = step.mono ? "1" : "";
    const label = row.querySelector(".activity-label");
    if (label) {
      fillLine(label, step);
      const title = oneLine(step.detail || step.target || "");
      if (title) label.title = shorten(title, MAX_TITLE_CHARS);
      else label.removeAttribute("title");
    }
    const summary = row.querySelector(".activity-summary");
    let state = row.querySelector(".activity-state");
    if (!state && summary) {
      state = row.ownerDocument.createElement("span");
      summary.append(state);
    }
    if (state) {
      state.className = `activity-state state-${step.phase}`;
      state.textContent = STATE_TEXT[step.phase] || "";
    }
    const group = row.closest(".activity-group");
    if (group) render(group);
  }

  function readStep(row) {
    const data = row.dataset;
    return {
      kind: data.stepKind || "note",
      phase: data.stepPhase || "done",
      verb: data.stepVerb || "",
      target: data.stepTarget || "",
      mono: data.stepMono === "1",
    };
  }

  function createGroup(doc) {
    const group = doc.createElement("article");
    group.className = "entry activity-group";
    const fold = doc.createElement("details");
    fold.className = "activity-group-fold";
    const summary = doc.createElement("summary");
    summary.className = "activity-group-summary";
    const mark = doc.createElement("span");
    mark.className = "activity-group-mark";
    mark.setAttribute("aria-hidden", "true");
    const line = doc.createElement("span");
    line.className = "activity-group-line";
    const meta = doc.createElement("span");
    meta.className = "activity-group-meta";
    const failed = doc.createElement("span");
    failed.className = "activity-group-failed";
    summary.append(mark, line, meta, failed);
    const steps = doc.createElement("div");
    steps.className = "activity-group-steps";
    fold.append(summary, steps);
    group.append(fold);
    return group;
  }

  const stepsOf = (group) => Array.from(group.querySelectorAll(":scope .activity-group-steps > .entry"));

  /** Redraws the group's summary from its steps. */
  function render(group) {
    const settled = group.classList.contains("is-settled");
    const summary = summarize(stepsOf(group).map(readStep), settled);
    group.classList.toggle("is-live", summary.live);
    group.classList.toggle("has-failed", Boolean(summary.failed));
    const line = group.querySelector(".activity-group-line");
    fillLine(line, summary);
    if (summary.live) line.setAttribute("aria-live", "polite");
    else line.removeAttribute("aria-live");
    group.querySelector(".activity-group-meta").textContent = summary.meta;
    group.querySelector(".activity-group-failed").textContent = summary.failed;
  }

  function addStep(group, row) {
    group.querySelector(".activity-group-steps").append(row);
    render(group);
  }

  /** Ends a group's live line. It stays as open or closed as the reader left it. */
  function settle(group) {
    if (group.classList.contains("is-settled")) return;
    group.classList.add("is-settled");
    render(group);
  }

  const isGroup = (el) => Boolean(el && el.classList && el.classList.contains("activity-group"));
  const isOpenGroup = (el) => isGroup(el) && !el.classList.contains("is-settled");

  return {
    MAX_TARGET_CHARS,
    describeStep,
    describeNote,
    thoughtHeadline,
    summarize,
    stepKey,
    writeStep,
    readStep,
    createGroup,
    addStep,
    render,
    settle,
    isGroup,
    isOpenGroup,
  };
});
