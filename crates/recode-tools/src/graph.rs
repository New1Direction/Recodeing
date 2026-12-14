use crate::command::ExecutionOptions;
pub(crate) use crate::graph_cache::GraphOptions;
use crate::redact_complete_output;
use ignore::WalkBuilder;
use recode_core::ToolOutput;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const DEFAULT_MAX_FILES: usize = 200;
pub(crate) const MAX_IMPACT_GRAPH_FILES: usize = 1000;
const DEADLINE: Duration = Duration::from_secs(10);
const MAX_OUTPUT_BYTES: usize = 24 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct GraphNode {
    pub id: String,
    pub path: String,
    pub lang: String,
    pub symbols: usize,
    pub imports: usize,
    pub imported_by: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub line: usize,
    pub label: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct CodeGraph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub scanned_files: usize,
    pub truncated: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lang {
    Rust,
    TsJs,
    Python,
    Go,
}

impl Lang {
    fn as_str(self) -> &'static str {
        match self {
            Lang::Rust => "rust",
            Lang::TsJs => "ts/js",
            Lang::Python => "python",
            Lang::Go => "go",
        }
    }
}

pub(crate) fn detect_lang(path: &Path) -> Option<Lang> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "rs" => Some(Lang::Rust),
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Some(Lang::TsJs),
        "py" => Some(Lang::Python),
        "go" => Some(Lang::Go),
        _ => None,
    }
}

fn count_symbols_quick(text: &str, lang: Lang) -> usize {
    let mut count = 0usize;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("//") || t.starts_with('#') || t.starts_with("/*") {
            continue;
        }
        let is_sym = match lang {
            Lang::Rust => {
                let s = t
                    .strip_prefix("pub(crate) ")
                    .or_else(|| t.strip_prefix("pub(super) "))
                    .or_else(|| t.strip_prefix("pub "))
                    .unwrap_or(t);
                let s = s.strip_prefix("async ").unwrap_or(s);
                s.starts_with("fn ")
                    || s.starts_with("struct ")
                    || s.starts_with("enum ")
                    || s.starts_with("trait ")
                    || s.starts_with("impl ")
                    || s.starts_with("type ")
                    || s.starts_with("mod ")
            }
            Lang::TsJs => {
                let s = t
                    .strip_prefix("export default ")
                    .or_else(|| t.strip_prefix("export "))
                    .unwrap_or(t);
                let s = s.strip_prefix("async ").unwrap_or(s);
                s.starts_with("function ")
                    || s.starts_with("class ")
                    || s.starts_with("interface ")
                    || s.starts_with("type ")
                    || s.starts_with("enum ")
                    || (s.starts_with("const ") && (t.contains("=>") || t.contains("function")))
            }
            Lang::Python => {
                let s = t.strip_prefix("async ").unwrap_or(t);
                s.starts_with("def ") || s.starts_with("class ")
            }
            Lang::Go => t.starts_with("func ") || t.starts_with("type "),
        };
        if is_sym {
            count += 1;
        }
    }
    count
}

#[derive(Clone)]
pub(crate) struct RawRef {
    line: usize,
    spec: String,
    kind: &'static str,
    label: String,
}

fn extract_quoted_segment(s: &str) -> Option<&str> {
    let quote_idx = s.find(['\'', '"'])?;
    let quote = s.as_bytes()[quote_idx] as char;
    let rest = &s[quote_idx + 1..];
    let end = rest.find(quote)?;
    Some(&rest[..end])
}

