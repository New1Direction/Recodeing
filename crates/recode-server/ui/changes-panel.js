"use strict";
// The Changes panel and the chat's "files changed" bar. renderChangesUi draws them from the
// server's list of changed files. In a folder without a repository these are the files that agents
// changed, and "Keep changes" takes the place of a commit; dashboard.js calls it and owns the page state it reads and
// sets (ui, changesState, selectedDiffPath and the diff comment helpers). This file loads just
// before dashboard.js, so the function exists by the time dashboard.js first runs.

const countFiles = (count) => (count === 1 ? "1 file" : `${count} files`);

/** What else has changed in the repository when the project is a folder of it, or "". */
function outsideSummary(outside) {
  const count = Number(outside?.count || 0);
  if (count === 0) return "";
  const names = (outside.names || []).map((name) => `\`${name}\``);
  const more = count > names.length ? ` and ${count - names.length} more` : "";
  const them = count === 1 ? "it" : "them";
  return `${countFiles(count)} changed outside this folder, in the same repository: ${names.join(", ")}${more}. A commit takes ${them} along.`;
}

/** The files and folders that could not be read, or "" when there are none. The server names the first ones. */
function unreadableNames({ count = 0, names = [] } = {}) {
  const named = names.map((name) => `\`${name}\``).join(", ");
  return count > names.length ? `${named} and ${count - names.length} more` : named;
}

/** What to say after a checkpoint was saved: the newest in the list is the one just made. */
function checkpointSummary(data) {
  if (data.checkpoints === null) {
    return "Checkpoint saved. The list could not be read, so it is not known whether files are missing from it.";
  }
  const { left_out: leftOut, unreadable } = data.checkpoints?.[0] || {};
  const isPlain = data.is_git_repo === false;
  const which = isPlain ? "look" : "Git does not track and that look";
  const others = leftOut
    ? ` Not in it: ${countFiles(leftOut)} that ${which} private, are too large or cannot be saved.`
    : "";
  const closed = unreadableNames(unreadable);
  const made = isPlain ? " Folders that a program can make again, such as node_modules, are never in it." : "";
  return `Checkpoint saved.${others}${closed && ` Not in it, because it cannot be read: ${closed}.`}${made}`;
}

/** What a rewind did, what it left alone, and how to undo it. A number that is not known is not zero. */
function rewindSummary(data) {
  const { restored = 0, removed = 0, not_in_checkpoint: others, safety_checkpoint: safety, unreadable } = data.rewind || {};
  const isPart = Boolean(data.rewind?.only_these);
  let left = " Files the checkpoint does not have were left alone. How many there are is not known.";
  if (isPart) left = " It has only what that revert changed: every other file was left as it is.";
  else if (others === 0) left = "";
  else if (others) left = ` Left alone, because the checkpoint does not have them: ${countFiles(others)}.`;
  const closed = unreadableNames(unreadable);
  if (closed) left += ` Left as it is, because it cannot be read: ${closed}.`;
  if (!restored && !removed) {
    const which = closed ? "the files the checkpoint has and that can be read" : "the files the checkpoint has";
    return `Nothing to change: ${which} are as they were then.${left}`;
  }
  const gone = removed ? ` Removed, because the change right after it had brought them: ${countFiles(removed)}.` : "";
  const label = (data.checkpoints || []).find((checkpoint) => checkpoint.id === safety)?.label;
  const undo = safety ? ` To undo this, rewind to: ${label || safety}` : "";
  return `${countFiles(restored)} put back as at the checkpoint.${gone}${left}${undo}`;
}

/** One checkpoint in the list. */
function checkpointName({ label, changed_count: changed, unfinished }) {
  const count = Number.isFinite(changed) ? ` (${countFiles(changed)})` : "";
  return `${unfinished ? "Going back stopped half way. The files before it: " : ""}${label}${count}`;
}

async function rewindToCheckpoint() {
  const cpId = ui["checkpoint-select"]?.value || "";
  if (!cpId) return;
  const say = (text, kind) => setBanner(ui["changes-feedback"], text, kind);
  try {
    say("Rewinding to checkpoint...");
    const res = await fetch("/api/changes/rewind", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ checkpoint_id: cpId }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      // One that stopped in the middle left a checkpoint of what was there: show it.
      await loadChanges();
      say(data.message || "Could not rewind checkpoint.", "error");
      return;
    }
    renderChangesUi(data);
    say(rewindSummary(data), "ok");
  } catch {
    await loadChanges();
    say("The connection was lost. The rewind may still have been done: look at the files before you try again.", "error");
  } finally {
    pendingAction = null;
  }
}

