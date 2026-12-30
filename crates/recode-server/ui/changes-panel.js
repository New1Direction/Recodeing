"use strict";
// What is different in the project's files: the number at the button, the bar in the chat, and what the server is asked to
// do with a change. The panel that shows all of it is in changes-view.js, which loads when it is opened for the first
// time. In a folder without a repository these are the files that agents changed, and "Keep changes" takes the place of a
// commit. This file loads just before dashboard.js, which owns what is used here of the page (ui, changesState), so its
// functions are there by the time dashboard.js runs.

const countFiles = (count) => (count === 1 ? "1 file" : `${count.toLocaleString("en-US")} files`);

// The answers come in any order. One that was asked for before what is on the screen is not shown.
let changesAsked = 0;
let changesShown = 0;

// ---- what is said about it ----

/** A text for a person, with the names that stand in backticks as code. For `append`. */
function withCode(text) {
  const parts = text.split("`");
  if (parts.length % 2 === 0) return [text];
  return parts.map((part, at) => (at % 2 ? textIn("code", part) : part));
}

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

/** What going back to a checkpoint did, and what it left alone. A number that is not known is not zero. */
function rewindSummary(data) {
  const { restored = 0, removed = 0, not_in_checkpoint: others, unreadable } = data.rewind || {};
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
  return `${countFiles(restored)} put back as at the checkpoint.${gone}${left}`;
}

/** What a revert did, and what cannot be undone of it. `what` says it was done. */
function revertSummary(data, what) {
  if (!data.revert) return `${what} There is no copy, so this cannot be undone.`;
  const { safety_checkpoint: copy, undo, still_staged: staged, staged_was_other: stagedWasOther } = data.revert;
  const notes = [what];
  if (!copy && !undo) notes.push("The file itself was as in the last commit.");
  if (stagedWasOther && !staged) notes.push("Something else was staged of it, and that is not in the copy.");
  if (staged) notes.push(`It is still staged, because Git could not change that: ${staged}`);
  return notes.join(" ");
}

/** What takes back what was just done, or null when nothing can. The server made a copy before, or a turn to undo. */
function undoOf({ revert, rewind }) {
  const copy = (revert ?? rewind)?.safety_checkpoint;
  if (copy) return () => rewindToCheckpoint(copy, { summary: undoneSummary });
  return revert?.undo ? () => bringBack(revert.undo) : null;
}

function undoneSummary(data) {
  const closed = unreadableNames(data.rewind?.unreadable);
  return `Undone. The files are as they were before${closed && `, except these, which cannot be read: ${closed}`}.`;
}

/**
 * Says what comes of something that is done with the changes: in the panel while it is open, with a button that undoes
 * it, and otherwise at the edge of the page. Without a `tone` it is still going on.
 */
function sayOfChanges(text, tone = "", undo = null) {
  const banner = document.getElementById("changes-feedback");
  if (!banner || ui["changes-modal"]?.hidden) {
    if (tone) showMagicToast("Changes", text, tone);
    return;
  }
  setBanner(banner, text, tone);
  banner.replaceChildren(...withCode(text));
  if (!undo) return;
  const button = document.createElement("button");
  button.type = "button";
  button.className = "button btn-xs";
  button.textContent = "Undo";
  button.addEventListener("click", () => {
    button.disabled = true;
    pendingAction = undo();
  });
  banner.append(button);
}

// ---- what the server is asked ----

/** Asks the server for something that changes files, and throws the sentence that says why it did not. */
async function askToChange(address, body) {
  let res;
  try {
    res = await fetch(address, {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: body && JSON.stringify(body),
    });
  } catch {
    throw new Error("The dashboard did not answer. It may still have been done: look at the files before you try again.");
  }
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.message || data.error || "This could not be done.");
  return data;
}

/**
 * Does one thing with the changes: says that it is going on, asks the server with `ask`, draws what there is then, and
 * says what came of it. Gives back whether it was done.
 */
async function changeFiles(ask, doing, summary, say = sayOfChanges) {
  try {
    say(doing);
    const data = await ask();
    // Most answers are the changes as they are now.
    if ("checkpoints" in data) renderChangesUi(data);
    say(summary(data), "ok", summary === undoneSummary ? null : undoOf(data));
    return true;
  } catch (error) {
    // Most often the files are not as the page shows them, or something was left half way: show what there is.
    await loadChanges();
    say(error.message, "error");
    return false;
  } finally {
    pendingAction = null;
  }
}

/**
 * Changes a part of `file`. The request says which state of the file the page shows, so nothing is done to one that
 * somebody has changed since.
 */
function changeShownFile(what, file, part, doing, summary) {
  const body = { path: file.path, shown: file.shown ?? null, ...part };
  return changeFiles(() => askToChange(`/api/changes/${what}`, body), doing, summary);
}

