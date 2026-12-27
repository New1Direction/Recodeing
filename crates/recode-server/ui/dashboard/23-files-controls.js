
ui["files-refresh-btn"]?.addEventListener("click", () => void loadFilesList());
ui["files-new-btn"]?.addEventListener("click", () => openInlineCreateFile());
ui["files-new-cancel-btn"]?.addEventListener("click", () => {
  if (ui["files-inline-create"]) ui["files-inline-create"].hidden = true;
});
ui["files-inline-create"]?.addEventListener("submit", (ev) => {
  ev.preventDefault();
  void submitCreateNewEditorFile(ui["files-new-path-input"]?.value || "");
});
ui["files-new-path-input"]?.addEventListener("keydown", (ev) => {
  if (ev.key === "Escape" && ui["files-inline-create"]) {
    ui["files-inline-create"].hidden = true;
  }
});
ui["files-tree-toggle"]?.addEventListener("click", () => {
  filesTreeHidden = !filesTreeHidden;
  ui["files-ide-grid"]?.classList.toggle("tree-collapsed", filesTreeHidden);
  if (ui["files-tree-pane"]) ui["files-tree-pane"].hidden = filesTreeHidden;
  if (ui["files-tree-toggle"]) {
    ui["files-tree-toggle"].setAttribute("aria-pressed", filesTreeHidden ? "true" : "false");
    ui["files-tree-toggle"].title = filesTreeHidden ? "Show file explorer" : "Hide file explorer";
  }
});
ui["files-mode-tree"]?.addEventListener("click", () => switchFilesMode("tree"));
ui["files-mode-search"]?.addEventListener("click", () => switchFilesMode("search"));
ui["files-mode-graph"]?.addEventListener("click", () => switchFilesMode("graph"));
ui["files-changed-only-btn"]?.addEventListener("click", () => {
  filesChangedOnly = !filesChangedOnly;
  renderFilesTree();
});
ui["files-collapse-all-btn"]?.addEventListener("click", () => {
  const dirs = new Set();
  for (const f of workspaceFilesList) {
    const parts = String(f.path || "").split("/").filter(Boolean);
    for (let i = 0; i < parts.length - 1; i++) {
      dirs.add(parts.slice(0, i + 1).join("/"));
    }
  }
  const anyExpanded = Array.from(dirs).some((d) => !collapsedFolders.has(d));
  collapsedFolders.clear();
  if (anyExpanded) {
    for (const d of dirs) collapsedFolders.add(d);
  }
  if (ui["files-collapse-all-btn"]) {
    ui["files-collapse-all-btn"].title = anyExpanded ? "Expand all folders" : "Collapse all folders";
  }
  renderFilesTree();
});
ui["files-search-input"]?.addEventListener("input", () => {
  window.clearTimeout(workspaceSearchTimer);
  workspaceSearchTimer = window.setTimeout(() => void runWorkspaceSearch(), 220);
});
ui["files-search-case-btn"]?.addEventListener("click", () => {
  workspaceSearchCaseSensitive = !workspaceSearchCaseSensitive;
  ui["files-search-case-btn"].classList.toggle("active", workspaceSearchCaseSensitive);
  ui["files-search-case-btn"].setAttribute("aria-pressed", workspaceSearchCaseSensitive ? "true" : "false");
  void runWorkspaceSearch();
});
ui["files-export-btn"]?.addEventListener("click", () => void exportBrowserZipUi());
ui["files-import-toggle"]?.addEventListener("click", () => {
  if (!ui["files-import-bar"]) return;
  ui["files-import-bar"].hidden = !ui["files-import-bar"].hidden;
  if (!ui["files-import-bar"].hidden) ui["import-gh-input"]?.focus();
});
ui["import-folder-btn"]?.addEventListener("click", () => void importLocalFolderUi());
ui["import-zip-btn"]?.addEventListener("click", () => ui["import-zip-input"]?.click());
ui["import-zip-input"]?.addEventListener("change", (ev) => {
  const file = ev.target?.files?.[0];
  if (file) void importZipFileUi(file);
  if (ui["import-zip-input"]) ui["import-zip-input"].value = "";
});
ui["import-gh-btn"]?.addEventListener("click", () => void importGithubRepoUi());
ui["import-gh-input"]?.addEventListener("keydown", (ev) => {
  if (ev.key === "Enter") {
    ev.preventDefault();
    void importGithubRepoUi();
  }
});
ui["files-filter"]?.addEventListener("input", () => renderFilesTree());
ui["editor-save-btn"]?.addEventListener("click", () => void saveEditorFile());
ui["editor-discard-btn"]?.addEventListener("click", () => {
  if (!currentEditorPath || !ui["editor-textarea"]) return;
  ui["editor-textarea"].value = currentEditorSavedContent;
  updateEditorDirtyState();
  showMagicToast("Reverted edits", safe(currentEditorPath), "ok");
});
const copyActiveEditorPath = async () => {
  if (!currentEditorPath) return;
  try {
    await navigator.clipboard?.writeText(currentEditorPath);
  } catch {}
  showMagicToast("Copied path", safe(currentEditorPath), "ok");
};
ui["editor-copy-path-btn"]?.addEventListener("click", () => void copyActiveEditorPath());
ui["ide-editor-path"]?.addEventListener("click", () => void copyActiveEditorPath());
ui["editor-more-btn"]?.addEventListener("click", (ev) => {
  ev.stopPropagation();
  const menu = ui["editor-more-menu"];
  if (!menu) return;
  const open = menu.hidden;
  if (open) closeTransientPopovers("editor-more-menu");
  menu.hidden = !open;
  ui["editor-more-btn"].setAttribute("aria-expanded", String(open));
});
ui["editor-more-menu"]?.addEventListener("click", (ev) => {
  if (ev.target.closest?.(".editor-menu-item:not(:disabled)")) closeEditorMoreMenu();
});
ui["editor-rename-btn"]?.addEventListener("click", () => {
  if (!currentEditorPath || !ui["editor-rename-bar"] || !ui["editor-rename-input"]) return;
  if (ui["editor-delete-confirm"]) ui["editor-delete-confirm"].hidden = true;
  ui["editor-rename-bar"].hidden = false;
  ui["editor-rename-input"].value = currentEditorPath;
  ui["editor-rename-input"].focus();
  ui["editor-rename-input"].select();
});
ui["editor-rename-cancel-btn"]?.addEventListener("click", () => {
  if (ui["editor-rename-bar"]) ui["editor-rename-bar"].hidden = true;
});
ui["editor-rename-bar"]?.addEventListener("submit", (ev) => {
  ev.preventDefault();
  void renameCurrentEditorFile(ui["editor-rename-input"]?.value || "");
});
ui["editor-duplicate-btn"]?.addEventListener("click", () => void duplicateCurrentEditorFile());
ui["editor-find-btn"]?.addEventListener("click", () => openInFileFindBar());
ui["editor-find-close-btn"]?.addEventListener("click", () => {
  if (ui["editor-find-bar"]) ui["editor-find-bar"].hidden = true;
  ui["editor-textarea"]?.focus();
});
ui["editor-find-input"]?.addEventListener("input", () => updateFindMatches(true));
ui["editor-find-input"]?.addEventListener("keydown", (ev) => {
  if (ev.key === "Enter") {
    ev.preventDefault();
    selectFindMatch(findActiveIdx + (ev.shiftKey ? -1 : 1));
  } else if (ev.key === "Escape") {
    ev.preventDefault();
    if (ui["editor-find-bar"]) ui["editor-find-bar"].hidden = true;
    ui["editor-textarea"]?.focus();
  }
});
ui["editor-find-next-btn"]?.addEventListener("click", () => selectFindMatch(findActiveIdx + 1));
ui["editor-find-prev-btn"]?.addEventListener("click", () => selectFindMatch(findActiveIdx - 1));
ui["editor-replace-btn"]?.addEventListener("click", () => replaceCurrentFindMatch(false));
ui["editor-replace-all-btn"]?.addEventListener("click", () => replaceCurrentFindMatch(true));
ui["editor-preview-btn"]?.addEventListener("click", () => {
  editorPreviewOpen = !editorPreviewOpen;
  syncMarkdownPreview();
});
ui["editor-wrap-btn"]?.addEventListener("click", () => {
  editorWordWrap = !editorWordWrap;
  ui["editor-wrap"]?.classList.toggle("is-wrapped", editorWordWrap);
  if (ui["editor-wrap-btn"]) {
    ui["editor-wrap-btn"].classList.toggle("active", editorWordWrap);
    ui["editor-wrap-btn"].setAttribute("aria-pressed", editorWordWrap ? "true" : "false");
  }
});
ui["editor-ask-btn"]?.addEventListener("click", () => sendEditorSelectionToChat());
ui["editor-run-btn"]?.addEventListener("click", () => runCurrentFileInSandbox());
ui["editor-delete-btn"]?.addEventListener("click", () => requestDeleteCurrentEditorFile());
ui["editor-delete-yes-btn"]?.addEventListener("click", () => void confirmDeleteCurrentEditorFile());
ui["editor-delete-no-btn"]?.addEventListener("click", () => {
  if (ui["editor-delete-confirm"]) ui["editor-delete-confirm"].hidden = true;
});