fn extract_refs(text: &str, lang: Lang) -> Vec<RawRef> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let line_num = idx + 1;
        let t = line.trim();
        if t.is_empty() || t.starts_with("//") || t.starts_with('#') {
            continue;
        }
        match lang {
            Lang::Rust => {
                let s = t
                    .strip_prefix("pub(crate) ")
                    .or_else(|| t.strip_prefix("pub(super) "))
                    .or_else(|| t.strip_prefix("pub "))
                    .unwrap_or(t);
                if let Some(after) = s.strip_prefix("mod ") {
                    let mod_name = after
                        .trim_end_matches(';')
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .next()
                        .unwrap_or("");
                    if !mod_name.is_empty() && t.ends_with(';') {
                        out.push(RawRef {
                            line: line_num,
                            spec: format!("mod:{mod_name}"),
                            kind: "mod",
                            label: format!("mod {mod_name}"),
                        });
                    }
                } else if let Some(after) = s.strip_prefix("use ") {
                    let clean = after.trim_end_matches(';').trim();
                    if clean.starts_with("crate::")
                        || clean.starts_with("super::")
                        || clean.starts_with("self::")
                    {
                        out.push(RawRef {
                            line: line_num,
                            spec: format!("use:{clean}"),
                            kind: "import",
                            label: clean.chars().take(64).collect(),
                        });
                    }
                }
            }
            Lang::TsJs => {
                if (t.starts_with("import ") || t.starts_with("export "))
                    && let Some(from_idx) = t.find(" from ")
                    && let Some(spec) = extract_quoted_segment(&t[from_idx + 6..])
                {
                    out.push(RawRef {
                        line: line_num,
                        spec: spec.to_owned(),
                        kind: "import",
                        label: spec.to_owned(),
                    });
                } else if let Some(after) = t.strip_prefix("import ")
                    && (after.trim_start().starts_with('\'') || after.trim_start().starts_with('"'))
                    && let Some(spec) = extract_quoted_segment(after)
                {
                    out.push(RawRef {
                        line: line_num,
                        spec: spec.to_owned(),
                        kind: "import",
                        label: spec.to_owned(),
                    });
                } else if let Some(req_idx) = t.find("require(")
                    && let Some(spec) = extract_quoted_segment(&t[req_idx + 8..])
                {
                    out.push(RawRef {
                        line: line_num,
                        spec: spec.to_owned(),
                        kind: "import",
                        label: spec.to_owned(),
                    });
                }
            }
            Lang::Python => {
                if let Some(after) = t.strip_prefix("from ")
                    && let Some((module, _)) = after.split_once(" import ")
                {
                    let clean = module.trim();
                    if !clean.is_empty() {
                        out.push(RawRef {
                            line: line_num,
                            spec: format!("py:{clean}"),
                            kind: "import",
                            label: format!("from {clean}"),
                        });
                    }
                } else if let Some(after) = t.strip_prefix("import ") {
                    for part in after.split(',') {
                        let clean = part.split_whitespace().next().unwrap_or("").trim();
                        if !clean.is_empty() {
                            out.push(RawRef {
                                line: line_num,
                                spec: format!("py:{clean}"),
                                kind: "import",
                                label: format!("import {clean}"),
                            });
                        }
                    }
                }
            }
            Lang::Go => {
                if (t.starts_with("import ") || t.starts_with('"'))
                    && let Some(spec) = extract_quoted_segment(t)
                {
                    out.push(RawRef {
                        line: line_num,
                        spec: format!("go:{spec}"),
                        kind: "import",
                        label: spec.to_owned(),
                    });
                }
            }
        }
    }
    out
}

fn normalize_rel_path(raw: &Path) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for comp in raw.components() {
        match comp {
            std::path::Component::Normal(s) => {
                if let Some(st) = s.to_str() {
                    parts.push(st);
                }
            }
            std::path::Component::ParentDir => {
                parts.pop();
            }
            _ => {}
        }
    }
    parts.join("/")
}

