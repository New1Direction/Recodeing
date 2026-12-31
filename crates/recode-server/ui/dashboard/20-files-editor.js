
// ---------- Workspace File Explorer, Code Editor & Project Importers ----------
let workspaceFilesList = [];
/** The folder that the list, the tabs and what is typed in them are of. Null until the server has named it. */
let filesFolder = null;
/** What the server said when the list has not all files, or "". */
let workspaceFilesNote = "";
const openEditorTabs = new Map(); // path -> { saved: string, draft: string }
/** What was open in other folders, for the way back. */
const leftInFolder = new Map();
let currentEditorPath = null;
let currentEditorSavedContent = "";
let editorDirty = false;
let lastEditorLineCount = 0;
let editorHighlightRaf = 0;
/** The folders of the tree that are open, and how many lines of it are drawn at most. */
const openFolders = new Set();
const MOST_TREE_LINES = 1000;
let filesChangedOnly = false;
let filesExplorerMode = "tree";
let filesTreeHidden = false;
let lastClickedFolderPrefix = "";
let workspaceSearchTimer = 0;
let workspaceSearchCaseSensitive = false;
let editorWordWrap = false;
let editorPreviewOpen = false;
let findMatches = [];
let findActiveIdx = -1;

const LANG_META = {
  py: { badge: "py", name: "Python", tone: "py", comment: "# " },
  rs: { badge: "rs", name: "Rust", tone: "rs", comment: "// " },
  swift: { badge: "sw", name: "Swift", tone: "rs", comment: "// " },
  go: { badge: "go", name: "Go", tone: "py", comment: "// " },
  ts: { badge: "ts", name: "TypeScript", tone: "js", comment: "// " },
  tsx: { badge: "tsx", name: "TSX", tone: "js", comment: "// " },
  js: { badge: "js", name: "JavaScript", tone: "js", comment: "// " },
  mjs: { badge: "js", name: "JavaScript", tone: "js", comment: "// " },
  cjs: { badge: "js", name: "JavaScript", tone: "js", comment: "// " },
  jsx: { badge: "jsx", name: "JSX", tone: "js", comment: "// " },
  md: { badge: "md", name: "Markdown", tone: "md", comment: "<!-- " },
  markdown: { badge: "md", name: "Markdown", tone: "md", comment: "<!-- " },
  json: { badge: "json", name: "JSON", tone: "cfg", comment: "// " },
  toml: { badge: "toml", name: "TOML", tone: "cfg", comment: "# " },
  yaml: { badge: "yml", name: "YAML", tone: "cfg", comment: "# " },
  yml: { badge: "yml", name: "YAML", tone: "cfg", comment: "# " },
  html: { badge: "html", name: "HTML", tone: "web", comment: "<!-- " },
  css: { badge: "css", name: "CSS", tone: "web", comment: "/* " },
  scss: { badge: "css", name: "SCSS", tone: "web", comment: "// " },
  sh: { badge: "sh", name: "Shell", tone: "py", comment: "# " },
  sql: { badge: "sql", name: "SQL", tone: "cfg", comment: "-- " },
  c: { badge: "c", name: "C", tone: "py", comment: "// " },
  h: { badge: "h", name: "Header", tone: "py", comment: "// " },
  cpp: { badge: "cpp", name: "C++", tone: "py", comment: "// " },
};

function getFileLang(path) {
  const ext = String(path || "").split(".").pop()?.toLowerCase() || "";
  return LANG_META[ext] || {
    badge: (ext || "txt").slice(0, 4).toLowerCase(),
    name: ext ? ext.toUpperCase() : "Plain Text",
    tone: "txt",
    comment: "// ",
  };
}

function isMarkdownPath(path) {
  return /\.(?:md|markdown|mdx)$/i.test(String(path || ""));
}

