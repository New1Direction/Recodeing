"use strict";
// The Changes panel and the chat's "files changed" bar. renderChangesUi draws them from the
// server's list of changed files; dashboard.js calls it and owns the page state it reads and
// sets (ui, changesState, selectedDiffPath and the diff comment helpers). This file loads just
// before dashboard.js, so the function exists by the time dashboard.js first runs.

async function stageChangedHunk(path, hunkIndex) {
  try {
    if (typeof setBanner === "function") {
      setBanner(ui["changes-feedback"], `Staging hunk #${hunkIndex + 1} in ${path}...`);
    }
    const res = await fetch("/api/changes/stage-hunk", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ path, hunk_index: hunkIndex }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      if (typeof setBanner === "function") {
        setBanner(ui["changes-feedback"], data.message || "Could not stage hunk.", "error");
      }
      return;
    }
    renderChangesUi(data);
    if (typeof setBanner === "function") {
      setBanner(ui["changes-feedback"], `Staged hunk #${hunkIndex + 1} in ${path}.`, "ok");
    }
  } catch {
    if (typeof setBanner === "function") {
      setBanner(ui["changes-feedback"], "Network error while staging hunk.", "error");
    }
  }
}

async function revertSingleDiffLine(path, lineNumber, kind, rawLine) {
  try {
    const res = await fetch("/api/changes/revert-line", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({
        path,
        line_number: lineNumber,
        kind,
        content: rawLine,
      }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      if (typeof setBanner === "function") {
        setBanner(ui["changes-feedback"], data.message || "Could not revert line.", "error");
      }
      return;
    }
    renderChangesUi(data);
    if (typeof setBanner === "function") {
      setBanner(ui["changes-feedback"], `Reverted L${lineNumber} in ${path}.`, "ok");
    }
  } catch {
    if (typeof setBanner === "function") {
      setBanner(ui["changes-feedback"], "Network error while reverting line.", "error");
    }
  }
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

function renderChangesUi(data) {
  if (!data) return;
  changesState = data;
  const files = Array.isArray(data.files) ? data.files : [];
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
      opt.textContent = "No checkpoints saved yet";
      cpSel.append(opt);
    } else {
      for (const cp of cps) {
        const opt = document.createElement("option");
        opt.value = cp.id;
        opt.textContent = safe(`${cp.label} (${cp.changed_count} files)`);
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

  if (!data.is_git_repo) {
    const li = document.createElement("li");
    li.className = "saved-takes-empty";
    li.textContent = "Not a Git repository — open a Git project to review diffs and checkpoints.";
    list.append(li);
    if (preview) {
      preview.classList.add("is-empty");
      preview.textContent = "Git checkpoints and file diff inspection require a `.git` repository.";
    }
    return;
  }

  if (files.length === 0) {
    const li = document.createElement("li");
    li.className = "saved-takes-empty";
    li.textContent = "Working tree clean — no uncommitted changes.";
    list.append(li);
    if (preview) {
      preview.classList.add("is-empty");
      preview.textContent = "No uncommitted diffs right now.";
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
      pendingAction = revertChangedFile(file.path, Boolean(file.untracked));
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
          pendingAction = stageChangedHunk(activeFile.path, Number(h.index ?? 0));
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
          pendingAction = revertChangedHunk(activeFile.path, Number(h.index ?? 0));
        });
        hunkActs.append(hStageBtn, hRevBtn);
        head.append(hdrSpan, hunkActs);

        const body = document.createElement("div");
        body.className = "diff-hunk-body";
        let approxLine = 1;
        const mHdr = /\+(\d+)/.exec(String(h.header || ""));
        if (mHdr) approxLine = Math.max(1, Number(mHdr[1]) || 1);
        for (const ln of Array.isArray(h.lines) ? h.lines : []) {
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
              pendingAction = revertSingleDiffLine(
                activeFile.path,
                curLine,
                isAdd ? "add" : "del",
                s,
              );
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