/** What a revert did, how to undo it, and what cannot be undone. `what` says it was done. */
function revertSummary(data, what) {
  if (!data.revert) return `${what} There is no copy, so this cannot be undone.`;
  if (data.revert.undo) return `${what} Undo brings it back.`;
  const { safety_checkpoint: copy, still_staged: staged, staged_was_other: stagedWasOther } = data.revert;
  const label = (data.checkpoints || []).find((checkpoint) => checkpoint.id === copy)?.label;
  const notes = [what];
  if (!copy) notes.push("The file itself was as in the last commit.");
  if (stagedWasOther && !staged) notes.push("Something else was staged of it, and that is not in the copy.");
  if (staged) notes.push(`It is still staged, because Git could not change that: ${staged}`);
  if (copy) notes.push(`To undo this, rewind to: ${label || copy}`);
  return notes.join(" ");
}

/**
 * Ask the server to change a part of `file`, and draw what there is then. The request says which state of
 * the file the page shows, so nothing is done to one that somebody has changed since.
 */
async function changeShownFile(url, file, part, doing, summary) {
  const say = (text, kind) => setBanner(ui["changes-feedback"], text, kind);
  try {
    say(doing);
    const res = await fetch(url, {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ path: file.path, shown: file.shown ?? null, ...part }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      // Most often the file is not as the page shows it.
      await loadChanges();
      say(data.message || "This could not be done.", "error");
      return false;
    }
    renderChangesUi(data);
    say(summary(data), "ok");
    return true;
  } catch {
    await loadChanges();
    say("The connection was lost. It may still have been done: look at the file before you try again.", "error");
    return false;
  } finally {
    pendingAction = null;
  }
}

/** As changeShownFile, for a change of the file itself. */
async function revertShownFile(url, file, part, doing, what) {
  const isDone = await changeShownFile(url, file, part, doing, (data) => revertSummary(data, what));
  if (isDone && typeof currentEditorPath === "string" && currentEditorPath === file.path) {
    void openEditorFile(file.path, true);
  }
}

function revertChangedFile(file) {
  const [doing, done] = file.untracked ? ["Deleting", "Deleted"] : ["Reverting", "Reverted"];
  return revertShownFile("/api/changes/revert-file", file, {}, `${doing} ${file.path}...`, `${done} ${file.path}.`);
}

function revertChangedHunk(file, hunkIndex) {
  const which = `hunk #${hunkIndex + 1} in ${file.path}`;
  const part = { hunk_index: hunkIndex };
  return revertShownFile("/api/changes/revert-hunk", file, part, `Reverting ${which}...`, `Reverted ${which}.`);
}

/** `lineIndex` counts the lines of the hunk from 0, and `lineNumber` is the one in the file. */
function revertSingleDiffLine(file, hunkIndex, lineIndex, lineNumber) {
  const which = `L${lineNumber} in ${file.path}`;
  const part = { hunk_index: hunkIndex, line: lineIndex };
  return revertShownFile("/api/changes/revert-line", file, part, `Reverting ${which}...`, `Reverted ${which}.`);
}

async function stageChangedHunk(file, hunkIndex) {
  const which = `hunk #${hunkIndex + 1} in ${file.path}`;
  const part = { hunk_index: hunkIndex };
  await changeShownFile("/api/changes/stage-hunk", file, part, `Staging ${which}...`, () => `Staged ${which}.`);
}

function askAboutDiffLineInChat(path, lineNumber, rawLine) {
  const promptEl = document.getElementById("prompt");
  if (!promptEl) return;
  const snippet = String(rawLine || "").replace(/^[+-]/, "").trim().slice(0, 96);
  const mention = snippet ? `@${path}:${lineNumber} (\`${snippet}\`) ` : `@${path}:${lineNumber} `;
  const existing = promptEl.value;
  promptEl.value = existing && !/\s$/.test(existing) ? `${existing} ${mention}` : `${existing}${mention}`;
  promptEl.dispatchEvent(new Event("input", { bubbles: true }));
  document.getElementById("changes-close")?.click();
  promptEl.focus();
  const end = promptEl.value.length;
  promptEl.setSelectionRange(end, end);
}

/** In a folder without a repository: the files as they are now are what later changes are compared with. */
async function keepChanges() {
  const say = (text, kind) => setBanner(ui["changes-feedback"], text, kind);
  try {
    const res = await fetch("/api/changes/keep", { method: "POST", credentials: "same-origin", headers: apiHeaders(true) });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      say(data.message || "This could not be done.", "error");
      return;
    }
    renderChangesUi(data);
    say("Kept. From now on the files are compared with how they are now.", "ok");
  } catch {
    say("The connection was lost. Open Changes again to see whether it was done.", "error");
  } finally {
    pendingAction = null;
  }
}