fn resolve_ts_target(from_path: &str, spec: &str, known: &HashSet<String>) -> Option<String> {
    if !spec.starts_with('.') {
        return None;
    }
    let from_dir = Path::new(from_path)
        .parent()
        .unwrap_or_else(|| Path::new(""));
    let joined = normalize_rel_path(&from_dir.join(spec));
    if known.contains(&joined) {
        return Some(joined);
    }
    for ext in [".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs"] {
        let candidate = format!("{joined}{ext}");
        if known.contains(&candidate) {
            return Some(candidate);
        }
    }
    for index in ["index.ts", "index.tsx", "index.js", "index.jsx"] {
        let candidate = if joined.is_empty() {
            index.to_owned()
        } else {
            format!("{joined}/{index}")
        };
        if known.contains(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn resolve_rust_target(from_path: &str, spec: &str, known: &HashSet<String>) -> Option<String> {
    let from_dir = Path::new(from_path)
        .parent()
        .unwrap_or_else(|| Path::new(""));
    if let Some(mod_name) = spec.strip_prefix("mod:") {
        let stem = Path::new(from_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let mut candidates = Vec::new();
        if stem == "lib" || stem == "main" || stem == "mod" {
            candidates.push(normalize_rel_path(&from_dir.join(format!("{mod_name}.rs"))));
            candidates.push(normalize_rel_path(
                &from_dir.join(format!("{mod_name}/mod.rs")),
            ));
        } else if !stem.is_empty() {
            candidates.push(normalize_rel_path(
                &from_dir.join(stem).join(format!("{mod_name}.rs")),
            ));
            candidates.push(normalize_rel_path(
                &from_dir.join(stem).join(format!("{mod_name}/mod.rs")),
            ));
        }
        for cand in candidates {
            if known.contains(&cand) {
                return Some(cand);
            }
        }
        return None;
    }

    if let Some(use_path) = spec.strip_prefix("use:") {
        let head = use_path.split(['{', ';']).next().unwrap_or("").trim();
        let segs: Vec<&str> = head.split("::").filter(|s| !s.is_empty()).collect();
        if segs.is_empty() {
            return None;
        }
        if segs[0] == "crate" && segs.len() >= 2 {
            // Find source root (closest ancestor containing lib.rs or main.rs, else src/)
            let src_root = Path::new(from_path)
                .ancestors()
                .find(|anc| {
                    let lib = normalize_rel_path(&anc.join("lib.rs"));
                    let main = normalize_rel_path(&anc.join("main.rs"));
                    known.contains(&lib) || known.contains(&main)
                })
                .map(Path::to_path_buf)
                .unwrap_or_else(|| {
                    from_dir
                        .ancestors()
                        .find(|a| a.file_name().is_some_and(|n| n == "src"))
                        .map(Path::to_path_buf)
                        .unwrap_or_default()
                });
            for end in (2..=segs.len()).rev() {
                let mut rel = src_root.clone();
                for s in &segs[1..end] {
                    rel.push(s);
                }
                let file_cand = normalize_rel_path(&rel.with_extension("rs"));
                let mod_cand = normalize_rel_path(&rel.join("mod.rs"));
                if known.contains(&file_cand) && file_cand != from_path {
                    return Some(file_cand);
                }
                if known.contains(&mod_cand) && mod_cand != from_path {
                    return Some(mod_cand);
                }
            }
        } else if segs[0] == "super" && segs.len() >= 2 {
            let parent_dir = from_dir.parent().unwrap_or(from_dir);
            let target = segs[1];
            for cand in [
                normalize_rel_path(&parent_dir.join(format!("{target}.rs"))),
                normalize_rel_path(&parent_dir.join(target).join("mod.rs")),
            ] {
                if known.contains(&cand) && cand != from_path {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn resolve_python_target(from_path: &str, spec: &str, known: &HashSet<String>) -> Option<String> {
    let raw = spec.strip_prefix("py:")?;
    if raw.starts_with('.') {
        let dots = raw.bytes().take_while(|b| *b == b'.').count();
        let rest = &raw[dots..];
        let mut base = Path::new(from_path)
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .to_path_buf();
        for _ in 1..dots {
            base = base.parent().unwrap_or_else(|| Path::new("")).to_path_buf();
        }
        let sub = rest.replace('.', "/");
        if sub.is_empty() {
            let init = normalize_rel_path(&base.join("__init__.py"));
            return known.contains(&init).then_some(init);
        }
        let file_cand = normalize_rel_path(&base.join(format!("{sub}.py")));
        if known.contains(&file_cand) {
            return Some(file_cand);
        }
        let pkg_cand = normalize_rel_path(&base.join(&sub).join("__init__.py"));
        if known.contains(&pkg_cand) {
            return Some(pkg_cand);
        }
        return None;
    }

    let slash = raw.replace('.', "/");
    for cand in [format!("{slash}.py"), format!("{slash}/__init__.py")] {
        if known.contains(&cand) && cand != from_path {
            return Some(cand);
        }
    }
    // Check workspace prefix (e.g. `src/foo.py` or tail directory match)
    let from_prefix = from_path.split('/').next().unwrap_or("");
    if !from_prefix.is_empty() {
        for cand in [
            format!("{from_prefix}/{slash}.py"),
            format!("{from_prefix}/{slash}/__init__.py"),
        ] {
            if known.contains(&cand) && cand != from_path {
                return Some(cand);
            }
        }
    }
    None
}

fn resolve_go_target(from_path: &str, spec: &str, known: &HashSet<String>) -> Option<String> {
    let pkg = spec.strip_prefix("go:")?;
    let last = pkg.rsplit('/').next()?.trim();
    if last.is_empty() {
        return None;
    }
    // Match the first non-test Go file inside a workspace directory ending in `/<last>`
    known
        .iter()
        .find(|p| {
            p.ends_with(".go")
                && !p.ends_with("_test.go")
                && *p != from_path
                && Path::new(p)
                    .parent()
                    .and_then(|d| d.file_name())
                    .and_then(|n| n.to_str())
                    == Some(last)
        })
        .cloned()
}

pub fn build_code_graph(
    root: &Path,
    target: &Path,
    query: Option<&str>,
    max_files: usize,
    exec: &ExecutionOptions,
) -> Result<CodeGraph, String> {
    build_code_graph_inner(root, target, query, max_files, exec, None)
}

type FileVisitor<'a> = &'a mut dyn FnMut(&str, Lang, &str);

pub(crate) fn build_code_graph_with_visitor(
    root: &Path,
    target: &Path,
    query: Option<&str>,
    max_files: usize,
    exec: &ExecutionOptions,
    visitor: FileVisitor<'_>,
) -> Result<CodeGraph, String> {
    build_code_graph_inner(root, target, query, max_files, exec, Some(visitor))
}

fn build_code_graph_inner(
    root: &Path,
    target: &Path,
    query: Option<&str>,
    max_files: usize,
    exec: &ExecutionOptions,
    mut visitor: Option<FileVisitor<'_>>,
) -> Result<CodeGraph, String> {
    if !target.exists() {
        return Err("graph path does not exist".into());
    }
    let project = recode_ffi::open_directory(root)
        .map_err(|_| "cannot open the project directory without following links")?;
    let cap = max_files.clamp(1, MAX_IMPACT_GRAPH_FILES);
    let now_nanos = crate::graph_cache::now_unix_nanos();
    let mut walk = WalkBuilder::new(target);
    walk.follow_links(false)
        .require_git(false)
        .max_depth(Some(32))
        .filter_entry(|entry| {
            entry.depth() == 0
                || !entry.file_type().is_some_and(|ft| ft.is_dir())
                || entry.file_name().to_str().is_none_or(|n| {
                    !matches!(
                        n,
                        ".recode"
                            | "node_modules"
                            | "target"
                            | "dist"
                            | "build"
                            | ".venv"
                            | "__pycache__"
                    )
                })
        })
        .sort_by_file_path(|left, right| left.cmp(right));

    let start = Instant::now();
    let mut file_records: BTreeMap<String, (Lang, usize, Vec<RawRef>)> = BTreeMap::new();
    let mut scanned_files = 0usize;
    let mut truncated = false;

    for item in walk.build() {
        if start.elapsed() >= DEADLINE {
            truncated = true;
            break;
        }
        let Ok(entry) = item else { continue };
        if !entry.file_type().is_some_and(|k| k.is_file()) {
            continue;
        }
        let Some(lang) = detect_lang(entry.path()) else {
            continue;
        };
        if exec.read_allowed.as_ref().is_some_and(|a| !a(entry.path())) {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(root) else {
            continue;
        };
        let Some(relative_text) = relative.to_str() else {
            continue;
        };
        if !recode_tape::redact::is_clean_str(relative_text) {
            continue;
        }
        if scanned_files >= cap {
            truncated = true;
            break;
        }
        let rel_norm = relative_text.replace('\\', "/");
        if visitor.is_none()
            && let Ok(meta) = entry.metadata()
            && let Some((syms, refs)) =
                crate::graph_cache::get_cached(entry.path(), &meta, lang, now_nanos)
        {
            scanned_files += 1;
            file_records.insert(rel_norm, (lang, syms, refs));
            continue;
        }
        let Ok(file) = crate::files::open_relative_file(&project, relative) else {
            continue;
        };
        let Ok(meta) = file.metadata() else { continue };
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let mut bytes = Vec::new();
        if file
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MAX_FILE_BYTES
            || bytes.contains(&0)
        {
            continue;
        }
        let Ok(original) = String::from_utf8(bytes) else {
            continue;
        };
        let Ok(redacted) = redact_complete_output(&original) else {
            continue;
        };
        scanned_files += 1;
        let syms = count_symbols_quick(&redacted, lang);
        let refs = extract_refs(&redacted, lang);
        crate::graph_cache::put_cached(entry.path(), &meta, lang, syms, &refs, now_nanos);
        if let Some(visit) = visitor.as_mut() {
            visit(&rel_norm, lang, &redacted);
        }
        file_records.insert(rel_norm, (lang, syms, refs));
    }

    let known: HashSet<String> = file_records.keys().cloned().collect();
    let mut edges: Vec<GraphEdge> = Vec::new();
    let mut seen_edges: HashSet<(String, String, &'static str)> = HashSet::new();
    let mut imports_count: HashMap<String, usize> = HashMap::new();
    let mut imported_by_count: HashMap<String, usize> = HashMap::new();

    for (from_path, (lang, _, refs)) in &file_records {
        for r in refs {
            let resolved = match lang {
                Lang::Rust => resolve_rust_target(from_path, &r.spec, &known),
                Lang::TsJs => resolve_ts_target(from_path, &r.spec, &known),
                Lang::Python => resolve_python_target(from_path, &r.spec, &known),
                Lang::Go => resolve_go_target(from_path, &r.spec, &known),
            };
            let Some(to_path) = resolved else {
                continue;
            };
            if &to_path == from_path {
                continue;
            }
            if !seen_edges.insert((from_path.clone(), to_path.clone(), r.kind)) {
                continue;
            }
            *imports_count.entry(from_path.clone()).or_insert(0) += 1;
            *imported_by_count.entry(to_path.clone()).or_insert(0) += 1;
            edges.push(GraphEdge {
                from: from_path.clone(),
                to: to_path,
                kind: r.kind.to_owned(),
                line: r.line,
                label: r.label.clone(),
            });
        }
    }

    let mut nodes: Vec<GraphNode> = file_records
        .iter()
        .map(|(path, (lang, symbols, _))| GraphNode {
            id: path.clone(),
            path: path.clone(),
            lang: lang.as_str().to_owned(),
            symbols: *symbols,
            imports: *imports_count.get(path).unwrap_or(&0),
            imported_by: *imported_by_count.get(path).unwrap_or(&0),
        })
        .collect();

    if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
        let needle = q.to_ascii_lowercase();
        let seed: HashSet<String> = nodes
            .iter()
            .filter(|n| n.path.to_ascii_lowercase().contains(&needle))
            .map(|n| n.id.clone())
            .collect();
        let mut keep = seed.clone();
        for e in &edges {
            if seed.contains(&e.from) || seed.contains(&e.to) {
                keep.insert(e.from.clone());
                keep.insert(e.to.clone());
            }
        }
        nodes.retain(|n| keep.contains(&n.id));
        edges.retain(|e| keep.contains(&e.from) && keep.contains(&e.to));
    }

    Ok(CodeGraph {
        nodes,
        edges,
        scanned_files,
        truncated,
    })
}

pub(crate) fn code_graph(
    opts: &GraphOptions,
    path: &Path,
    root: &Path,
    exec: &ExecutionOptions,
) -> ToolOutput {
    match code_graph_inner(opts, path, root, exec) {
        Ok(text) => ToolOutput::ok(text),
        Err(err) => ToolOutput::error(err),
    }
}

fn code_graph_inner(
    opts: &GraphOptions,
    path: &Path,
    root: &Path,
    exec: &ExecutionOptions,
) -> Result<String, String> {
    let graph = build_code_graph(root, path, opts.query.as_deref(), DEFAULT_MAX_FILES, exec)?;
    let mut lines = Vec::new();
    lines.push(format!(
        "Codebase Knowledge Graph: {} files, {} resolved local edges{}",
        graph.nodes.len(),
        graph.edges.len(),
        if graph.truncated {
            " [truncated at 200 files]"
        } else {
            ""
        }
    ));

    let mut ranked = graph.nodes.clone();
    ranked.sort_by(|a, b| {
        (b.imported_by + b.imports, b.symbols, &a.path).cmp(&(
            a.imported_by + a.imports,
            a.symbols,
            &b.path,
        ))
    });

    lines.push(String::new());
    lines.push("Top Modules / Hubs:".to_string());
    let mut node_limit = opts.limit.min(80);
    for node in ranked.into_iter().take(node_limit) {
        let display = crate::encode_display_text(&node.path)?;
        lines.push(format!(
            "- {} [{}] symbols:{} imports:{} imported_by:{}",
            display, node.lang, node.symbols, node.imports, node.imported_by
        ));
    }

    if !graph.edges.is_empty() {
        lines.push(String::new());
        lines.push("Edges (explained local dependencies):".to_string());
        node_limit = opts.limit;
        for edge in graph.edges.iter().take(node_limit) {
            let from_d = crate::encode_display_text(&edge.from)?;
            let to_d = crate::encode_display_text(&edge.to)?;
            let label_d = crate::encode_display_text(&edge.label)?;
            lines.push(format!(
                "  {} -> {} ({}, line {}: {})",
                from_d, to_d, edge.kind, edge.line, label_d
            ));
        }
        if graph.edges.len() > node_limit {
            lines.push(format!(
                "[... {} more edges omitted; pass `path` or `query` to narrow]",
                graph.edges.len() - node_limit
            ));
        }
    }

    let mut out = lines.join("\n");
    if out.len() > MAX_OUTPUT_BYTES {
        let mut cut = MAX_OUTPUT_BYTES - 80;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push_str("\n\n[truncated at 24 KiB; narrow with `path` or `query`]");
    }
    redact_complete_output(&out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn resolves_rust_ts_and_python_edges_and_hubs() {
        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();

        fs::write(root.join("src/lib.rs"), "mod auth;\npub fn boot() {}\n").unwrap();
        fs::write(
            root.join("src/auth.rs"),
            "use crate::store;\npub struct Session {}\n",
        )
        .unwrap();
        fs::write(root.join("src/store.rs"), "pub fn save() {}\n").unwrap();
        fs::write(
            root.join("src/app.ts"),
            "import { api } from './client';\nexport function start() {}\n",
        )
        .unwrap();
        fs::write(root.join("src/client.ts"), "export const api = () => 1;\n").unwrap();

        let graph =
            build_code_graph(&root, &root, None, 200, &ExecutionOptions::default()).unwrap();
        assert_eq!(graph.nodes.len(), 5);
        assert!(
            graph
                .edges
                .iter()
                .any(|e| e.from == "src/lib.rs" && e.to == "src/auth.rs" && e.kind == "mod")
        );
        assert!(
            graph
                .edges
                .iter()
                .any(|e| e.from == "src/auth.rs" && e.to == "src/store.rs" && e.kind == "import")
        );
        assert!(
            graph
                .edges
                .iter()
                .any(|e| e.from == "src/app.ts" && e.to == "src/client.ts" && e.kind == "import")
        );

        let store_node = graph
            .nodes
            .iter()
            .find(|n| n.path == "src/store.rs")
            .unwrap();
        assert_eq!(store_node.imported_by, 1);

        let filtered = build_code_graph(
            &root,
            &root,
            Some("client"),
            200,
            &ExecutionOptions::default(),
        )
        .unwrap();
        let paths: HashSet<&str> = filtered.nodes.iter().map(|n| n.path.as_str()).collect();
        assert!(paths.contains("src/client.ts"));
        assert!(paths.contains("src/app.ts"));
        assert!(!paths.contains("src/store.rs"));
    }

    #[test]
    fn skips_symlinks_and_rejects_invalid_options() {
        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        fs::write(root.join("real.py"), "def main():\n    pass\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("real.py"), root.join("link.py")).unwrap();

        let graph =
            build_code_graph(&root, &root, None, 200, &ExecutionOptions::default()).unwrap();
        assert_eq!(graph.nodes.len(), 1);
        assert_eq!(graph.nodes[0].path, "real.py");

        assert!(GraphOptions::parse(serde_json::json!({"limit": 0}).as_object().unwrap()).is_err());
        assert!(
            GraphOptions::parse(serde_json::json!({"query": ""}).as_object().unwrap()).is_err()
        );
    }
}