function sendEditorSelectionToChat() {
  const ta = ui["editor-textarea"];
  if (!currentEditorPath || !ta) return;
  const val = ta.value || "";
  const s = typeof ta.selectionStart === "number" ? ta.selectionStart : 0;
  const e = typeof ta.selectionEnd === "number" ? ta.selectionEnd : s;
  const hasSel = e > s;
  const startLine = val.slice(0, s).split("\n").length;
  const snippet = hasSel
    ? val.slice(s, e)
    : val.split("\n").slice(0, 40).join("\n");
  const endLine = startLine + Math.max(0, snippet.split("\n").length - 1);
  const ext = String(currentEditorPath.split(".").pop() || "").toLowerCase();
  const block = `Inspect @${currentEditorPath} (L${startLine}-${endLine}):\n\`\`\`${ext}\n${snippet.slice(0, 2400)}\n\`\`\`\n`;
  if (layoutState.splitView !== "session" && currentView !== "session") {
    switchView("session");
  }
  if (ui.prompt) {
    const prev = ui.prompt.value.trim();
    ui.prompt.value = prev ? `${prev}\n\n${block}` : block;
    ui.prompt.focus();
  }
  showMagicToast("Sent to Chat", `${safe(currentEditorPath)}:L${startLine}-${endLine}`, "ok");
}

