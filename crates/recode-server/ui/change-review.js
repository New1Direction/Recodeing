"use strict";
// Helps a person review changes.
// - orderChangedFiles: puts the files that explain a change first (code, then tests, docs,
//   settings, pictures and papers, and generated or lock files last), largest change first
//   within each group.
// - parseProposedCall / proposedChanges: turn the exact tool call in an approval request into
//   a list of files with the lines that would be removed and added.
// - permissionAnswers: which answers an approval request may offer.
// - renderProposedChanges: draws that list. Every piece of text goes in through textContent.

const GROUPS = Object.freeze({
  code: { id: "code", rank: 0, label: "Code" },
  tests: { id: "tests", rank: 1, label: "Tests" },
  docs: { id: "docs", rank: 2, label: "Docs" },
  config: { id: "config", rank: 3, label: "Settings and build files" },
  other: { id: "other", rank: 4, label: "Other files" },
  generated: { id: "generated", rank: 5, label: "Generated and lock files" },
});

const LOCK_FILES = new Set([
  "cargo.lock",
  "package-lock.json",
  "npm-shrinkwrap.json",
  "yarn.lock",
  "pnpm-lock.yaml",
  "bun.lock",
  "bun.lockb",
  "poetry.lock",
  "uv.lock",
  "pipfile.lock",
  "gemfile.lock",
  "composer.lock",
  "go.sum",
  "flake.lock",
  "podfile.lock",
  "package.resolved",
]);
const GENERATED_DIR =
  /(^|\/)(dist|build|out|target|node_modules|__pycache__|\.next|\.nuxt|coverage|vendor|\.venv|venv|\.gradle|deriveddata)\//;
const GENERATED_FILE =
  /(\.min\.(js|css)|\.map|\.pyc|\.pyo|\.class|\.o|\.a|\.so|\.dylib|\.dll|\.exe|\.wasm|\.snap|\.generated\.[a-z0-9]+|_pb2\.py|\.pb\.go|\.ds_store)$/;
const TEST_DIR = /(^|\/)(tests?|__tests__|__mocks__|specs?|testdata|fixtures|e2e)\//;
const TEST_FILE = /([._-](test|spec)s?\.[a-z0-9]+|_test\.(go|rs|py|rb|exs?)|^test_[^/]*\.py)$/;
const DOC_FILE = /\.(md|mdx|markdown|rst|adoc|txt)$/;
const DOC_NAMES = new Set(["license", "licence", "copying", "notice", "authors", "changelog"]);
const DOC_DIR = /(^|\/)docs?\//;
const CONFIG_NAMES = new Set([
  "cargo.toml",
  "package.json",
  "tsconfig.json",
  "jsconfig.json",
  "pyproject.toml",
  "setup.cfg",
  "setup.py",
  "requirements.txt",
  "makefile",
  "cmakelists.txt",
  "dockerfile",
  "docker-compose.yml",
  "docker-compose.yaml",
  ".gitignore",
  ".gitattributes",
  ".editorconfig",
  ".npmrc",
  ".nvmrc",
  "rust-toolchain",
  "rust-toolchain.toml",
  "go.mod",
  "gemfile",
  "podfile",
  "build.gradle",
  "build.gradle.kts",
  "settings.gradle",
  "pom.xml",
]);
const CONFIG_FILE = /\.(toml|ya?ml|ini|cfg|conf|json|jsonc|plist|xcconfig|env\.example)$/;

const OTHER_FILE =
  /\.(png|jpe?g|gif|webp|avif|heic|svg|ico|bmp|tiff?|psd|pdf|csv|tsv|xlsx?|ods|numbers|docx?|odt|rtf|pages|pptx?|key|mp[34]|m4[av]|wav|mov|webm|zip|woff2?|ttf|otf)$/;

/** Which review group a changed path belongs to. */
function fileGroup(path) {
  const lower = String(path || "").toLowerCase();
  const base = lower.slice(lower.lastIndexOf("/") + 1);
  if (LOCK_FILES.has(base) || GENERATED_DIR.test(lower) || GENERATED_FILE.test(base)) {
    return GROUPS.generated;
  }
  if (TEST_DIR.test(lower) || TEST_FILE.test(base)) return GROUPS.tests;
  const stem = base.replace(/\.[a-z0-9]+$/, "");
  if (DOC_FILE.test(base) || DOC_DIR.test(lower) || DOC_NAMES.has(stem) || stem === "readme") {
    return GROUPS.docs;
  }
  if (CONFIG_NAMES.has(base) || CONFIG_FILE.test(base) || lower.startsWith(".github/")) {
    return GROUPS.config;
  }
  return OTHER_FILE.test(base) ? GROUPS.other : GROUPS.code;
}

