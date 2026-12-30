"use strict";
// The Changes panel. On the left the files that are different, on the right the lines of one of them, and below what can
// be done with all of it. What the server is asked to do, and what is said of it, is in changes-panel.js; the lines are
// drawn by diff-view.js; the panel's other pages are in changes-tabs.js.
(() => {
  if (globalThis.RecodeChanges) return;

  const PAGES = { files: "Files", steps: "Step by step", problems: "Problems", checkpoints: "Checkpoints" };
  /** This many files stay drawn, so that one that was looked at before is there at once and at the same place. */
  const KEPT_FILES = 20;
  // A normal task in the chat, under the same permissions. It never pushes.
  const TIDY_COMMITS = [
    "Tidy my uncommitted changes into a few clean commits.",
    "Group related changes into one commit each, in an order that builds up logically.",
    "When one file mixes unrelated changes, stage only part of it (for example `git apply --cached` with a partial patch).",
    "Write short, clear messages in this project's style (look at `git log` first).",
    "Only commit what is already changed: do not edit any file, push, or rewrite existing commits.",
    "When you are done, show the new commits with `git log --oneline` and say if anything was left uncommitted.",
  ].join(" ");

  const panel = ui["changes-modal"];
  let page = "files";
  /** The path of the file on the right, whether a person picked it, and where it stands in the list. */
  let picked = "";
  let isChosen = false;
  let place = 0;
  let listedAs = "";
  /** What is on the right: one of `views`, which are drawn files by path. */
  let shown = null;
  const views = new Map();
  /** Files that were read by themselves, by path, because the list has only the beginning of them or no line at all. */
  const read = new Map();
  /** What the person wrote about lines and has not sent yet. */
  let comments = [];

  const isPlain = () => changesState?.is_git_repo === false;
  const plural = (count, thing) => `${count} ${thing}${count === 1 ? "" : "s"}`;

  // ---- small parts ----

  /** A button. While its work is going on it cannot be pressed again. */
  function press(name, className, run, title = "") {
    const button = partOf("button", className, name);
    button.type = "button";
    if (title) button.title = title;
    button.addEventListener("click", () => {
      const work = run();
      if (typeof work?.finally !== "function") return;
      button.disabled = true;
      void work.finally(() => { button.disabled = false; });
    });
    return button;
  }

  /** For what changes files: the chat's next message waits for it. */
  const act = (run) => () => (pendingAction = run());

  /** Asks the server for something that changes nothing. */
  async function ask(address, body) {
    const init = { method: body ? "POST" : "GET", credentials: "same-origin", headers: apiHeaders(Boolean(body)) };
    if (body) init.body = JSON.stringify(body);
    const res = await fetch(address, init).catch(() => null);
    const data = await res?.json().catch(() => ({}));
    if (!res) throw new Error("The dashboard did not answer.");
    if (!res.ok) throw new Error(data.message || data.error || `It did not work (HTTP ${res.status}).`);
    return data;
  }

  /** What happened to a file. Git says it in two letters: one for what is staged, one for the rest. */
  function kindOf({ status = "", untracked = false }) {
    if (/U|AA|DD/.test(status)) return { letter: "!", word: "In conflict", look: "is-conflict" };
    if (status.endsWith("D")) return { letter: "D", word: "Deleted", look: "is-removed" };
    if (untracked || status.startsWith("A")) return { letter: "A", word: "New", look: "is-added" };
    if (status.startsWith("R")) return { letter: "R", word: "Renamed", look: "" };
    return { letter: "M", word: "Changed", look: "" };
  }
  const isGone = (file) => kindOf(file).letter === "D";

  /** How many lines came and went. Nothing for a file that is too large to count, or that has no lines. */
  function countsOf({ added, removed }) {
    return partOf("span", "changes-counts",
      ...(added ? [partOf("span", "is-added", `+${added}`)] : []),
      ...(removed ? [partOf("span", "is-removed", `−${removed}`)] : []));
  }

  /** A file as a row of a list. A `number` stands in the place of the letter that says what happened to it. */
  function rowFor(file, run, number = 0) {
    const { letter, word, look } = kindOf(file);
    const cut = file.path.lastIndexOf("/") + 1;
    const row = press("", "changes-file", () => {
      row.focus();
      return run();
    });
    row.append(number ? partOf("span", "changes-kind", String(number)) : partOf("span", `changes-kind ${look}`, letter), partOf("span", "changes-name", file.path.slice(cut)),
      partOf("span", "changes-folder", file.path.slice(0, Math.max(0, cut - 1))), countsOf(file));
    row.title = file.path;
    row.setAttribute("aria-label", `${file.path}, ${word.toLowerCase()}, ${file.added || 0} added, ${file.removed || 0} removed`);
    return row;
  }

  /** The name of a file with what can be done with all of it. */
  function headOf(file, ...tools) {
    const { word } = kindOf(file);
    const cut = file.path.lastIndexOf("/") + 1;
    const name = partOf("div", "changes-path", partOf("span", "changes-folder", file.path.slice(0, cut)), textIn("strong", file.path.slice(cut)));
    const tag = word === "Changed" ? [] : [partOf("span", "bots-pill", word)];
    return partOf("header", "changes-file-head", name, ...tag, countsOf(file), partOf("div", "changes-tools", ...tools));
  }

  function openHere(file) {
    closeChangesModal();
    switchView("files");
    return openEditorFile(file.path, false, RecodeDiff.firstLine(file));
  }
  const openButton = (file) => press("Open", "button quiet btn-xs", () => openHere(file), "Opens the file at the first line that changed");

  function toolsOf(file) {
    let [name, title] = ["Revert", "Takes back all that changed in this file"];
    if (file.untracked) [name, title] = ["Delete", "Deletes this new file"];
    if (isGone(file)) [name, title] = ["Bring back", "Puts the file back as it was"];
    return [...(isGone(file) ? [] : [openButton(file)]), press(name, "button quiet btn-xs", act(() => revertChangedFile(file)), title)];
  }

  // ---- what can be done with a line ----

  /** Puts `text` after what is in the message box, for the person to go on with. */
  function putInBox(text) {
    const box = ui.prompt;
    box.value = box.value && !/\s$/.test(box.value) ? `${box.value} ${text}` : `${box.value}${text}`;
    box.dispatchEvent(new Event("input", { bubbles: true }));
    closeChangesModal();
    switchView("session");
    box.focus();
    box.setSelectionRange(box.value.length, box.value.length);
  }

  /** Puts a line into the message box, for a question about it. */
  function quote(path, { number, text }) {
    const said = text.trim().slice(0, 96);
    putInBox(`@${path}:${number} ${said ? `(\`${said}\`) ` : ""}`);
  }

  const nameOf = (line) => (line.sort === "del" ? "a removed line" : `line ${line.number}`);
  function namesOf(hunk) {
    const where = RecodeDiff.whereIs(hunk).toLowerCase();
    return where.startsWith("after") ? `what was removed ${where}` : where;
  }

  /** What diff-view.js needs to know of a file. What is committed can be talked about and not taken back here. */
  function optionsFor(file, { canChange = true } = {}) {
    const changed = () => {
      // Another page shows this file too. It draws it again when it is opened.
      if (page !== "files") forget(file.path);
      drawFoot();
    };
    const asShown = (comment) => ({
      line: comment.line,
      text: comment.text,
      remove: () => {
        comments = comments.filter((one) => one !== comment);
        changed();
      },
    });
    // A file that is new or gone is taken back as a whole.
    const hasParts = canChange && !file.untracked && !isGone(file) && (file.added !== 0 || file.removed !== 0);
    return {
      comments: comments.filter((one) => one.path === file.path).map(asShown),
      onComment: (written) => {
        const comment = { path: file.path, ...written };
        comments.push(comment);
        changed();
        return asShown(comment);
      },
      lineTools: (line) => [
        ["Quote in chat", "Puts this line into the message box", () => quote(file.path, line)],
        ...(hasParts && line.sort !== "ctx" ? [["Revert", "Takes back only this line", act(() => revertSingleDiffLine(file, line.hunk.index, line.at, nameOf(line)))]] : []),
      ],
      hunkTools: (hunk) => [
        ...(isPlain() || !canChange ? [] : [["Stage", "Adds only these lines to what is staged in Git", act(() => stageChangedHunk(file, hunk.index, namesOf(hunk)))]]),
        ...(hasParts ? [["Revert", "Takes back only these lines", act(() => revertChangedHunk(file, hunk.index, namesOf(hunk)))]] : []),
      ],
    };
  }

  // ---- the head of the panel ----

  const sum = partOf("span", "changes-sum");
  const pages = partOf("div", "rebot-mode-seg sheet-pages changes-pages");
  pages.setAttribute("role", "tablist");
  for (const [id, name] of Object.entries(PAGES)) {
    const tab = partOf("button", "rebot-mode-opt", name);
    tab.type = "button";
    tab.dataset.page = id;
    tab.setAttribute("role", "tab");
    tab.addEventListener("click", () => go(id).catch((error) => sayOfChanges(error.message, "error")));
    pages.append(tab);
  }
  const refresh = press("", "button icon-btn", () => loadChanges(true), "Look at the files again");
  refresh.setAttribute("aria-label", "Look at the files again");
  refresh.append(...[globalThis.rcIcon?.("refresh", 15)].filter(Boolean));
  const banner = partOf("div", "models-banner");
  banner.id = "changes-feedback";
  banner.setAttribute("role", "status");
  banner.hidden = true;

  function sumUp() {
    if (!changesState) return "";
    const { files = [], more = 0, branch } = changesState;
    const where = branch ? ` on ${branch}` : "";
    if (files.length === 0) return `Nothing has changed${where}`;
    const isLess = more > 0 || files.some((file) => file.added === null || file.removed === null);
    const count = (what) => files.reduce((all, file) => all + (file[what] || 0), 0);
    return `${countFiles(files.length + more)}, ${isLess ? "at least " : ""}+${count("added")} −${count("removed")}${where}`;
  }

  // ---- the files on the left ----

  const list = partOf("div", "changes-list");
  const listNotes = partOf("div", "changes-notes");
  const side = partOf("div", "changes-side", list, listNotes);
  const main = partOf("div", "changes-main");
  main.tabIndex = -1;
  const back = press("All files", "button quiet btn-xs changes-back", () => { panel.dataset.shows = "list"; });

  function notes() {
    const { more = 0, outside, notes: said } = changesState;
    const rest = more > 0 ? `${more} more ${more === 1 ? "file has" : "files have"} changed. That is too many to list them here.` : "";
    return [rest, outsideSummary(outside), ...(said ?? [])].filter(Boolean);
  }

  const rows = () => [...list.querySelectorAll(".changes-file")];
  const rowOf = (path) => rows().find((row) => row.title === path);

  function drawList() {
    const { orderChangedFiles, fileGroup } = globalThis.RecodeChangeReview;
    const files = orderChangedFiles(changesState.files);
    const paths = files.map((file) => file.path);
    // One that is gone from the list leaves its place to the next.
    if (!paths.includes(picked)) picked = paths[Math.min(place, paths.length - 1)];
    place = paths.indexOf(picked);
    const as = JSON.stringify([files.map((file) => [file.path, file.status, file.added, file.removed]), notes()]);
    if (as !== listedAs) {
      listedAs = as;
      const hadFocus = list.contains(document.activeElement);
      const isOneGroup = new Set(files.map((file) => fileGroup(file.path).id)).size === 1;
      let group = "";
      list.replaceChildren(...files.flatMap((file) => {
        const { label } = fileGroup(file.path);
        const isFirst = label !== group && !isOneGroup;
        group = label;
        return [...(isFirst ? [partOf("h3", "changes-group", label)] : []), rowFor(file, () => pick(file.path))];
      }));
      listNotes.replaceChildren(...notes().map((text) => partOf("p", "", ...withCode(text))));
      if (hadFocus) rowOf(picked)?.focus();
    }
    markPicked();
  }

  function markPicked() {
    for (const row of rows()) {
      const isPicked = row.title === picked;
      if (isPicked) row.setAttribute("aria-current", "true");
      else row.removeAttribute("aria-current");
      row.tabIndex = isPicked ? 0 : -1;
    }
  }

  /** Shows the file `path`, at its line `line` when there is one. */
  function pick(path, line = 0) {
    isChosen = true;
    picked = path;
    place = rows().findIndex((row) => row.title === path);
    panel.dataset.shows = "file";
    markPicked();
    drawFile();
    if (!line) return;
    const number = [...main.querySelectorAll(".diff-number")].find((one) => one.textContent === String(line));
    number?.closest(".diff-row").scrollIntoView?.({ block: "center" });
  }

  /** The keys that move through the rows of a list. `to` shows the row that is reached. */
  function moveByKeys(rowsNow, to) {
    return (event) => {
      const all = rowsNow();
      const at = all.indexOf(document.activeElement);
      const next = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[event.key];
      if (at < 0 || next === undefined || event.metaKey || event.ctrlKey || event.altKey) return;
      event.preventDefault();
      const row = all[next];
      if (!row) return;
      to(row);
      row.focus();
    };
  }
  list.addEventListener("keydown", moveByKeys(rows, (row) => pick(row.title)));

  // ---- the lines on the right ----

  const isWriting = (node) => Boolean(node?.querySelector(".diff-write"));
  /** What the server says a file is like, to tell whether it is still the same. */
  const stateOf = (file) => file.shown ?? JSON.stringify([file.status, file.added, file.removed, file.hunks]);
  const stateOfAll = () => JSON.stringify([changesState?.branch, changesState?.more, (changesState?.files ?? []).map((file) => [file.path, stateOf(file)])]);
  const listed = (path) => changesState?.files?.find((file) => file.path === path);
  function forget(path) {
    if (shown && shown === views.get(path)) shown = null;
    views.delete(path);
  }
  const hasNoLines = (file) => Boolean(file.truncated) && (file.hunks ?? []).length === 0 && !file.diff;

  /** Reads all lines of a file. The answer is kept until the file is different. */
  function readAll(path) {
    const own = { of: stateOf(listed(path)), file: null, wrong: "" };
    read.set(path, own);
    return ask(`/api/changes?file=${encodeURIComponent(path)}`).then(({ files }) => { own.file = files[0]; });
  }

  async function readAndDraw(path) {
    try {
      await readAll(path);
    } catch (error) {
      if (read.has(path)) read.get(path).wrong = error.message;
    }
    if (picked === path && listed(path)) drawFile();
  }

  function drawLines(file, atLeast) {
    const own = read.get(file.path);
    const view = partOf("article", "changes-view", headOf(file, ...toolsOf(file)));
    if (hasNoLines(file)) {
      const again = press("Try again", "button btn-xs", () => readAndDraw(file.path));
      view.append(own?.wrong ? partOf("div", "changes-note", textIn("p", own.wrong), again) : partOf("p", "changes-note", "Reading the lines…"));
      return view;
    }
    const isRead = own?.file === file;
    view.append(RecodeDiff.draw(file, {
      ...optionsFor(file),
      atLeast,
      onClose: () => { if (shown?.isOld) drawFile(); },
      whole: isRead ? null : async () => {
        await readAll(file.path);
        drawFile();
      },
    }));
    return view;
  }

  /** Shows the picked file. What is on the screen stays when it is the same. */
  function drawFile() {
    const inList = listed(picked);
    const own = read.get(picked);
    const isRead = own?.of === stateOf(inList);
    let view = views.get(picked);
    if (!isRead && (own || hasNoLines(inList))) {
      void readAndDraw(picked);
      // All of its lines were there: they stay until the new ones come.
      if (own?.file && shown === view) return;
    }
    const file = (isRead && own.file) || inList;
    const key = JSON.stringify([file.status, stateOf(file), file.truncated, read.get(picked)?.wrong]);
    if (view && view.key !== key && isWriting(view.node)) {
      if (!view.isOld) view.node.prepend(partOf("p", "changes-note", "This file has changed since. Its new lines come when your comment is done."));
      view.isOld = true;
    } else if (view?.key !== key) {
      const drawn = Number(view?.node.querySelector(".diff")?.dataset.drawn || 0);
      const top = view && shown === view ? main.scrollTop : view?.top ?? 0;
      view = { node: drawLines(file, drawn), key, top, isOld: false };
      views.set(picked, view);
      for (const [path, old] of views) {
        if (views.size <= KEPT_FILES) break;
        if (path !== picked && !isWriting(old.node)) views.delete(path);
      }
    }
    if (shown === view) return;
    if (shown) shown.top = main.scrollTop;
    shown = view;
    main.replaceChildren(back, view.node);
    main.scrollTop = view.top;
  }

  function drawNothing() {
    const until = isPlain() ? "What agents change in this folder is shown here until you keep it." : "What you or an agent change in the files is shown here until it is committed.";
    shown = null;
    views.clear();
    listedAs = "";
    list.replaceChildren();
    main.replaceChildren(emptyScreen("Nothing has changed", until), ...notes().map((text) => partOf("p", "changes-note", text)));
  }

  // ---- what can be done with all of it ----

  const commentsText = textIn("p", "");
  const commentsRow = partOf("div", "changes-row changes-comments", commentsText,
    press("Send to the chat", "button btn-xs", () => {
      const said = comments.map(({ path, line, code, text }) => `- \`${path}:${line}\` (\`${code.slice(0, 120).trim()}\`): ${text}`).join("\n");
      forgetComments();
      closeChangesModal();
      switchView("session");
      return submitPromptText(`Please address these inline diff review comments:\n${said}`);
    }),
    press("Remove all", "button quiet btn-xs", () => forgetComments()));

  function forgetComments() {
    comments = [];
    for (const node of [panel, ...[...views.values()].map((view) => view.node)]) {
      for (const box of node.querySelectorAll(".diff-comment")) box.remove();
    }
    drawFoot();
  }

  const message = textField({ maxLength: 200, placeholder: "What do these changes do?" });
  message.setAttribute("aria-label", "Message of the commit");
  const commit = partOf("button", "button primary", "Commit");
  commit.type = "submit";
  const push = press("Push", "button", act(() => pushChanges().finally(readPull)), "Sends the commits of this branch to its remote");
  const tidy = press("Tidy into commits", "button", () => {
    if (active) {
      sayOfChanges("The agent is at work. Tidy the commits when it has finished.", "error");
      return;
    }
    closeChangesModal();
    switchView("session");
    void submitPromptText(TIDY_COMMITS);
  }, "The agent groups these changes into a few clean commits. It does not push.");
  const commitRow = partOf("form", "changes-row changes-commit", message, commit, push, tidy);
  commitRow.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (commit.disabled) return;
    const text = message.value.trim();
    if (!text) {
      sayOfChanges("Write what these changes do first.", "error");
      message.focus();
      return;
    }
    commit.disabled = true;
    pendingAction = commitChanges(text);
    if (await pendingAction) message.value = "";
    commit.disabled = false;
    void readPull();
  });

  const keepRow = partOf("div", "changes-row changes-keep", press("Keep changes", "button primary", act(() => keepChanges())),
    textIn("p", "Later changes are then compared with the files as they are now."));

  const pullRow = partOf("div", "changes-row changes-pull");
  let pullsAsked = 0;

  /** How the checks of a pull request ended: "2 checks passed, 1 is running, 1 failed: macos." */
  function sayChecks(checks = []) {
    const ended = checks.map(({ conclusion, state, name }) => [String(conclusion || state || "").toUpperCase(), name]);
    const failed = ended.filter(([how]) => /^(FAILURE|ERROR|TIMED_OUT|CANCELLED|ACTION_REQUIRED|STARTUP_FAILURE)$/.test(how)).map(([, name]) => name);
    const passed = ended.filter(([how]) => /^(SUCCESS|NEUTRAL)$/.test(how)).length;
    const running = ended.filter(([how]) => how !== "SKIPPED").length - failed.length - passed;
    const names = failed.slice(0, 3).join(", ") + (failed.length > 3 ? ` and ${failed.length - 3} more` : "");
    const parts = [[passed, "passed"], [running, running === 1 ? "is running" : "are running"], [failed.length, `failed: ${names}`]].filter(([count]) => count > 0);
    const text = parts.map(([count, how], at) => (at === 0 ? `${plural(count, "check")} ${how}` : `${count} ${how}`)).join(", ");
    return { text: text && ` ${text}.`, hasFailed: failed.length > 0 };
  }

  function drawPull({ is_git_repo: isRepository, gh_available: canAsk, has_pr: has, pr, branch, message: why }) {
    const row = [];
    const openSheetFor = (name) => press(name, "button btn-xs", () => globalThis.RecodeShip?.openModal("pr"));
    if (isRepository && canAsk && has && pr) {
      const isOpen = pr.state === "OPEN";
      const { text, hasFailed } = isOpen ? sayChecks(pr.checks) : { text: "", hasFailed: false };
      const how = isOpen ? "is open" : pr.state === "MERGED" ? "was merged" : "was closed";
      const look = Object.assign(partOf("a", "button btn-xs", "Look at it"), { href: pr.url, target: "_blank", rel: "noopener" });
      row.push(textIn("p", `Pull request ${pr.number} ${how}.${text}`), look);
      if (hasFailed) row.push(press("Fix what failed", "button btn-xs", fixChecks, "Sends the end of the log to the agent of this chat"));
      if (!isOpen) row.push(openSheetFor("Open another one"));
    } else if (isRepository && canAsk && branch && !["main", "master"].includes(branch)) {
      const isUnknown = has === null || has === undefined;
      const text = isUnknown ? `It is not known whether there is a pull request for ${branch}. ${why || ""}`.trim() : `There is no pull request for ${branch}.`;
      row.push(textIn("p", text), openSheetFor("Open a pull request"));
    }
    pullRow.replaceChildren(...row);
    drawFoot();
  }

  async function readPull() {
    const mine = (pullsAsked += 1);
    const found = await ask("/api/changes/pr-status").catch(() => ({}));
    if (mine === pullsAsked) drawPull(found);
  }

  async function fixChecks() {
    const here = stayHere();
    sayOfChanges("Reading what failed…");
    try {
      const { log, name, run_id: run } = await ask("/api/changes/ci-logs", {});
      if (!log) throw new Error("There is no log of the checks that failed.");
      closeChangesModal();
      switchView("session");
      await here(() => submitPromptText(`Fix the failing CI workflow (${name || "CI"}, run ${run || ""}):\n\`\`\`\n${String(log).slice(-3200)}\n\`\`\``));
    } catch (error) {
      sayOfChanges(error.message, "error");
    }
  }

  const foot = partOf("footer", "changes-foot", commentsRow, commitRow, keepRow, pullRow);

  function drawFoot() {
    const count = (changesState?.files?.length ?? 0) + (changesState?.more ?? 0);
    const isFiles = page === "files" && Boolean(changesState);
    commentsText.textContent = `${plural(comments.length, "comment")} for the agent`;
    commentsRow.hidden = comments.length === 0 || (page !== "files" && page !== "steps");
    commitRow.hidden = !isFiles || isPlain();
    message.hidden = commit.hidden = count === 0;
    tidy.hidden = count < 2;
    keepRow.hidden = !isFiles || !isPlain() || count === 0;
    pullRow.hidden = !isFiles || pullRow.childElementCount === 0;
    foot.hidden = [...foot.children].every((row) => row.hidden);
  }

  // ---- the panel ----

  const hosts = Object.fromEntries(Object.keys(PAGES).map((id) => {
    const host = partOf("div", `changes-page is-${id}`);
    host.setAttribute("role", "tabpanel");
    host.setAttribute("aria-label", PAGES[id]);
    return [id, host];
  }));
  hosts.files.append(side, main);
  panel.replaceChildren(partOf("div", "changes-head", partOf("div", "changes-title", textIn("h2", "Changes"), sum), pages, refresh, ui["changes-close"]),
    banner, ...Object.values(hosts), foot);

  /** Draws what the server said last. Nothing is drawn while the panel is closed. */
  function draw() {
    if (panel.hidden) return;
    drawAround();
    if (page !== "files") {
      globalThis.RecodeChangesTabs?.changed(page);
      return;
    }
    const hasFiles = (changesState?.files ?? []).length > 0;
    side.hidden = !hasFiles;
    if (!changesState) {
      main.replaceChildren(partOf("p", "changes-note", "Looking at the files…"));
    } else if (hasFiles) {
      drawList();
      drawFile();
    } else {
      drawNothing();
    }
  }

  function drawAround() {
    // The page of the files says itself that nothing has changed.
    const isSaid = page === "files" && changesState?.files?.length === 0;
    sum.textContent = isSaid ? "" : sumUp();
    drawFoot();
  }

  function turnTo(which) {
    page = which;
    for (const tab of pages.children) {
      tab.classList.toggle("is-active", tab.dataset.page === which);
      tab.setAttribute("aria-selected", String(tab.dataset.page === which));
    }
    for (const [id, host] of Object.entries(hosts)) host.hidden = id !== which;
    drawAround();
  }

  /** Goes to one of the pages. `at` says where to begin there. */
  async function go(which, at = {}) {
    turnTo(which);
    if (which === "files") {
      draw();
      return;
    }
    await loadPart("changes-tabs");
    if (page === which) await globalThis.RecodeChangesTabs.open(which, hosts[which], at);
  }

  /** Shows the file `path` at its line `line`, or says why it is not here. */
  function showFile(path, line) {
    if (page !== "files") void go("files");
    if (listed(path)) pick(path, line);
    else sayWhereItIs(path);
  }

  /** `isRead` is settled when the server has said what is different now. */
  async function open(which, at, isRead) {
    setBanner(banner, "");
    if (!at.path && !isChosen) [picked, place] = ["", 0];
    panel.dataset.shows = "list";
    if (which !== "files") {
      turnTo(which);
      await isRead;
      if (!panel.hidden && page === which) await go(which, at);
      return;
    }
    void go("files");
    if (at.path && listed(at.path)) pick(at.path, at.line);
    void readPull();
    await isRead;
    if (panel.hidden || page !== "files") return;
    if (at.path) showFile(at.path, at.line);
    if (!panel.contains(document.activeElement)) (rowOf(picked) ?? ui["changes-close"]).focus?.({ preventScroll: true });
  }

  /** For a file that was asked for and is not in the list. */
  function sayWhereItIs(path) {
    const { more = 0 } = changesState ?? {};
    const since = isPlain() ? "as it was before" : "as in the last commit";
    sayOfChanges(more > 0 ? `${path} is ${since}, or one of the ${more} files that are not listed here.` : `${path} is ${since}, so there is nothing to show of it.`);
  }

  globalThis.RecodeChanges = {
    open, go, draw,
    // For the other pages, in changes-tabs.js.
    act, ask, headOf, isGone, isPlain, isWriting, moveByKeys, openButton, openHere, optionsFor, press, putInBox, rowFor, showFile, stateOfAll,
  };
})();