ui["editor-textarea"]?.addEventListener("input", () => updateEditorDirtyState(true));
ui["editor-textarea"]?.addEventListener("click", () => updateEditorCursorStatus());
ui["editor-textarea"]?.addEventListener("keyup", () => updateEditorCursorStatus());
ui["editor-textarea"]?.addEventListener("select", () => updateEditorCursorStatus());
ui["editor-textarea"]?.addEventListener("scroll", () => {
  const ta = ui["editor-textarea"];
  if (!ta) return;
  if (ui["editor-gutter"]) ui["editor-gutter"].scrollTop = ta.scrollTop;
  if (ui["editor-highlight"]) {
    ui["editor-highlight"].scrollTop = ta.scrollTop;
    ui["editor-highlight"].scrollLeft = ta.scrollLeft;
  }
});
ui["editor-textarea"]?.addEventListener("keydown", (ev) => {
  const ta = ui["editor-textarea"];
  if (!ta) return;
  if ((ev.metaKey || ev.ctrlKey) && ev.key.toLowerCase() === "s") {
    ev.preventDefault();
    void saveEditorFile();
    return;
  }
  if ((ev.metaKey || ev.ctrlKey) && ev.key.toLowerCase() === "f") {
    ev.preventDefault();
    openInFileFindBar();
    return;
  }
  if ((ev.metaKey || ev.ctrlKey) && ev.key.toLowerCase() === "l") {
    ev.preventDefault();
    sendEditorSelectionToChat();
    return;
  }
  if ((ev.metaKey || ev.ctrlKey) && ev.key === "/") {
    ev.preventDefault();
    const val = ta.value || "";
    const start = ta.selectionStart;
    const end = ta.selectionEnd;
    const lineStart = val.lastIndexOf("\n", Math.max(0, start - 1)) + 1;
    const nextNl = val.indexOf("\n", end);
    const blockEnd = nextNl === -1 ? val.length : nextNl;
    const block = val.slice(lineStart, blockEnd);
    const prefix = getFileLang(currentEditorPath).comment;
    const trimmedPref = prefix.trim();
    const lines = block.split("\n");
    const allCommented = lines.every((l) => !l.trim() || l.trimStart().startsWith(trimmedPref));
    const updated = lines
      .map((l) => {
        if (!l.trim()) return l;
        if (allCommented) {
          return l.replace(new RegExp(`^(\\s*)${trimmedPref.replace(/[.*+?^${}()|[\\]\\\\]/g, "\\\\$&")}\\s?`), "$1");
        }
        return l.replace(/^(\s*)/, `$1${prefix}`);
      })
      .join("\n");
    ta.setRangeText(updated, lineStart, blockEnd, "select");
    updateEditorDirtyState(true);
    return;
  }
  if (ev.key === "Tab") {
    ev.preventDefault();
    const val = ta.value || "";
    const start = ta.selectionStart;
    const end = ta.selectionEnd;
    const sel = val.slice(start, end);
    if (sel.includes("\n") || ev.shiftKey) {
      const lineStart = val.lastIndexOf("\n", Math.max(0, start - 1)) + 1;
      const nextNl = val.indexOf("\n", end);
      const blockEnd = nextNl === -1 ? val.length : nextNl;
      const lines = val.slice(lineStart, blockEnd).split("\n");
      const out = lines
        .map((l) => (ev.shiftKey ? l.replace(/^ {1,2}/, "") : `  ${l}`))
        .join("\n");
      ta.setRangeText(out, lineStart, blockEnd, "select");
      updateEditorDirtyState(true);
    } else {
      ta.setRangeText("  ", start, end, "end");
      updateEditorDirtyState(true);
    }
    return;
  }
  if (ev.key === "Enter") {
    const val = ta.value || "";
    const start = ta.selectionStart;
    const end = ta.selectionEnd;
    if (start === end) {
      const lineStart = val.lastIndexOf("\n", Math.max(0, start - 1)) + 1;
      const lineBefore = val.slice(lineStart, start);
      const indentMatch = lineBefore.match(/^[ \t]*/);
      let indent = indentMatch ? indentMatch[0] : "";
      const trimmedEnd = lineBefore.trimEnd();
      if (trimmedEnd.endsWith("{") || trimmedEnd.endsWith(":") || trimmedEnd.endsWith("(")) {
        indent += "  ";
      }
      if (indent) {
        ev.preventDefault();
        ta.setRangeText(`\n${indent}`, start, end, "end");
        updateEditorDirtyState(true);
      }
    }
  }
});