function changedLines(file) {
  const added = Number(file && file.added);
  const removed = Number(file && file.removed);
  return (Number.isFinite(added) ? added : 0) + (Number.isFinite(removed) ? removed : 0);
}

/**
 * A new array with the same file objects, ordered for review: by group, then most changed
 * lines first, then by path. Files without a usable `path` keep their place at the end.
 */
function orderChangedFiles(files) {
  if (!Array.isArray(files)) return [];
  return files
    .map((file, index) => ({ file, index }))
    .sort((a, b) => {
      const pa = a.file && typeof a.file.path === "string" ? a.file.path : null;
      const pb = b.file && typeof b.file.path === "string" ? b.file.path : null;
      if (pa === null || pb === null) return (pa === null) - (pb === null) || a.index - b.index;
      const ga = fileGroup(pa).rank;
      const gb = fileGroup(pb).rank;
      if (ga !== gb) return ga - gb;
      const size = changedLines(b.file) - changedLines(a.file);
      if (size !== 0) return size;
      return pa < pb ? -1 : pa > pb ? 1 : a.index - b.index;
    })
    .map((entry) => entry.file);
}

/**
 * A unified diff (as `git diff` prints it) with its per-file sections in review order.
 * Text before the first `diff --git` line stays first; anything unparseable is returned as is.
 */
function orderUnifiedDiff(text) {
  if (typeof text !== "string") return text;
  const starts = [];
  const re = /^diff --git /gm;
  let m;
  while ((m = re.exec(text)) !== null) starts.push(m.index);
  if (starts.length < 2) return text;
  const head = text.slice(0, starts[0]);
  const sections = starts.map((start, i) => {
    const body = text.slice(start, i + 1 < starts.length ? starts[i + 1] : text.length);
    const first = body.slice(0, body.indexOf("\n") >>> 0);
    const named = / b\/(.+)$/.exec(first);
    let added = 0;
    let removed = 0;
    for (const line of body.split("\n")) {
      if (line.startsWith("+") && !line.startsWith("+++")) added += 1;
      else if (line.startsWith("-") && !line.startsWith("---")) removed += 1;
    }
    return { path: named ? named[1] : null, added, removed, body };
  });
  if (sections.some((section) => section.path === null)) return text;
  const ordered = orderChangedFiles(sections).map((section) => section.body);
  // Keep every section ending in a newline so they cannot run together.
  return head + ordered.map((body) => (body.endsWith("\n") ? body : `${body}\n`)).join("");
}

const CALL_MARKER = "Exact proposed tool call:\n";

/**
 * The `{tool, input}` of the exact call an approval request carries, or null. The live session
 * appends it to the question's detail as a fenced JSON block (see recode-agent approval.rs).
 */