// The colours of code. Nothing is parsed: words, texts, numbers and comments are told apart by how they look.
const CODE_WORDS = {
  "#": "and|as|assert|async|await|break|class|continue|def|done|elif|else|esac|except|export|false|False|fi|finally|for|from|if|import|in|is|lambda|local|None|not|or|pass|raise|return|then|true|True|try|while|with|yield",
  "//": "as|async|await|break|case|catch|class|const|continue|crate|else|enum|export|extends|false|finally|fn|for|from|func|function|if|impl|import|in|interface|let|loop|match|mod|mut|new|nil|None|null|of|pub|return|self|Self|static|struct|switch|this|throw|trait|true|try|type|undefined|use|var|where|while|yield",
};
const CODE_COMMENTS = {
  "#": /#[^\n]*/, "//": /\/\/[^\n]*|\/\*[\s\S]*?\*\//, "/*": /\/\*[\s\S]*?\*\//, "--": /--[^\n]*/, "<!--": /<!--[\s\S]*?-->/,
};
const CODE_IS_PROSE = /\.(?:md|markdown|mdx|txt|log|csv)$/i;
const CODE_HAS_TAGS = /\.(?:html?|xml|svg|vue|svelte|[cm]?jsx?|tsx)$/i;
const codeReaders = new Map();

