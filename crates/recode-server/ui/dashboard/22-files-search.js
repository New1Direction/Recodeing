
function jumpEditorToLine(lineNum, colNum = 1, matchLen = 0) {
  const ta = ui["editor-textarea"];
  if (!ta) return;
  const val = ta.value || "";
  const lines = val.split("\n");
  const targetLineIdx = Math.max(0, Math.min(lines.length - 1, Number(lineNum || 1) - 1));
  let offset = 0;
  for (let i = 0; i < targetLineIdx; i++) {
    offset += lines[i].length + 1;
  }
  const colOffset = Math.max(0, Math.min(lines[targetLineIdx].length, Number(colNum || 1) - 1));
  const start = offset + colOffset;
  const end = matchLen > 0 ? Math.min(val.length, start + matchLen) : start;
  ta.focus();
  ta.setSelectionRange(start, end);
  const ratio = lines.length > 1 ? targetLineIdx / lines.length : 0;
  ta.scrollTop = Math.max(0, Math.round(ta.scrollHeight * ratio - ta.clientHeight * 0.35));
  if (ui["editor-gutter"]) ui["editor-gutter"].scrollTop = ta.scrollTop;
  if (ui["editor-highlight"]) ui["editor-highlight"].scrollTop = ta.scrollTop;
  updateEditorCursorStatus();
}

async function runWorkspaceSearch() {
  const query = safe(ui["files-search-input"]?.value || "").trim();
  const meta = ui["files-search-meta"];
  const resultsBox = ui["files-search-results"];
  if (!resultsBox || !meta) return;
  if (!query) {
    meta.textContent = "Type to search across all workspace files.";
    resultsBox.replaceChildren();
    return;
  }
  meta.textContent = "Searching…";
  try {
    const res = await fetch("/api/files/search", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ query, case_sensitive: workspaceSearchCaseSensitive }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      meta.textContent = safe(data.message || "Search failed.");
      return;
    }
    const matches = Array.isArray(data.matches) ? data.matches : [];
    meta.textContent = data.truncated
      ? `${matches.length}+ matches (showing first ${matches.length})`
      : `${matches.length} ${matches.length === 1 ? "match" : "matches"}`;
    if (data.note) meta.textContent += `. ${safe(data.note)}`;
    resultsBox.replaceChildren();
    if (matches.length === 0) {
      const li = document.createElement("li");
      li.className = "saved-takes-empty";
      li.textContent = "No matches found.";
      resultsBox.append(li);
      return;
    }
    for (const m of matches) {
      const li = document.createElement("li");
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "files-search-hit";
      btn.title = `${safe(m.path)}:${m.line}`;

      const loc = document.createElement("div");
      loc.className = "files-search-loc mono";
      loc.textContent = `${safe(m.path)}:${m.line}`;

      const prev = document.createElement("div");
      prev.className = "files-search-prev mono";
      prev.textContent = safe(m.preview || "");

      btn.append(loc, prev);
      btn.addEventListener("click", async () => {
        await openEditorFile(m.path);
        jumpEditorToLine(m.line, m.column || 1, query.length);
      });
      li.append(btn);
      resultsBox.append(li);
    }
  } catch {
    meta.textContent = "Workspace search error.";
  }
}

function updateFindMatches(jumpFirst = true) {
  const ta = ui["editor-textarea"];
  const needle = ui["editor-find-input"]?.value || "";
  findMatches = [];
  findActiveIdx = -1;
  if (ta && needle) {
    const hay = ta.value || "";
    const lowHay = hay.toLowerCase();
    const lowNeedle = needle.toLowerCase();
    let idx = 0;
    while ((idx = lowHay.indexOf(lowNeedle, idx)) !== -1) {
      findMatches.push({ start: idx, end: idx + needle.length });
      idx += Math.max(1, lowNeedle.length);
      if (findMatches.length >= 1000) break;
    }
    if (findMatches.length > 0 && jumpFirst) {
      selectFindMatch(0);
      return;
    }
  }
  if (ui["editor-find-count"]) {
    ui["editor-find-count"].textContent =
      findMatches.length > 0 ? `${findActiveIdx + 1}/${findMatches.length}` : "0/0";
  }
}

function selectFindMatch(index) {
  const ta = ui["editor-textarea"];
  if (!ta || findMatches.length === 0) {
    if (ui["editor-find-count"]) ui["editor-find-count"].textContent = "0/0";
    return;
  }
  findActiveIdx = ((index % findMatches.length) + findMatches.length) % findMatches.length;
  const hit = findMatches[findActiveIdx];
  if (ui["editor-find-count"]) {
    ui["editor-find-count"].textContent = `${findActiveIdx + 1}/${findMatches.length}`;
  }
  const ln = (ta.value || "").slice(0, hit.start).split("\n").length;
  const totalLines = Math.max(1, (ta.value || "").split("\n").length);
  ta.focus();
  ta.setSelectionRange(hit.start, hit.end);
  ta.scrollTop = Math.max(0, Math.round((ta.scrollHeight * (ln - 1)) / totalLines - ta.clientHeight * 0.35));
  if (ui["editor-gutter"]) ui["editor-gutter"].scrollTop = ta.scrollTop;
  if (ui["editor-highlight"]) ui["editor-highlight"].scrollTop = ta.scrollTop;
  updateEditorCursorStatus();
}