/** As changeShownFile, for a change of the file itself. */
async function revertShownFile(what, file, part, doing, done) {
  const isDone = await changeShownFile(what, file, part, doing, (data) => revertSummary(data, done));
  // The editor shows it as it is now. A new file that was deleted has nothing to show.
  if (isDone && !file.untracked && typeof currentEditorPath === "string" && currentEditorPath === file.path) {
    void openEditorFile(file.path, true);
  }
}

function revertChangedFile(file) {
  let words = ["Reverting", "Reverted"];
  if (file.untracked) words = ["Deleting", "Deleted"];
  else if (file.status === "D") words = ["Bringing back", "Brought back"];
  return revertShownFile("revert-file", file, {}, `${words[0]} ${file.path}…`, `${words[1]} ${file.path}.`);
}

/** `which` names the lines, as in "line 21". */
function revertChangedHunk(file, hunkIndex, which) {
  const part = { hunk_index: hunkIndex };
  return revertShownFile("revert-hunk", file, part, `Reverting ${which} of ${file.path}…`, `Reverted ${which} of ${file.path}.`);
}

/** `lineIndex` counts the lines of the group from 0. */
function revertSingleDiffLine(file, hunkIndex, lineIndex, which) {
  const part = { hunk_index: hunkIndex, line: lineIndex };
  return revertShownFile("revert-line", file, part, `Reverting ${which} of ${file.path}…`, `Reverted ${which} of ${file.path}.`);
}

function stageChangedHunk(file, hunkIndex, which) {
  const part = { hunk_index: hunkIndex };
  return changeShownFile("stage-hunk", file, part, `Staging ${which} of ${file.path}…`, () => `Staged ${which} of ${file.path}.`);
}

/** Save the project's files as they are, under the label `note` or a number. */
function createCheckpoint(note, say) {
  const ask = () => askToChange("/api/changes/checkpoint", { label: note || null });
  return changeFiles(ask, "Saving the files…", checkpointSummary, say);
}

/** Goes back to the checkpoint `id`, or to the one that was saved last. */
async function rewindToCheckpoint(id = "", { summary = rewindSummary, say = sayOfChanges } = {}) {
  if (!id) await loadChanges();
  const to = id || changesState?.checkpoints?.[0]?.id;
  if (to) return changeFiles(() => askToChange("/api/changes/rewind", { checkpoint_id: to }), "Going back…", summary, say);
  pendingAction = null;
  const isKnown = Array.isArray(changesState?.checkpoints);
  say(isKnown ? "No checkpoint was saved yet, so there is nothing to go back to." : "The checkpoints could not be read, so nothing was done.", "error");
  return false;
}

/** Undoes the turn `id`, which a revert in a folder without a repository made. */
function bringBack(id) {
  const ask = async () => {
    await askToChange("/api/undo/apply", { id });
    await loadChanges();
    return {};
  };
  return changeFiles(ask, "Undoing…", undoneSummary);
}

/** In a folder without a repository: the files as they are now are what later changes are compared with. */
function keepChanges() {
  const kept = () => "Kept. From now on the files are compared with how they are now.";
  return changeFiles(() => askToChange("/api/changes/keep"), "Keeping the changes…", kept);
}

function commitChanges(message) {
  const summary = ({ commit_sha: id, left_out: leftOut }) => `Committed${id ? ` as ${id}` : ""}: ${message}${leftOut ? `. ${leftOut}` : ""}`;
  return changeFiles(() => askToChange("/api/changes/commit", { message }), "Making the commit…", summary);
}

function pushChanges() {
  return changeFiles(() => askToChange("/api/changes/push"), "Pushing…", ({ output }) => output || "Pushed.");
}

// ---- what the page shows of it while the panel is closed ----

/** Takes over what the server says of the files. `turn` is when it was asked for: without one it is the newest. */
function renderChangesUi(data, turn = (changesAsked += 1)) {
  if (!data || turn < changesShown) return;
  changesShown = turn;
  changesState = data;
  const files = Array.isArray(data.files) ? data.files : [];
  const count = files.length + (data.more || 0);
  const sum = (what) => files.reduce((all, file) => all + (file[what] || 0), 0);
  const show = (id, text) => {
    if (ui[id]) ui[id].textContent = text;
  };
  if (ui["changes-count-badge"]) ui["changes-count-badge"].hidden = count === 0;
  show("changes-count-badge", String(count));
  if (ui["chat-changes-bar"]) ui["chat-changes-bar"].hidden = count === 0;
  show("chat-changes-count", `${countFiles(count)} changed`);
  show("chat-changes-add", `+${sum("added")}`);
  show("chat-changes-del", `−${sum("removed")}`);
  if (typeof renderFilesTree === "function" && workspaceFilesList.length > 0) renderFilesTree();
  globalThis.RecodeChanges?.draw();
}