/** What belongs to commits is for a repository. Any other folder has the button that keeps the changes. */
function showWaysToKeep(isPlain, count) {
  const keep = document.getElementById("changes-keep-bar");
  const button = document.getElementById("changes-keep-btn");
  const commit = document.getElementById("changes-commit-bar");
  if (commit) commit.hidden = isPlain;
  if (isPlain && ui["changes-pr-bar"]) ui["changes-pr-bar"].hidden = true;
  if (!keep || !button) return;
  keep.hidden = !isPlain;
  button.disabled = count === 0;
  button.onclick = () => {
    pendingAction = keepChanges();
  };
}

/** One line of text in the list of files. */
function listNote(text) {
  const note = document.createElement("li");
  note.className = "saved-takes-empty";
  note.textContent = safe(text);
  return note;
}

function renderChangesUi(data) {
  if (!data) return;
  changesState = data;
  const files = Array.isArray(data.files) ? data.files : [];
  const isPlain = data.is_git_repo === false;
  showWaysToKeep(isPlain, files.length);
  const badge = ui["changes-count-badge"];
  if (badge) {
    badge.hidden = files.length === 0;
    badge.textContent = String(files.length);
  }
  const totalAdded = files.reduce((acc, f) => acc + Number(f?.added || 0), 0);
  const totalRemoved = files.reduce((acc, f) => acc + Number(f?.removed || 0), 0);
  if (ui["chat-changes-bar"]) {
    ui["chat-changes-bar"].hidden = files.length === 0;
  }
  if (ui["chat-changes-count"]) {
    ui["chat-changes-count"].textContent =
      files.length === 1 ? "1 file changed" : `${files.length} files changed`;
  }
  if (ui["chat-changes-add"]) {
    ui["chat-changes-add"].textContent = `+${totalAdded}`;
  }
  if (ui["chat-changes-del"]) {
    ui["chat-changes-del"].textContent = `-${totalRemoved}`;
  }
  if (typeof renderFilesTree === "function" && workspaceFilesList.length > 0) {
    renderFilesTree();
  }
  if (ui["changes-branch-pill"]) {
    ui["changes-branch-pill"].textContent = safe(data.branch || (standaloneBrowserOs ? "browser-opfs" : "HEAD"));
  }
  if (ui["changes-push-btn"]) {
    ui["changes-push-btn"].hidden = Boolean(standaloneBrowserOs);
  }
  if (ui["changes-commit-btn"]) {
    ui["changes-commit-btn"].disabled = !data.is_git_repo || files.length === 0;
  }
  if (ui["changes-tidy-btn"]) {
    ui["changes-tidy-btn"].hidden = Boolean(standaloneBrowserOs);
    ui["changes-tidy-btn"].disabled = !data.is_git_repo || files.length < 2;
  }

  const cpSel = ui["checkpoint-select"];
  if (cpSel) {
    cpSel.replaceChildren();
    const cps = Array.isArray(data.checkpoints) ? data.checkpoints : [];
    if (cps.length === 0) {
      const opt = document.createElement("option");
      opt.value = "";
      opt.textContent =
        data.checkpoints === null ? "The checkpoints could not be read" : "No checkpoints saved yet";
      cpSel.append(opt);
    } else {
      for (const cp of cps) {
        const opt = document.createElement("option");
        opt.value = cp.id;
        opt.textContent = safe(checkpointName(cp));
        cpSel.append(opt);
      }
    }
    if (ui["checkpoint-rewind-btn"]) {
      ui["checkpoint-rewind-btn"].disabled = cps.length === 0;
    }
  }

  const list = ui["changes-file-list"];
  const preview = ui["changes-diff-preview"];
  if (!list) return;
  list.replaceChildren();

  const outside = outsideSummary(data.outside);
  const notes = Array.isArray(data.notes) ? data.notes : [];
  list.append(...[outside, ...notes].filter(Boolean).map(listNote));

  if (files.length === 0) {
    let none = "Working tree clean — no uncommitted changes.";
    if (isPlain) none = "No agent has changed anything here since you last kept the changes.";
    else if (outside) none = "No uncommitted changes in this folder.";
    list.append(listNote(none));
    if (preview) {
      preview.classList.add("is-empty");
      preview.textContent = isPlain ? "What an agent changes shows up here." : "No uncommitted diffs right now.";
    }
    return;
  }

  // Files that explain the change come first: code, then tests, docs, settings, generated.
  const review = globalThis.RecodeChangeReview;
  const ordered = review ? review.orderChangedFiles(files) : files;
  if (!diffPathPicked || !ordered.some((f) => f.path === selectedDiffPath)) {
    selectedDiffPath = ordered[0].path;
  }

  const groupsShown = review ? new Set(ordered.map((f) => review.fileGroup(f.path).id)) : new Set();
  let lastGroup = null;
  for (const file of ordered) {
    const group = review ? review.fileGroup(file.path) : null;
    if (group && groupsShown.size > 1 && group.id !== lastGroup) {
      const heading = document.createElement("li");
      heading.className = "changes-group-heading";
      heading.textContent = group.label;
      list.append(heading);
      lastGroup = group.id;
    }
    const li = document.createElement("li");
    li.className =
      file.path === selectedDiffPath ? "changes-file-row selected" : "changes-file-row";

    const selBtn = document.createElement("button");
    selBtn.type = "button";
    selBtn.className = "changes-file-btn";
    selBtn.textContent = safe(`${file.status || "M"} ${file.path} (+${file.added}/-${file.removed})`);
    selBtn.title = safe(file.path);
    selBtn.addEventListener("click", () => {
      selectedDiffPath = file.path;
      diffPathPicked = true;
      renderChangesUi(changesState);
    });

    const revBtn = document.createElement("button");
    revBtn.type = "button";
    revBtn.className = "button quiet tiny";
    revBtn.textContent = file.untracked ? "Delete" : "Revert";
    revBtn.addEventListener("click", () => {
      pendingAction = revertChangedFile(file);
    });

    li.append(selBtn, revBtn);
    list.append(li);
  }

  const activeFile = ordered.find((f) => f.path === selectedDiffPath) || ordered[0];
  if (preview && activeFile) {
    preview.classList.remove("is-empty");
    const hunks = Array.isArray(activeFile.hunks) ? activeFile.hunks : [];
    if (hunks.length > 0 && !activeFile.untracked) {
      preview.classList.add("has-hunks");
      preview.replaceChildren();
      for (const h of hunks) {
        const card = document.createElement("div");
        card.className = "diff-hunk";

        const head = document.createElement("div");
        head.className = "diff-hunk-head";
        const hdrSpan = document.createElement("span");
        hdrSpan.className = "diff-hunk-hdr-text";
        hdrSpan.textContent = safe(`${h.header || "@@"} (+${Number(h.added || 0)}/-${Number(h.removed || 0)})`);

        const hunkActs = document.createElement("div");
        hunkActs.className = "rc-diff-hunk-actions";

        const hStageBtn = document.createElement("button");
        hStageBtn.type = "button";
        hStageBtn.className = "button quiet btn-xs";
        if (typeof globalThis.rcSetIconText === "function") {
          globalThis.rcSetIconText(hStageBtn, "check", "Stage hunk", 12);
        } else {
          hStageBtn.textContent = "Stage hunk";
        }
        hStageBtn.title = "Stage only this hunk into the Git index";
        hStageBtn.addEventListener("click", () => {
          pendingAction = stageChangedHunk(activeFile, Number(h.index ?? 0));
        });

        const hRevBtn = document.createElement("button");
        hRevBtn.type = "button";
        hRevBtn.className = "button quiet btn-xs";
        if (typeof globalThis.rcSetIconText === "function") {
          globalThis.rcSetIconText(hRevBtn, "undo", "Revert hunk", 12);
        } else {
          hRevBtn.textContent = "Revert hunk";
        }
        hRevBtn.addEventListener("click", () => {
          pendingAction = revertChangedHunk(activeFile, Number(h.index ?? 0));
        });
        hunkActs.append(...(isPlain ? [] : [hStageBtn]), hRevBtn);
        head.append(hdrSpan, hunkActs);

        const body = document.createElement("div");
        body.className = "diff-hunk-body";
        let approxLine = 1;
        const mHdr = /\+(\d+)/.exec(String(h.header || ""));
        if (mHdr) approxLine = Math.max(1, Number(mHdr[1]) || 1);
        for (const [lineIndex, ln] of (Array.isArray(h.lines) ? h.lines : []).entries()) {
          const s = safe(ln);
          const curLine = approxLine;
          if (!s.startsWith("-")) approxLine += 1;

          const rowEl = document.createElement("div");
          rowEl.className = "diff-line-row";

          const gutterBtn = document.createElement("button");
          gutterBtn.type = "button";
          const lineComments = getDiffCommentsForLine(activeFile.path, curLine);
          gutterBtn.className = lineComments.length > 0
            ? "diff-comment-gutter-btn has-comments"
            : "diff-comment-gutter-btn";
          gutterBtn.textContent = "+";
          gutterBtn.title = `Comment on ${activeFile.path}:${curLine}`;

          const isAdd = s.startsWith("+");
          const isDel = s.startsWith("-");
          const lineEl = document.createElement("span");
          lineEl.className = isAdd
            ? "diff-line diff-line-add"
            : isDel
              ? "diff-line diff-line-del"
              : "diff-line diff-line-ctx";
          lineEl.textContent = s;
          lineEl.title = "Double-click to quote @file:line into Chat";
          lineEl.addEventListener("dblclick", () => {
            askAboutDiffLineInChat(activeFile.path, curLine, s);
          });

          const lineActs = document.createElement("span");
          lineActs.className = "rc-diff-line-actions";

          const askBtn = document.createElement("button");
          askBtn.type = "button";
          askBtn.className = "button quiet tiny rc-diff-ask-btn";
          askBtn.textContent = "Ask @line";
          askBtn.title = `Insert @${activeFile.path}:${curLine} directly into Chat`;
          askBtn.addEventListener("click", () => {
            askAboutDiffLineInChat(activeFile.path, curLine, s);
          });
          lineActs.append(askBtn);

          if (isAdd || isDel) {
            const undoLineBtn = document.createElement("button");
            undoLineBtn.type = "button";
            undoLineBtn.className = "button quiet tiny rc-diff-undo-line-btn";
            undoLineBtn.textContent = "Undo";
            undoLineBtn.title = `Revert only line ${curLine}`;
            undoLineBtn.addEventListener("click", () => {
              pendingAction = revertSingleDiffLine(activeFile, Number(h.index ?? 0), lineIndex, curLine);
            });
            lineActs.append(undoLineBtn);
          }

          rowEl.append(gutterBtn, lineEl, lineActs);
          body.append(rowEl);

          for (const c of lineComments) {
            const chip = document.createElement("div");
            chip.className = "diff-inline-comment";
            const txt = document.createElement("span");
            txt.textContent = `L${c.line}: ${safe(c.note)}`;
            const rm = document.createElement("button");
            rm.type = "button";
            rm.className = "button quiet tiny";
            rm.textContent = "×";
            rm.addEventListener("click", () => {
              removeDiffComment(c.id);
              renderChangesUi(changesState);
            });
            chip.append(txt, rm);
            body.append(chip);
          }

          gutterBtn.addEventListener("click", () => {
            openInlineDiffCommentEditor(body, rowEl, activeFile.path, curLine, s);
          });
        }
        card.append(head, body);
        preview.append(card);
      }
    } else {
      preview.classList.remove("has-hunks");
      preview.textContent = safe(activeFile.diff || "(binary or empty diff)");
    }
  }
}