function openInFileFindBar() {
  if (!currentEditorPath || !ui["editor-find-bar"] || !ui["editor-find-input"]) return;
  const ta = ui["editor-textarea"];
  ui["editor-find-bar"].hidden = false;
  if (ta && ta.selectionEnd > ta.selectionStart) {
    const sel = ta.value.slice(ta.selectionStart, ta.selectionEnd);
    if (sel && !sel.includes("\n") && sel.length <= 120) {
      ui["editor-find-input"].value = sel;
    }
  }
  updateFindMatches(false);
  ui["editor-find-input"].focus();
  ui["editor-find-input"].select();
}

function replaceCurrentFindMatch(replaceAll = false) {
  const ta = ui["editor-textarea"];
  const needle = ui["editor-find-input"]?.value || "";
  const rep = ui["editor-replace-input"]?.value ?? "";
  if (!ta || !needle || !currentEditorPath) return;
  if (replaceAll) {
    if (findMatches.length === 0) updateFindMatches(false);
    if (findMatches.length === 0) return;
    const src = ta.value || "";
    let out = "";
    let pos = 0;
    for (const m of findMatches) {
      out += src.slice(pos, m.start) + rep;
      pos = m.end;
    }
    out += src.slice(pos);
    const replacedCount = findMatches.length;
    ta.value = out;
    updateEditorDirtyState(true);
    updateFindMatches(false);
    showMagicToast("Replaced all", `${replacedCount} occurrences`, "ok");
    return;
  }
  if (findActiveIdx < 0 || findActiveIdx >= findMatches.length) {
    updateFindMatches(true);
    return;
  }
  const hit = findMatches[findActiveIdx];
  ta.setRangeText(rep, hit.start, hit.end, "select");
  updateEditorDirtyState(true);
  const nextIdx = findActiveIdx;
  updateFindMatches(false);
  if (findMatches.length > 0) selectFindMatch(nextIdx);
}

async function loadFilesList() {
  try {
    const res = await fetch("/api/files", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    const data = await res.json();
    workspaceFilesList = Array.isArray(data.files) ? data.files : [];
    workspaceFilesNote = safe(data.note || "");
    if (ui["files-root-label"] && data.project_name) {
      ui["files-root-label"].textContent = `${safe(data.project_name)} — Files & Editor`;
    }
    if (ui["files-count-pill"]) {
      ui["files-count-pill"].textContent = `${workspaceFilesList.length} files`;
    }
    renderFilesTree();
    if (!currentEditorPath && workspaceFilesList.length > 0) {
      const preferred =
        workspaceFilesList.find((f) => f.path === "main.py" || f.path === "README.md") ||
        workspaceFilesList[0];
      if (preferred) void openEditorFile(preferred.path);
    }
  } catch {
    // Non-fatal in disconnected views.
  }
}

function scrollEditorToLine(targetLine) {
  const ta = ui["editor-textarea"];
  if (!ta || !(targetLine > 0)) return;
  const lines = (ta.value || "").split("\n");
  const clamped = Math.min(lines.length, Math.max(1, Math.floor(targetLine)));
  let start = 0;
  for (let idx = 0; idx < clamped - 1; idx++) start += lines[idx].length + 1;
  const end = start + (lines[clamped - 1] || "").length;
  ta.focus();
  ta.setSelectionRange(start, end);
  ta.scrollTop = Math.max(0, Math.round((ta.scrollHeight * (clamped - 1)) / Math.max(1, lines.length) - ta.clientHeight * 0.32));
  if (ui["editor-gutter"]) ui["editor-gutter"].scrollTop = ta.scrollTop;
  if (ui["editor-highlight"]) ui["editor-highlight"].scrollTop = ta.scrollTop;
  updateEditorCursorStatus();
}

async function openEditorFile(path, force = false, line = 0) {
  if (!path) return;
  if (!force && openEditorTabs.has(path)) {
    activateEditorTab(path);
    if (line > 0) scrollEditorToLine(line);
    return;
  }
  try {
    const res = await fetch("/api/files/read", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ path }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      if (ui["files-import-status"]) ui["files-import-status"].textContent = safe(data.message || "Could not open file.");
      return;
    }
    const canonicalPath = String(data.path || path);
    const body = String(data.content || "");
    openEditorTabs.set(canonicalPath, { saved: body, draft: body });
    activateEditorTab(canonicalPath);
    if (line > 0) scrollEditorToLine(line);
  } catch {
    // Ignore read errors.
  }
}