function parseProposedCall(detail) {
  if (typeof detail !== "string") return null;
  const at = detail.lastIndexOf(CALL_MARKER);
  if (at < 0) return null;
  const match = /^(`{3,})json\n([\s\S]*)\n\1\s*$/.exec(detail.slice(at + CALL_MARKER.length));
  if (!match) return null;
  try {
    const call = JSON.parse(match[2]);
    if (
      call &&
      typeof call.tool === "string" &&
      call.input &&
      typeof call.input === "object" &&
      !Array.isArray(call.input)
    ) {
      return { tool: call.tool, input: call.input };
    }
  } catch {
    return null;
  }
  return null;
}

const MAX_FILES = 20;
const MAX_LINES_PER_SIDE = 300;

function lines(text) {
  if (typeof text !== "string" || text === "") return [];
  const out = text.split("\n");
  if (out.length > 1 && out[out.length - 1] === "") out.pop();
  return out;
}

function str(value) {
  return typeof value === "string" && value !== "" ? value : null;
}

function pairsOf(edit) {
  const pairs = [];
  const oldText = edit.old_text ?? edit.old_string;
  const newText = edit.new_text ?? edit.new_string;
  if (typeof oldText === "string" || typeof newText === "string") {
    pairs.push({ removed: lines(oldText), added: lines(newText) });
  }
  if (Array.isArray(edit.replacements)) {
    for (const r of edit.replacements) {
      if (!r || typeof r !== "object") continue;
      const o = r.old_text ?? r.old_string;
      const n = r.new_text ?? r.new_string;
      if (typeof o === "string" || typeof n === "string") {
        pairs.push({ removed: lines(o), added: lines(n) });
      }
    }
  }
  return pairs;
}

function fromEdit(edit) {
  if (!edit || typeof edit !== "object") return null;
  const path = str(edit.path) || str(edit.file_path);
  if (!path) return null;
  const op = typeof edit.op === "string" ? edit.op : null;
  if (op === "delete") return { path, kind: "delete", hunks: [] };
  const pairs = pairsOf(edit);
  if (op === "create" || (pairs.length === 0 && typeof edit.content === "string")) {
    return {
      path,
      kind: op === "create" ? "create" : "write",
      hunks: [{ removed: [], added: lines(edit.content) }],
    };
  }
  if (pairs.length === 0) return null;
  return { path, kind: "edit", hunks: pairs };
}

/**
 * The files a proposed call would change, each `{path, kind, hunks: [{removed, added}], to?}`,
 * plus `truncated` when the preview was cut. Calls that change no file give an empty list.
 * `kind` is edit, write (the whole file is replaced), create, delete or move.
 */
function proposedChanges(call) {
  const result = { files: [], truncated: false };
  if (!call || typeof call.tool !== "string" || !call.input) return result;
  const input = call.input;
  const tool = call.tool;
  const add = (change) => {
    if (!change) return;
    if (result.files.length >= MAX_FILES) {
      result.truncated = true;
      return;
    }
    for (const hunk of change.hunks) {
      if (hunk.removed.length > MAX_LINES_PER_SIDE) {
        hunk.removed = hunk.removed.slice(0, MAX_LINES_PER_SIDE);
        hunk.cut = true;
        result.truncated = true;
      }
      if (hunk.added.length > MAX_LINES_PER_SIDE) {
        hunk.added = hunk.added.slice(0, MAX_LINES_PER_SIDE);
        hunk.cut = true;
        result.truncated = true;
      }
    }
    result.files.push(change);
  };
  if (Array.isArray(input.edits)) {
    for (const edit of input.edits) {
      // MultiEdit-style edits carry no path of their own; they use the call's file_path.
      const withPath =
        edit && typeof edit === "object" && !edit.path && !edit.file_path && str(input.file_path)
          ? { ...edit, file_path: input.file_path }
          : edit;
      add(fromEdit(withPath));
    }
    return result;
  }
  if (tool === "delete_file") {
    const path = str(input.path);
    if (path) add({ path, kind: "delete", hunks: [] });
    return result;
  }
  if (tool === "move_file") {
    const from = str(input.from);
    const to = str(input.to);
    if (from && to) add({ path: from, to, kind: "move", hunks: [] });
    return result;
  }
  add(fromEdit(input));
  return result;
}

/**
 * The lines of `removed` and `added` as a line diff: `[{op, text}]` with op " " (unchanged),
 * "-" (removed) or "+" (added). Uses a longest-common-subsequence table; inputs are capped
 * at MAX_LINES_PER_SIDE lines each by proposedChanges, so the table stays small.
 */
function diffLines(removed, added) {
  const a = Array.isArray(removed) ? removed : [];
  const b = Array.isArray(added) ? added : [];
  const n = a.length;
  const m = b.length;
  const width = m + 1;
  const table = new Uint16Array((n + 1) * width);
  for (let i = n - 1; i >= 0; i -= 1) {
    for (let j = m - 1; j >= 0; j -= 1) {
      table[i * width + j] =
        a[i] === b[j]
          ? table[(i + 1) * width + j + 1] + 1
          : Math.max(table[(i + 1) * width + j], table[i * width + j + 1]);
    }
  }
  const out = [];
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (a[i] === b[j]) {
      out.push({ op: " ", text: a[i] });
      i += 1;
      j += 1;
    } else if (table[(i + 1) * width + j] >= table[i * width + j + 1]) {
      out.push({ op: "-", text: a[i] });
      i += 1;
    } else {
      out.push({ op: "+", text: b[j] });
      j += 1;
    }
  }
  while (i < n) out.push({ op: "-", text: a[i++] });
  while (j < m) out.push({ op: "+", text: b[j++] });
  return out;
}

const KIND_WORDS = {
  edit: "edit",
  write: "replace whole file",
  create: "new file",
  delete: "delete file",
  move: "move",
};

function el(doc, tag, className, text) {
  const node = doc.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

/** A DOM element showing `changes` (from proposedChanges), or null when there are none. */
function renderProposedChanges(doc, changes) {
  if (!changes || !Array.isArray(changes.files) || changes.files.length === 0) return null;
  const wrap = el(doc, "div", "proposed-changes");
  wrap.setAttribute("aria-label", "What this would change");
  for (const file of orderChangedFiles(changes.files)) {
    const diffs = file.hunks.map((h) => diffLines(h.removed, h.added));
    const count = (op) => diffs.reduce((n, d) => n + d.filter((l) => l.op === op).length, 0);
    const added = count("+");
    const removed = count("-");
    const block = el(doc, "div", "proposed-file");
    const head = el(doc, "div", "proposed-file-head");
    head.append(el(doc, "span", "proposed-file-path", file.to ? `${file.path} → ${file.to}` : file.path));
    const counts = file.kind === "delete" || file.kind === "move" ? "" : ` +${added} −${removed}`;
    head.append(el(doc, "span", "proposed-file-kind", `${KIND_WORDS[file.kind] || file.kind}${counts}`));
    block.append(head);
    if (file.hunks.length > 0) {
      const body = el(doc, "div", "proposed-file-body");
      const LINE_CLASS = { " ": "diff-line-ctx", "-": "diff-line-del", "+": "diff-line-add" };
      file.hunks.forEach((hunk, i) => {
        if (i > 0) body.append(el(doc, "div", "diff-line diff-line-ctx proposed-gap", "⋯"));
        for (const line of diffs[i]) {
          body.append(el(doc, "div", `diff-line ${LINE_CLASS[line.op]}`, `${line.op}${line.text}`));
        }
        if (hunk.cut) {
          body.append(el(doc, "div", "diff-line diff-line-ctx", "… more lines; see the full request"));
        }
      });
      block.append(body);
    }
    wrap.append(block);
  }
  if (changes.truncated) {
    wrap.append(el(doc, "p", "proposed-note", "This preview is shortened. The full request below is exact."));
  }
  return wrap;
}

// Inline code spans: a run of backticks, then text, then the same run again.
function appendInline(doc, parent, text) {
  let rest = text;
  while (rest) {
    const open = /`+/.exec(rest);
    if (!open) break;
    const ticks = open[0];
    const after = rest.slice(open.index + ticks.length);
    // The closing run must be exactly as long as the opening one.
    const close = new RegExp(`(^|[^\`])(${ticks})(?!\`)`).exec(after);
    if (!close) break;
    const end = close.index + close[1].length;
    if (open.index > 0) parent.append(doc.createTextNode(rest.slice(0, open.index)));
    parent.append(el(doc, "code", "review-inline-code", after.slice(0, end)));
    rest = after.slice(end + ticks.length);
  }
  if (rest) parent.append(doc.createTextNode(rest));
}