ui["files-view"]?.addEventListener("dragover", (ev) => {
  ev.preventDefault();
});
ui["files-view"]?.addEventListener("drop", async (ev) => {
  const file = ev.dataTransfer?.files?.[0];
  if (!file) return;
  ev.preventDefault();
  if (file.name.toLowerCase().endsWith(".zip")) {
    if (ui["files-import-bar"]) ui["files-import-bar"].hidden = false;
    void importZipFileUi(file);
    return;
  }
  if (file.size > 256 * 1024) {
    showMagicToast("File too large", `${safe(file.name)} exceeds 256 KB limit.`, "error");
    return;
  }
  try {
    const content = await file.text();
    const targetPath = `${lastClickedFolderPrefix || ""}${file.name}`;
    const res = await fetch("/api/files/write", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ path: targetPath, content }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      showMagicToast("Drop failed", safe(data.message || "Could not import file."), "error");
      return;
    }
    await loadFilesList();
    await openEditorFile(data.path || targetPath, true);
    void loadChanges(false);
    showMagicToast("Imported file", safe(data.path || targetPath), "ok");
  } catch {
    showMagicToast("Drop failed", "Could not read dropped text file.", "error");
  }
});

// --- Amp-Parity Features: Effort Dial, Librarian, Thread Fork/Export, Toolbox & Diff Review ---