/** Save the project's files as they are, under the label `note` or a number. */
async function createCheckpoint(note) {
  try {
    setBanner(ui["changes-feedback"], "Saving checkpoint...");
    const res = await fetch("/api/changes/checkpoint", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ label: note || null }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["changes-feedback"], data.message || "Could not create checkpoint.", "error");
      return;
    }
    renderChangesUi(data);
    setBanner(ui["changes-feedback"], checkpointSummary(data), "ok");
  } catch {
    setBanner(ui["changes-feedback"], "Network error while creating checkpoint.", "error");
  } finally {
    pendingAction = null;
  }
}

async function commitChangesUi() {
  const msg = safe(ui["changes-commit-msg"]?.value || "").trim();
  if (!msg) {
    setBanner(ui["changes-feedback"], "Enter a commit message first.", "error");
    ui["changes-commit-msg"]?.focus();
    return;
  }
  try {
    setBanner(ui["changes-feedback"], "Committing workspace changes...");
    const res = await fetch("/api/changes/commit", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ message: msg }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["changes-feedback"], safe(data.message || "Commit failed."), "error");
      return;
    }
    if (ui["changes-commit-msg"]) ui["changes-commit-msg"].value = "";
    renderChangesUi(data);
    const sha = data.commit_sha ? ` (${safe(data.commit_sha)})` : "";
    const leftOut = data.left_out ? `. ${safe(data.left_out)}` : "";
    setBanner(ui["changes-feedback"], `Committed${sha}: ${safe(msg)}${leftOut}`, leftOut ? "" : "ok");
  } catch {
    setBanner(ui["changes-feedback"], "Network error while committing.", "error");
  } finally {
    pendingAction = null;
  }
}