/**
 * An approval request's detail, drawn without changing a character of what would run: fenced
 * blocks become code boxes (closed only by a fence of the same length, as the gate writes
 * them), inline code spans become code, and every other line stays plain text. No other
 * markdown is interpreted, so nothing in a command can hide or restyle part of itself.
 */
function renderReviewDetail(doc, detail) {
  const wrap = el(doc, "div", "review-rendered");
  const all = String(detail || "").split("\n");
  for (let i = 0; i < all.length; i += 1) {
    const fence = /^(`{3,})([A-Za-z0-9_+-]*)\s*$/.exec(all[i]);
    if (fence) {
      const body = [];
      let j = i + 1;
      while (j < all.length && all[j] !== fence[1]) {
        body.push(all[j]);
        j += 1;
      }
      if (j < all.length) {
        const pre = el(doc, "pre", "review-code");
        if (fence[2]) pre.setAttribute("data-lang", fence[2]);
        pre.append(el(doc, "code", "", body.join("\n")));
        wrap.append(pre);
        i = j;
        continue;
      }
    }
    const isItem = all[i].startsWith("- ");
    const line = el(doc, "div", isItem ? "review-line review-item" : all[i].trim() ? "review-line" : "review-line review-blank");
    appendInline(doc, line, all[i]);
    wrap.append(line);
  }
  return wrap;
}

// The answers a permission request may offer: "Allow once" and "Deny", and between them, for a
// command that asks to run outside the sandbox, the network for the folder and then
// "Always allow <program> outside the sandbox". Says which of these two are there. Returns null
// for any other set, so the page never shows an answer it cannot explain.
const NETWORK_HERE = "Allow the network in this folder";
const ALWAYS_OUTSIDE_SANDBOX = /^Always allow ([A-Za-z0-9][A-Za-z0-9._+-]{0,63}) outside the sandbox$/;

function permissionAnswers(options) {
  if (!Array.isArray(options) || options[0] !== "Allow once" || options[options.length - 1] !== "Deny") return null;
  const lasting = options.slice(1, -1);
  const network = lasting[0] === NETWORK_HERE;
  if (network) lasting.shift();
  if (!lasting.length) return { network, program: null };
  const program = lasting.length === 1 && ALWAYS_OUTSIDE_SANDBOX.exec(lasting[0])?.[1];
  return program ? { network, program } : null;
}

const ChangeReview = {
  GROUPS,
  diffLines,
  fileGroup,
  orderChangedFiles,
  orderUnifiedDiff,
  parseProposedCall,
  permissionAnswers,
  proposedChanges,
  renderProposedChanges,
  renderReviewDetail,
};

if (typeof module !== "undefined" && module.exports) module.exports = ChangeReview;
else globalThis.RecodeChangeReview = ChangeReview;