/** What finds the next coloured piece in a file like `path`. The name of the group that matched is its colour. */
function codeReader(path) {
  const sign = getFileLang(path).comment.trim();
  const isRust = /\.rs$/i.test(path);
  const hasTags = CODE_HAS_TAGS.test(path);
  const kind = `${sign}${isRust}${hasTags}`;
  if (!codeReaders.has(kind)) {
    const texts = [/`(?:\\.|[^`\\])*`/, /"(?:\\.|[^"\\\n])*"/, /'(?:\\.|[^'\\\n])*'/];
    // 'a is a lifetime there, and not the beginning of a text.
    if (isRust) texts.splice(0, 3, /"(?:\\.|[^"\\])*"/, /'(?:\\[^']+|[^'\\])'/);
    if (sign === "#") texts.splice(0, 1, /"""[\s\S]*?"""/, /'''[\s\S]*?'''/);
    if (sign === "<!--") texts.splice(0, 3, /"[^"\n]*"/);
    const words = CODE_WORDS[sign];
    const groups = {
      com: [CODE_COMMENTS[sign]],
      ...(hasTags ? { tag: [/<\/?[A-Za-z][\w-]*\b[^>\n]*>/] } : {}),
      str: texts,
      ...(words ? { kw: [new RegExp(`\\b(?:${words})\\b`)], num: [/\b\d+(?:\.\d+)?\b/], fn: [/\b[A-Za-z_]\w*(?=\s*\()/] } : {}),
    };
    const all = Object.entries(groups).map(([name, ways]) => `(?<${name}>${ways.map((way) => way.source).join("|")})`);
    codeReaders.set(kind, new RegExp(all.join("|"), "g"));
  }
  return codeReaders.get(kind);
}

/** `text` in pieces, each with the class of its colour, or "" for the colour of text. */
function codeParts(text, path) {
  if (CODE_IS_PROSE.test(path)) return [["", text]];
  const parts = [];
  let at = 0;
  for (const found of text.matchAll(codeReader(path))) {
    if (found.index > at) parts.push(["", text.slice(at, found.index)]);
    const color = Object.keys(found.groups).find((name) => found.groups[name] !== undefined);
    parts.push([`tok-${color}`, found[0]]);
    at = found.index + found[0].length;
  }
  if (at < text.length) parts.push(["", text.slice(at)]);
  return parts;
}

function formatBytes(n) {
  const bytes = Number(n || 0);
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function renderSyntaxHighlight(text, path) {
  if (editorHighlightRaf) {
    window.cancelAnimationFrame(editorHighlightRaf);
    editorHighlightRaf = 0;
  }
  const pre = ui["editor-highlight"];
  if (!pre) return;
  const src = String(text || "");
  if (!src) {
    pre.replaceChildren();
    return;
  }
  if (src.length > 120000) {
    pre.textContent = src.endsWith("\n") ? `${src} ` : src;
    return;
  }
  const frag = document.createDocumentFragment();
  for (const [color, piece] of codeParts(src, String(path || ""))) {
    const part = color ? document.createElement("span") : document.createTextNode(piece);
    if (color) {
      part.className = color;
      part.textContent = piece;
    }
    frag.append(part);
  }
  if (src.endsWith("\n")) {
    frag.append(document.createTextNode(" "));
  }
  pre.replaceChildren(frag);
}

function scheduleEditorHighlight() {
  if (editorHighlightRaf) return;
  editorHighlightRaf = window.requestAnimationFrame(() => {
    editorHighlightRaf = 0;
    const ta = ui["editor-textarea"];
    if (ta) renderSyntaxHighlight(ta.value, currentEditorPath);
  });
}

function updateEditorCursorStatus() {
  const ta = ui["editor-textarea"];
  if (!ta) return;
  const val = ta.value || "";
  const s = typeof ta.selectionStart === "number" ? ta.selectionStart : 0;
  const e = typeof ta.selectionEnd === "number" ? ta.selectionEnd : s;
  const before = val.slice(0, s);
  const lines = before.split("\n");
  const ln = lines.length;
  const col = lines[lines.length - 1].length + 1;
  if (ui["editor-cursor-pos"]) {
    ui["editor-cursor-pos"].textContent = `Ln ${ln}, Col ${col}`;
  }
  if (ui["editor-selection-info"]) {
    if (e > s) {
      const sel = val.slice(s, e);
      const selLines = sel.split("\n").length;
      ui["editor-selection-info"].textContent =
        selLines > 1 ? `(${selLines} lines · ${sel.length} chars selected)` : `(${sel.length} chars selected)`;
    } else {
      ui["editor-selection-info"].textContent = "";
    }
  }
  if (ui["editor-lang-pill"]) {
    ui["editor-lang-pill"].textContent = currentEditorPath ? getFileLang(currentEditorPath).name : "Plain Text";
  }
}

function syncMarkdownPreview() {
  const preview = ui["editor-md-preview"];
  const wrap = ui["editor-wrap"];
  const btn = ui["editor-preview-btn"];
  const isMd = Boolean(currentEditorPath && isMarkdownPath(currentEditorPath));
  if (!isMd) editorPreviewOpen = false;
  if (btn) {
    btn.hidden = !isMd;
    btn.classList.toggle("active", editorPreviewOpen);
    btn.textContent = editorPreviewOpen ? "Edit" : "Preview";
  }
  if (wrap) wrap.classList.toggle("is-preview", editorPreviewOpen);
  if (preview) {
    preview.hidden = !editorPreviewOpen;
    if (editorPreviewOpen && ui["editor-textarea"]) {
      preview.replaceChildren(renderMarkdown(ui["editor-textarea"].value || ""));
    }
  }
}

function renderEditorTabs() {
  const bar = ui["editor-tabs"];
  if (!bar) return;
  bar.replaceChildren();
  for (const [path, info] of openEditorTabs.entries()) {
    const tab = document.createElement("div");
    tab.className = `editor-tab${path === currentEditorPath ? " active" : ""}`;
    tab.setAttribute("role", "tab");
    tab.setAttribute("aria-selected", path === currentEditorPath ? "true" : "false");
    tab.title = safe(path);

    const lang = getFileLang(path);
    const badge = document.createElement("span");
    badge.className = `files-ext-tag tone-${lang.tone}`;
    badge.textContent = lang.badge;
    tab.append(badge);

    const label = document.createElement("span");
    label.className = "editor-tab-name";
    label.textContent = safe(path.split("/").pop() || path);
    tab.append(label);

    if (info.draft !== info.saved) {
      const dot = document.createElement("span");
      dot.className = "editor-tab-dirty";
      dot.setAttribute("aria-label", "Unsaved");
      tab.append(dot);
    }

    const closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "editor-tab-close";
    closeBtn.setAttribute("aria-label", `Close ${safe(path)}`);
    closeBtn.textContent = "×";
    closeBtn.addEventListener("click", (ev) => {
      ev.stopPropagation();
      closeEditorTab(path);
    });
    tab.append(closeBtn);
    tab.addEventListener("click", () => activateEditorTab(path));
    bar.append(tab);
  }
}

function hideInlineEditorBars() {
  if (ui["editor-rename-bar"]) ui["editor-rename-bar"].hidden = true;
  if (ui["editor-delete-confirm"]) ui["editor-delete-confirm"].hidden = true;
}

function activateEditorTab(path) {
  const info = openEditorTabs.get(path);
  if (!info) return;
  currentEditorPath = path;
  currentEditorSavedContent = info.saved;
  const parts = path.split("/");
  parts.slice(0, -1).forEach((_, at) => openFolders.add(parts.slice(0, at + 1).join("/")));
  lastClickedFolderPrefix = parts.length > 1 ? `${parts.slice(0, -1).join("/")}/` : "";
  hideInlineEditorBars();
  if (ui["ide-editor-path"]) ui["ide-editor-path"].textContent = safe(path);
  if (ui["editor-textarea"]) {
    ui["editor-textarea"].value = info.draft;
    ui["editor-textarea"].scrollTop = 0;
    ui["editor-textarea"].scrollLeft = 0;
  }
  renderFilesTree();
  updateEditorDirtyState();
  syncMarkdownPreview();
  updateEditorCursorStatus();
  if (ui["editor-find-bar"] && !ui["editor-find-bar"].hidden) updateFindMatches(false);
}

function closeEditorTab(path) {
  openEditorTabs.delete(path);
  if (currentEditorPath !== path) {
    renderEditorTabs();
    return;
  }
  const next = Array.from(openEditorTabs.keys()).pop() || null;
  if (next) {
    activateEditorTab(next);
    return;
  }
  emptyEditor();
}

/** No file is open in the editor. */
function emptyEditor() {
  openEditorTabs.clear();
  currentEditorPath = null;
  currentEditorSavedContent = "";
  editorPreviewOpen = false;
  hideInlineEditorBars();
  if (ui["ide-editor-path"]) ui["ide-editor-path"].textContent = "Select a file…";
  if (ui["editor-textarea"]) ui["editor-textarea"].value = "";
  renderFilesTree();
  updateEditorDirtyState();
  syncMarkdownPreview();
  updateEditorCursorStatus();
}

function updateEditorDirtyState(fromInput = false) {
  const ta = ui["editor-textarea"];
  if (!ta) return;
  if (currentEditorPath && openEditorTabs.has(currentEditorPath)) {
    const tab = openEditorTabs.get(currentEditorPath);
    tab.draft = ta.value;
    currentEditorSavedContent = tab.saved;
  }
  const prevDirty = editorDirty;
  const hasFile = Boolean(currentEditorPath);
  editorDirty = Boolean(currentEditorPath && ta.value !== currentEditorSavedContent);
  if (ui["editor-dirty-pill"]) ui["editor-dirty-pill"].hidden = !editorDirty;
  if (ui["editor-save-btn"]) {
    ui["editor-save-btn"].hidden = !editorDirty;
    ui["editor-save-btn"].disabled = !hasFile || !editorDirty;
  }
  if (ui["editor-discard-btn"]) ui["editor-discard-btn"].hidden = !editorDirty;
  if (ui["editor-ask-btn"]) {
    ui["editor-ask-btn"].hidden = !hasFile;
    ui["editor-ask-btn"].disabled = !hasFile;
  }
  const menuIds = ["editor-copy-path-btn", "editor-rename-btn", "editor-find-btn", "editor-run-btn", "editor-duplicate-btn", "editor-delete-btn"];
  for (const id of menuIds) if (ui[id]) ui[id].disabled = !hasFile;
  for (const id of ["editor-browser-sep", "files-import-toggle", "files-export-btn"]) {
    if (ui[id]) ui[id].hidden = !standaloneBrowserOs;
  }
  updateEditorGutter();
  updateEditorCursorStatus();
  if (editorPreviewOpen) syncMarkdownPreview();
  if (fromInput) scheduleEditorHighlight();
  else renderSyntaxHighlight(ta.value, currentEditorPath);
  if (!fromInput || editorDirty !== prevDirty) renderEditorTabs();
}

function updateEditorGutter() {
  const ta = ui["editor-textarea"];
  const gutter = ui["editor-gutter"];
  if (!ta || !gutter) return;
  const val = ta.value || "";
  const lines = Math.max(1, val.split("\n").length);
  if (lines !== lastEditorLineCount) {
    lastEditorLineCount = lines;
    const nums = [];
    for (let i = 1; i <= Math.min(lines, 4000); i++) nums.push(String(i));
    gutter.textContent = nums.join("\n");
  }
  if (ui["editor-meta"]) {
    ui["editor-meta"].textContent = currentEditorPath ? `${lines} lines · ${formatBytes(val.length)}` : "";
  }
}

function buildChangedFilesMap() {
  const map = new Map();
  const changed = Array.isArray(changesState?.files) ? changesState.files : [];
  for (const item of changed) {
    if (!item || typeof item.path !== "string") continue;
    const st = item.untracked ? "U" : String(item.status || "M").trim().slice(0, 2) || "M";
    map.set(item.path, st);
  }
  return map;
}

function renderFilesTree() {
  const list = ui["files-tree"];
  if (!list) return;
  const q = safe(ui["files-filter"]?.value || "").trim().toLowerCase();
  const changedMap = buildChangedFilesMap();

  const filtered = workspaceFilesList.filter((f) => {
    const p = String(f.path || "");
    if (filesChangedOnly && !changedMap.has(p)) return false;
    if (q && !p.toLowerCase().includes(q)) return false;
    return true;
  });

  if (ui["files-changed-only-btn"]) {
    ui["files-changed-only-btn"].classList.toggle("active", filesChangedOnly);
    const chCount = changedMap.size;
    ui["files-changed-only-btn"].textContent = chCount > 0 ? `Changed ${chCount}` : "Changed";
  }

  list.replaceChildren();
  if (workspaceFilesNote) {
    const note = document.createElement("li");
    note.className = "saved-takes-empty";
    note.textContent = workspaceFilesNote;
    list.append(note);
  }
  if (filtered.length === 0) {
    const li = document.createElement("li");
    li.className = "saved-takes-empty";
    li.textContent =
      workspaceFilesList.length === 0
        ? "No files here yet."
        : filesChangedOnly
          ? "No changed files."
          : "No file with this name.";
    list.append(li);
    return;
  }

  const root = { dirs: new Map(), files: [] };
  for (const f of filtered) {
    const parts = String(f.path || "").split("/").filter(Boolean);
    if (parts.length === 0) continue;
    let node = root;
    for (let i = 0; i < parts.length - 1; i++) {
      const seg = parts[i];
      if (!node.dirs.has(seg)) {
        node.dirs.set(seg, {
          name: seg,
          fullPath: parts.slice(0, i + 1).join("/"),
          dirs: new Map(),
          files: [],
        });
      }
      node = node.dirs.get(seg);
    }
    node.files.push(f);
  }

  const expandAll = Boolean(q || filesChangedOnly);

  const countFilesInDir = (dirNode) => {
    let total = dirNode.files.length;
    for (const child of dirNode.dirs.values()) total += countFilesInDir(child);
    return total;
  };

  const renderDir = (dirNode, depth) => {
    const dirNames = Array.from(dirNode.dirs.keys()).sort((a, b) => a.localeCompare(b));
    for (const name of dirNames) {
      if (list.children.length >= MOST_TREE_LINES) return;
      const sub = dirNode.dirs.get(name);
      const isCollapsed = !expandAll && !openFolders.has(sub.fullPath);
      const depthClass = `files-depth-${Math.min(depth, 5)}`;
      const li = document.createElement("li");
      li.className = "files-dir-li";
      const row = document.createElement("div");
      row.className = `files-folder-row ${depthClass}`;
      const toggleBtn = document.createElement("button");
      toggleBtn.type = "button";
      toggleBtn.className = "files-folder-btn";
      toggleBtn.setAttribute("aria-expanded", isCollapsed ? "false" : "true");
      toggleBtn.title = `${safe(sub.fullPath)} (${countFilesInDir(sub)} files)`;
      const chev = document.createElement("span");
      chev.className = "files-folder-chevron mono";
      chev.textContent = isCollapsed ? "▸" : "▾";
      const fname = document.createElement("span");
      fname.className = "files-tree-name";
      fname.textContent = safe(sub.name);
      toggleBtn.append(chev, fname);
      toggleBtn.addEventListener("click", () => {
        if (!openFolders.delete(sub.fullPath)) openFolders.add(sub.fullPath);
        lastClickedFolderPrefix = `${sub.fullPath}/`;
        renderFilesTree();
      });
      const quickAdd = document.createElement("button");
      quickAdd.type = "button";
      quickAdd.className = "files-folder-add";
      quickAdd.textContent = "+";
      quickAdd.title = `New file inside ${safe(sub.fullPath)}/`;
      quickAdd.setAttribute("aria-label", `New file inside ${safe(sub.fullPath)}`);
      quickAdd.addEventListener("click", (ev) => {
        ev.stopPropagation();
        openInlineCreateFile(`${sub.fullPath}/`);
      });
      row.append(toggleBtn, quickAdd);
      li.append(row);
      list.append(li);
      if (!isCollapsed) renderDir(sub, depth + 1);
    }

    const sortedFiles = dirNode.files.slice().sort((a, b) => String(a.path || "").localeCompare(String(b.path || "")));
    for (const f of sortedFiles) {
      if (list.children.length >= MOST_TREE_LINES) return;
      const li = document.createElement("li");
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = `files-tree-item files-depth-${Math.min(depth, 5)}${f.path === currentEditorPath ? " active" : ""}`;
      btn.title = `${safe(f.path)} · ${formatBytes(f.size)}`;
      const left = document.createElement("span");
      left.className = "files-tree-left";
      const lang = getFileLang(f.path);
      const langBadge = document.createElement("span");
      langBadge.className = `files-ext-tag tone-${lang.tone}`;
      langBadge.textContent = lang.badge;
      const nameSpan = document.createElement("span");
      nameSpan.className = "files-tree-name";
      nameSpan.textContent = safe(String(f.path || "").split("/").pop() || f.path);
      left.append(langBadge, nameSpan);
      const right = document.createElement("span");
      right.className = "files-tree-right";
      const gitStatus = changedMap.get(f.path);
      if (gitStatus) {
        const gp = document.createElement("span");
        gp.className = `files-git-pill status-${gitStatus.toLowerCase().replace(/[^a-z]/g, "m")}`;
        gp.textContent = gitStatus;
        right.append(gp);
      }
      btn.append(left, right);
      btn.addEventListener("click", () => void openEditorFile(f.path));
      li.append(btn);
      list.append(li);
    }
  };

  renderDir(root, 0);
  if (list.children.length < MOST_TREE_LINES) return;
  const more = document.createElement("li");
  more.className = "saved-takes-empty";
  more.textContent = "There is more. Type a part of the name above to find it.";
  list.append(more);
}

function openInlineCreateFile(prefix = lastClickedFolderPrefix) {
  switchFilesMode("tree");
  if (!ui["files-inline-create"] || !ui["files-new-path-input"]) return;
  ui["files-inline-create"].hidden = false;
  ui["files-new-path-input"].value = prefix || "";
  ui["files-new-path-input"].focus();
  const len = ui["files-new-path-input"].value.length;
  ui["files-new-path-input"].setSelectionRange(len, len);
}

function switchFilesMode(mode) {
  filesExplorerMode = mode === "search" || mode === "graph" ? mode : "tree";
  const isSearch = filesExplorerMode === "search";
  const isGraph = filesExplorerMode === "graph";
  const isTree = filesExplorerMode === "tree";
  for (const [id, on] of [
    ["files-mode-tree", isTree],
    ["files-mode-search", isSearch],
    ["files-mode-graph", isGraph],
  ]) {
    if (!ui[id]) continue;
    ui[id].classList.toggle("active", on);
    ui[id].setAttribute("aria-selected", on ? "true" : "false");
  }
  if (ui["files-tree-panel"]) ui["files-tree-panel"].hidden = !isTree;
  if (ui["files-search-panel"]) ui["files-search-panel"].hidden = !isSearch;
  if (ui["files-graph-panel"]) ui["files-graph-panel"].hidden = !isGraph;
  if (isSearch) {
    ui["files-search-input"]?.focus();
  }
  if (isGraph) {
    void loadCodeGraph(false);
  }
}