async function saveEditorFile() {
  if (!currentEditorPath || !ui["editor-textarea"]) return;
  const content = ui["editor-textarea"].value;
  if (ui["editor-save-btn"]) ui["editor-save-btn"].disabled = true;
  try {
    const res = await fetch("/api/files/write", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ path: currentEditorPath, content }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      window.alert(safe(data.message || "Could not save file."));
      return;
    }
    currentEditorSavedContent = content;
    if (openEditorTabs.has(currentEditorPath)) {
      const tab = openEditorTabs.get(currentEditorPath);
      tab.saved = content;
      tab.draft = content;
    }
    updateEditorDirtyState();
    await loadFilesList();
    void loadChanges(false);
    if (ui["files-import-status"]) {
      ui["files-import-status"].textContent = `Saved ${safe(currentEditorPath)} (${formatBytes(content.length)}).`;
    }
    showMagicToast("File saved", safe(currentEditorPath), "ok");
  } finally {
    updateEditorDirtyState();
  }
}

async function submitCreateNewEditorFile(rawPath) {
  const clean = safe(rawPath || "").trim();
  if (!clean) return;
  const res = await fetch("/api/files/write", {
    method: "POST",
    credentials: "same-origin",
    headers: apiHeaders(true),
    body: JSON.stringify({ path: clean, content: "" }),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    setBanner(ui["files-import-status"], safe(data.message || "Could not create file."), "error");
    showMagicToast("Create failed", safe(data.message || "Invalid path"), "error");
    return;
  }
  if (ui["files-inline-create"]) ui["files-inline-create"].hidden = true;
  if (ui["files-new-path-input"]) ui["files-new-path-input"].value = "";
  await loadFilesList();
  await openEditorFile(data.path || clean, true);
  void loadChanges(false);
  ui["editor-textarea"]?.focus();
  showMagicToast("Created file", safe(data.path || clean), "ok");
}

async function renameCurrentEditorFile(rawDest) {
  if (!currentEditorPath) return;
  const dest = safe(rawDest || "").trim();
  if (!dest || dest === currentEditorPath) {
    if (ui["editor-rename-bar"]) ui["editor-rename-bar"].hidden = true;
    return;
  }
  const fromPath = currentEditorPath;
  const res = await fetch("/api/files/rename", {
    method: "POST",
    credentials: "same-origin",
    headers: apiHeaders(true),
    body: JSON.stringify({ from: fromPath, to: dest }),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    showMagicToast("Rename failed", safe(data.message || "Could not rename file."), "error");
    return;
  }
  const toPath = String(data.to || dest);
  const existingTab = openEditorTabs.get(fromPath);
  if (existingTab) {
    openEditorTabs.delete(fromPath);
    openEditorTabs.set(toPath, existingTab);
  }
  if (ui["editor-rename-bar"]) ui["editor-rename-bar"].hidden = true;
  await loadFilesList();
  activateEditorTab(toPath);
  void loadChanges(false);
  showMagicToast("Moved file", `${safe(fromPath)} → ${safe(toPath)}`, "ok");
}

async function duplicateCurrentEditorFile() {
  if (!currentEditorPath || !ui["editor-textarea"]) return;
  const parts = currentEditorPath.split(".");
  const candidate =
    parts.length > 1
      ? `${parts.slice(0, -1).join(".")}.copy.${parts[parts.length - 1]}`
      : `${currentEditorPath}.copy`;
  const res = await fetch("/api/files/write", {
    method: "POST",
    credentials: "same-origin",
    headers: apiHeaders(true),
    body: JSON.stringify({ path: candidate, content: ui["editor-textarea"].value }),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    showMagicToast("Duplicate failed", safe(data.message || "Could not duplicate file."), "error");
    return;
  }
  await loadFilesList();
  await openEditorFile(data.path || candidate, true);
  void loadChanges(false);
  showMagicToast("Duplicated file", safe(data.path || candidate), "ok");
}

function requestDeleteCurrentEditorFile() {
  if (!currentEditorPath) return;
  if (ui["editor-delete-confirm"] && ui["editor-delete-label"]) {
    ui["editor-delete-label"].textContent = `Delete ${safe(currentEditorPath)}?`;
    ui["editor-delete-confirm"].hidden = false;
    if (ui["editor-rename-bar"]) ui["editor-rename-bar"].hidden = true;
    return;
  }
  void confirmDeleteCurrentEditorFile();
}

async function confirmDeleteCurrentEditorFile() {
  if (!currentEditorPath) return;
  const target = currentEditorPath;
  const res = await fetch("/api/files/delete", {
    method: "POST",
    credentials: "same-origin",
    headers: apiHeaders(true),
    body: JSON.stringify({ path: target }),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    showMagicToast("Delete failed", safe(data.message || "Could not delete file."), "error");
    return;
  }
  if (ui["editor-delete-confirm"]) ui["editor-delete-confirm"].hidden = true;
  openEditorTabs.delete(target);
  const nextTab = Array.from(openEditorTabs.keys()).pop() || null;
  if (nextTab) {
    activateEditorTab(nextTab);
  } else {
    currentEditorPath = null;
    currentEditorSavedContent = "";
    editorPreviewOpen = false;
    if (ui["ide-editor-path"]) ui["ide-editor-path"].textContent = "Select a file…";
    if (ui["editor-textarea"]) ui["editor-textarea"].value = "";
    updateEditorDirtyState();
    syncMarkdownPreview();
    updateEditorCursorStatus();
  }
  await loadFilesList();
  void loadChanges(false);
  showMagicToast("Deleted file", safe(target), "ok");
}

function runCurrentFileInSandbox() {
  if (!currentEditorPath) return;
  const p = currentEditorPath;
  let cmd = `head -n 40 ${p}`;
  if (p.endsWith(".py")) cmd = p.includes("test") ? `python3 -m pytest ${p}` : `python3 ${p}`;
  else if (p.endsWith(".js") || p.endsWith(".mjs")) cmd = `node ${p}`;
  else if (p.endsWith(".sh")) cmd = `sh ${p}`;
  if (ui["files-import-status"] && editorDirty) {
    void saveEditorFile();
  }
  if (currentView === "files") {
    setSplitView("sandbox");
  } else {
    switchView("sandbox");
  }
  void runSandboxCommand(cmd);
}

async function finishWorkspaceImportUi(res) {
  openEditorTabs.clear();
  currentEditorPath = null;
  currentEditorSavedContent = "";
  if (ui["ide-editor-path"]) ui["ide-editor-path"].textContent = "Select a file…";
  if (ui["editor-textarea"]) ui["editor-textarea"].value = "";
  renderEditorTabs();
  renderSyntaxHighlight("", "");
  if (ui["files-import-status"]) {
    ui["files-import-status"].textContent = `Loaded ${res.filesCount} files from ${safe(res.source)} into OPFS + /work.`;
  }
  await loadFilesList();
  void loadChanges(false);
}

async function importLocalFolderUi() {
  if (!window.RecodeBrowserOS?.isStandalone?.()) {
    if (ui["files-import-status"]) {
      ui["files-import-status"].textContent =
        "Running in Local Studio — use the workspace switcher in the header to open a local folder directly on disk.";
    }
    return;
  }
  if (ui["files-import-status"]) ui["files-import-status"].textContent = "Opening folder picker…";
  const res = await window.RecodeBrowserOS.importLocalFolder();
  if (res.ok) {
    await finishWorkspaceImportUi(res);
  } else if (ui["files-import-status"]) {
    ui["files-import-status"].textContent = safe(res.error || "Folder import failed.");
  }
}

async function importGithubRepoUi() {
  const repoSpec = safe(ui["import-gh-input"]?.value || "").trim();
  if (!repoSpec) return;
  if (!window.RecodeBrowserOS?.isStandalone?.()) {
    if (ui["files-import-status"]) {
      ui["files-import-status"].textContent =
        "GitHub browser import runs in Standalone Browser OS mode (?mode=web or GitHub Pages); locally, clone into your repo folder.";
    }
    return;
  }
  if (ui["import-gh-btn"]) ui["import-gh-btn"].disabled = true;
  if (ui["files-import-status"]) ui["files-import-status"].textContent = `Fetching ${safe(repoSpec)} from GitHub…`;
  try {
    const res = await window.RecodeBrowserOS.importGithubRepo(repoSpec);
    if (res.ok) {
      await finishWorkspaceImportUi(res);
    } else if (ui["files-import-status"]) {
      ui["files-import-status"].textContent = safe(res.error || "GitHub import failed.");
    }
  } finally {
    if (ui["import-gh-btn"]) ui["import-gh-btn"].disabled = false;
  }
}

async function importZipFileUi(file) {
  if (!file) return;
  if (!window.RecodeBrowserOS?.isStandalone?.()) {
    if (ui["files-import-status"]) {
      ui["files-import-status"].textContent =
        "ZIP browser import runs in Standalone Browser OS mode (?mode=web or GitHub Pages).";
    }
    return;
  }
  if (ui["files-import-status"]) ui["files-import-status"].textContent = `Extracting ${safe(file.name)}…`;
  const res = await window.RecodeBrowserOS.importZipFile(file);
  if (res.ok) {
    await finishWorkspaceImportUi(res);
  } else if (ui["files-import-status"]) {
    ui["files-import-status"].textContent = safe(res.error || "ZIP import failed.");
  }
}
