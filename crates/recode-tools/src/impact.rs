use crate::command::ExecutionOptions;
use crate::graph::{MAX_IMPACT_GRAPH_FILES, build_code_graph};
use crate::{encode_display_text, redact_complete_output};
use ignore::WalkBuilder;
use recode_core::ToolOutput;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(10);
const MAX_OUTPUT_BYTES: usize = 24 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct SymbolLocation {
    pub path: String,
    pub line: usize,
    pub snippet: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImpactReport {
    pub symbol: Option<String>,
    pub target_path: Option<String>,
    pub definitions: Vec<SymbolLocation>,
    pub callers: Vec<SymbolLocation>,
    pub dependent_files: Vec<String>,
    pub suggested_tests: Vec<String>,
    pub scanned_files: usize,
    pub truncated: bool,
}

/// Parameters for `code_impact`.
pub(crate) struct ImpactOptions {
    symbol: Option<String>,
    has_explicit_path: bool,
    depth: usize,
    limit: usize,
}

impl ImpactOptions {
    pub fn parse(input: &Map<String, Value>) -> Result<Self, String> {
        let symbol = match input.get("symbol") {
            None => None,
            Some(Value::String(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err("`symbol` must be a non-empty string".into());
                }
                if trimmed.len() > 128 {
                    return Err("`symbol` exceeds 128 bytes".into());
                }
                Some(trimmed.to_owned())
            }
            Some(_) => return Err("`symbol` must be a string".into()),
        };

        let has_explicit_path = match input.get("path") {
            None => false,
            Some(Value::String(raw)) => {
                if raw.trim().is_empty() {
                    return Err("`path` must be a non-empty string".into());
                }
                true
            }
            Some(_) => return Err("`path` must be a string".into()),
        };

        if symbol.is_none() && !has_explicit_path {
            return Err("`code_impact` requires at least `symbol` or `path`".into());
        }

        let depth = match input.get("depth") {
            None => 2usize,
            Some(v) => v
                .as_u64()
                .filter(|n| (1..=3).contains(n))
                .ok_or("`depth` must be an integer between 1 and 3")?
                as usize,
        };

        let limit = match input.get("limit") {
            None => 40usize,
            Some(v) => v
                .as_u64()
                .filter(|n| (1..=100).contains(n))
                .ok_or("`limit` must be an integer between 1 and 100")?
                as usize,
        };

        Ok(Self {
            symbol,
            has_explicit_path,
            depth,
            limit,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Rust,
    TsJs,
    Python,
    Go,
}

fn detect_lang(path: &Path) -> Option<Lang> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "rs" => Some(Lang::Rust),
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Some(Lang::TsJs),
        "py" => Some(Lang::Python),
        "go" => Some(Lang::Go),
        _ => None,
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0usize;
    while let Some(offset) = haystack[start..].find(needle) {
        let idx = start + offset;
        let left_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let right = idx + needle.len();
        let right_ok = right >= bytes.len() || !is_ident_byte(bytes[right]);
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn is_comment_line(trimmed: &str, lang: Lang) -> bool {
    if trimmed.is_empty() {
        return true;
    }
    match lang {
        Lang::Python => trimmed.starts_with('#'),
        Lang::Rust | Lang::TsJs | Lang::Go => {
            trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*')
        }
    }
}

fn is_definition_line(trimmed: &str, symbol: &str, lang: Lang) -> bool {
    let starts_with_sym = |rest: &str| {
        let rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix(symbol) {
            after
                .as_bytes()
                .first()
                .is_none_or(|b| !is_ident_byte(*b))
        } else {
            false
        }
    };

    match lang {
        Lang::Rust => {
            let s = trimmed
                .strip_prefix("pub(crate) ")
                .or_else(|| trimmed.strip_prefix("pub(super) "))
                .or_else(|| trimmed.strip_prefix("pub "))
                .unwrap_or(trimmed);
            let s = s.strip_prefix("async ").unwrap_or(s);
            let s = s.strip_prefix("unsafe ").unwrap_or(s);
            for kw in [
                "fn ", "struct ", "enum ", "trait ", "type ", "const ", "static ", "mod ",
            ] {
                if let Some(rest) = s.strip_prefix(kw)
                    && starts_with_sym(rest)
                {
                    return true;
                }
            }
            false
        }
        Lang::TsJs => {
            let s = trimmed
                .strip_prefix("export default ")
                .or_else(|| trimmed.strip_prefix("export "))
                .unwrap_or(trimmed);
            let s = s.strip_prefix("declare ").unwrap_or(s);
            let s = s.strip_prefix("async ").unwrap_or(s);
            for kw in [
                "function ",
                "class ",
                "interface ",
                "type ",
                "enum ",
                "const ",
                "let ",
                "var ",
            ] {
                if let Some(rest) = s.strip_prefix(kw)
                    && starts_with_sym(rest)
                {
                    return true;
                }
            }
            false
        }
        Lang::Python => {
            let s = trimmed.strip_prefix("async ").unwrap_or(trimmed);
            for kw in ["def ", "class "] {
                if let Some(rest) = s.strip_prefix(kw)
                    && starts_with_sym(rest)
                {
                    return true;
                }
            }
            false
        }
        Lang::Go => {
            if let Some(rest) = trimmed.strip_prefix("func ") {
                let after_recv = if rest.starts_with('(')
                    && let Some(end) = rest.find(')')
                {
                    rest[end + 1..].trim_start()
                } else {
                    rest
                };
                if starts_with_sym(after_recv) {
                    return true;
                }
            }
            if let Some(rest) = trimmed.strip_prefix("type ")
                && starts_with_sym(rest)
            {
                return true;
            }
            false
        }
    }
}

fn clip_snippet(line: &str) -> String {
    let trimmed = line.trim();
    if trimmed.len() <= 160 {
        return trimmed.to_string();
    }
    let mut end = 160usize;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &trimmed[..end])
}

fn is_test_filename(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with("tests/")
        || lower.contains("/tests/")
        || lower.ends_with("_test.rs")
        || lower.ends_with("_test.go")
        || lower.ends_with("_test.py")
        || lower.contains("/test_")
        || lower.starts_with("test_")
        || lower.ends_with(".test.ts")
        || lower.ends_with(".test.tsx")
        || lower.ends_with(".test.js")
        || lower.ends_with(".test.jsx")
        || lower.ends_with(".spec.ts")
        || lower.ends_with(".spec.tsx")
        || lower.ends_with(".spec.js")
        || lower.ends_with(".spec.jsx")
}

fn find_rust_crate_for_file(root: &Path, rel_path: &str) -> Option<String> {
    let abs = root.join(rel_path);
    let mut cursor = abs.parent();
    while let Some(dir) = cursor {
        let manifest = dir.join("Cargo.toml");
        if manifest.is_file()
            && let Ok(content) = fs::read_to_string(&manifest)
        {
            let mut in_package = false;
            for raw in content.lines() {
                let line = raw.split('#').next().unwrap_or("").trim();
                if line.starts_with('[') {
                    in_package = line == "[package]";
                    continue;
                }
                if in_package
                    && let Some((k, v)) = line.split_once('=')
                    && k.trim() == "name"
                {
                    let pkg = v.trim().trim_matches('"').trim_matches('\'').trim();
                    if !pkg.is_empty() {
                        return Some(pkg.to_string());
                    }
                }
            }
        }
        if dir == root {
            break;
        }
        cursor = dir.parent();
    }
    None
}

fn suggest_test_command(root: &Path, rel_path: &str, symbol: Option<&str>) -> Option<String> {
    if rel_path.ends_with(".rs") {
        let crate_name = find_rust_crate_for_file(root, rel_path);
        let filter = symbol
            .filter(|s| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            .map(|s| format!(" {s}"))
            .unwrap_or_default();
        return Some(match crate_name {
            Some(pkg) => format!("cargo test -p {pkg}{filter}"),
            None => format!("cargo test{filter}"),
        });
    }
    if rel_path.ends_with(".py") {
        return Some(format!("pytest -q {rel_path}"));
    }
    if rel_path.ends_with(".go") {
        let pkg_dir = Path::new(rel_path)
            .parent()
            .and_then(|p| p.to_str())
            .filter(|s| !s.is_empty())
            .map(|s| format!("./{s}"))
            .unwrap_or_else(|| "./...".to_string());
        return Some(format!("go test {pkg_dir}"));
    }
    if rel_path.ends_with(".ts")
        || rel_path.ends_with(".tsx")
        || rel_path.ends_with(".js")
        || rel_path.ends_with(".jsx")
        || rel_path.ends_with(".mjs")
    {
        if root.join("vitest.config.ts").is_file() || root.join("vitest.config.js").is_file() {
            return Some(format!("npx vitest run {rel_path}"));
        }
        return Some(format!("node --test {rel_path}"));
    }
    None
}

/// Compute symbol definitions, call sites, reverse dependency blast radius, and targeted test commands.
pub fn analyze_impact(
    root: &Path,
    target_path: Option<&Path>,
    symbol: Option<&str>,
    depth: usize,
    limit: usize,
    exec: &ExecutionOptions,
) -> Result<ImpactReport, String> {
    if symbol.is_none() && target_path.is_none() {
        return Err("`code_impact` requires at least `symbol` or `path`".into());
    }
    let rel_target_norm = if let Some(tp) = target_path {
        if !tp.exists() {
            return Err("impact path does not exist".into());
        }
        let rel = tp
            .strip_prefix(root)
            .map_err(|_| "impact path is outside the project")?;
        let text = rel
            .to_str()
            .ok_or_else(|| "impact path must be valid UTF-8".to_string())?
            .replace('\\', "/");
        if text == "." {
            None
        } else {
            Some(text)
        }
    } else {
        None
    };

    let graph = build_code_graph(root, root, None, MAX_IMPACT_GRAPH_FILES, exec)?;
    let project = recode_ffi::open_directory(root)
        .map_err(|_| "cannot open the project directory without following links")?;

    let mut walk = WalkBuilder::new(root);
    walk.follow_links(false)
        .require_git(false)
        .max_depth(Some(32))
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_type().is_some_and(|ft| ft.is_dir())
                && let Some(name) = entry.file_name().to_str()
            {
                return !matches!(
                    name,
                    ".recode" | "node_modules" | "target" | "dist" | "build" | ".venv" | "__pycache__"
                );
            }
            true
        })
        .sort_by_file_path(|left, right| left.cmp(right));

    let start = Instant::now();
    let mut definitions = Vec::new();
    let mut callers = Vec::new();
    let mut cfg_test_files = BTreeSet::new();
    let mut all_source_files = BTreeSet::new();
    let mut scanned_files = 0usize;
    let mut truncated = graph.truncated;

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
        if exec
            .read_allowed
            .as_ref()
            .is_some_and(|allowed| !allowed(entry.path()))
        {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(root) else {
            continue;
        };
        let Some(relative_text) = relative.to_str() else {
            continue;
        };
        if !recode_tape::redact::scan(&Value::String(relative_text.to_owned())).is_empty() {
            continue;
        }
        if scanned_files >= MAX_IMPACT_GRAPH_FILES {
            truncated = true;
            break;
        }
        let Ok(file) = crate::files::open_relative_file(&project, relative) else {
            continue;
        };
        if file
            .metadata()
            .map_or(true, |m| !m.is_file() || m.len() > MAX_FILE_BYTES)
        {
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
        let rel_norm = relative_text.replace('\\', "/");
        all_source_files.insert(rel_norm.clone());

        let scope_match = rel_target_norm.as_ref().is_none_or(|tp| {
            rel_norm == *tp || rel_norm.starts_with(&format!("{tp}/"))
        });

        for (idx, line) in redacted.lines().enumerate() {
            let trimmed = line.trim();
            if lang == Lang::Rust && trimmed.contains("#[cfg(test)]") {
                cfg_test_files.insert(rel_norm.clone());
            }
            let Some(sym) = symbol else {
                continue;
            };
            if is_comment_line(trimmed, lang) || !contains_word(line, sym) {
                continue;
            }
            if is_definition_line(trimmed, sym, lang) && scope_match {
                if definitions.len() < limit {
                    definitions.push(SymbolLocation {
                        path: rel_norm.clone(),
                        line: idx + 1,
                        snippet: clip_snippet(line),
                    });
                }
            } else if callers.len() < limit {
                callers.push(SymbolLocation {
                    path: rel_norm.clone(),
                    line: idx + 1,
                    snippet: clip_snippet(line),
                });
            }
        }
    }

    // Build reverse dependency map: target -> Vec<importer>
    let mut reverse_edges: HashMap<String, BTreeSet<String>> = HashMap::new();
    for edge in &graph.edges {
        reverse_edges
            .entry(edge.to.clone())
            .or_default()
            .insert(edge.from.clone());
    }

    let mut seeds = BTreeSet::new();
    if let Some(tp) = rel_target_norm.as_deref() {
        if all_source_files.contains(tp) {
            seeds.insert(tp.to_string());
        } else {
            let prefix = format!("{tp}/");
            for path in &all_source_files {
                if path.starts_with(&prefix) {
                    seeds.insert(path.clone());
                }
            }
        }
    }
    for def in &definitions {
        seeds.insert(def.path.clone());
    }

    let max_depth = depth.clamp(1, 3);
    let mut visited: BTreeMap<String, usize> = BTreeMap::new();
    let mut queue = VecDeque::new();
    for seed in &seeds {
        visited.insert(seed.clone(), 0);
        queue.push_back((seed.clone(), 0usize));
    }

    let mut dependent_files = Vec::new();
    while let Some((node, dist)) = queue.pop_front() {
        if dist >= max_depth {
            continue;
        }
        if let Some(importers) = reverse_edges.get(&node) {
            for importer in importers {
                if !visited.contains_key(importer) {
                    let next_dist = dist + 1;
                    visited.insert(importer.clone(), next_dist);
                    if dependent_files.len() < limit {
                        dependent_files.push(importer.clone());
                    }
                    queue.push_back((importer.clone(), next_dist));
                }
            }
        }
    }

    let mut test_candidates = BTreeSet::new();
    for file in seeds
        .iter()
        .chain(dependent_files.iter())
        .chain(callers.iter().map(|c| &c.path))
    {
        if is_test_filename(file) || cfg_test_files.contains(file) {
            test_candidates.insert(file.clone());
        }
    }
    // Also surface matching Rust/Py/JS integration tests that directly import any seed path or symbol.
    if let Some(sym) = symbol {
        for loc in &callers {
            if is_test_filename(&loc.path) {
                test_candidates.insert(loc.path.clone());
            }
        }
        if test_candidates.is_empty() {
            for def in &definitions {
                if cfg_test_files.contains(&def.path) || is_test_filename(&def.path) {
                    test_candidates.insert(def.path.clone());
                }
            }
        }
        let _ = sym;
    }

    let mut suggested_cmds = BTreeSet::new();
    for test_file in test_candidates.iter().take(12) {
        if let Some(cmd) = suggest_test_command(root, test_file, symbol) {
            suggested_cmds.insert(cmd);
        }
    }

    Ok(ImpactReport {
        symbol: symbol.map(str::to_owned),
        target_path: rel_target_norm,
        definitions,
        callers,
        dependent_files,
        suggested_tests: suggested_cmds.into_iter().collect(),
        scanned_files,
        truncated,
    })
}

pub(crate) fn code_impact(
    opts: &ImpactOptions,
    path: &Path,
    root: &Path,
    exec: &ExecutionOptions,
) -> ToolOutput {
    let target = if opts.has_explicit_path {
        Some(path)
    } else {
        None
    };
    match code_impact_inner(opts, target, root, exec) {
        Ok((text, report)) => ToolOutput::ok(text).with_data(json!({ "impact": report })),
        Err(err) => ToolOutput::error(err),
    }
}

fn code_impact_inner(
    opts: &ImpactOptions,
    target_path: Option<&Path>,
    root: &Path,
    exec: &ExecutionOptions,
) -> Result<(String, ImpactReport), String> {
    let report = analyze_impact(
        root,
        target_path,
        opts.symbol.as_deref(),
        opts.depth,
        opts.limit,
        exec,
    )?;

    let mut lines = Vec::new();
    let subject = match (&report.symbol, &report.target_path) {
        (Some(s), Some(p)) => format!("symbol `{s}` scoped to `{p}`"),
        (Some(s), None) => format!("symbol `{s}`"),
        (None, Some(p)) => format!("path `{p}`"),
        (None, None) => "workspace".to_string(),
    };
    lines.push(format!(
        "Semantic Impact Oracle ({subject}): {} def(s), {} caller(s), {} dependent file(s), {} suggested test(s) [scanned {} files{}]",
        report.definitions.len(),
        report.callers.len(),
        report.dependent_files.len(),
        report.suggested_tests.len(),
        report.scanned_files,
        if report.truncated { ", truncated" } else { "" }
    ));

    if !report.definitions.is_empty() {
        lines.push(String::new());
        lines.push("Definitions:".to_string());
        for def in &report.definitions {
            lines.push(format!(
                "- {}:{}: {}",
                encode_display_text(&def.path)?,
                def.line,
                encode_display_text(&def.snippet)?
            ));
        }
    }

    if !report.callers.is_empty() {
        lines.push(String::new());
        lines.push("Callers / References:".to_string());
        for caller in &report.callers {
            lines.push(format!(
                "- {}:{}: {}",
                encode_display_text(&caller.path)?,
                caller.line,
                encode_display_text(&caller.snippet)?
            ));
        }
    }

    if !report.dependent_files.is_empty() {
        lines.push(String::new());
        lines.push("Transitive Dependents:".to_string());
        for dep in &report.dependent_files {
            lines.push(format!("- {}", encode_display_text(dep)?));
        }
    }

    if !report.suggested_tests.is_empty() {
        lines.push(String::new());
        lines.push("Suggested Tests:".to_string());
        for cmd in &report.suggested_tests {
            lines.push(format!("- {}", encode_display_text(cmd)?));
        }
    }

    let mut out = lines.join("\n");
    if out.len() > MAX_OUTPUT_BYTES {
        let mut end = MAX_OUTPUT_BYTES;
        while end > 0 && !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out.push_str("\n[output truncated at 24 KiB]");
    }
    Ok((out, report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn impact_finds_definitions_callers_dependents_and_tests_in_rust_and_ts() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("tests")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"impact-demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            root.join("src/lib.rs"),
            "mod helper;\nmod service;\npub fn entry() -> i32 { service::run_flow() }\n",
        )
        .unwrap();
        fs::write(
            root.join("src/helper.rs"),
            "pub fn compute_token(x: i32) -> i32 { x + 1 }\n",
        )
        .unwrap();
        fs::write(
            root.join("src/service.rs"),
            "use crate::helper::compute_token;\npub fn run_flow() -> i32 { compute_token(41) }\n",
        )
        .unwrap();
        fs::write(
            root.join("tests/integration_test.rs"),
            "#[test]\nfn test_compute_token_flow() { let _ = compute_token(1); }\n",
        )
        .unwrap();

        let report = analyze_impact(
            root,
            None,
            Some("compute_token"),
            2,
            40,
            &ExecutionOptions::default(),
        )
        .unwrap();

        assert_eq!(report.definitions.len(), 1);
        assert_eq!(report.definitions[0].path, "src/helper.rs");
        assert!(
            report
                .callers
                .iter()
                .any(|c| c.path == "src/service.rs")
        );
        assert!(
            report
                .dependent_files
                .iter()
                .any(|d| d == "src/service.rs")
        );
        assert!(
            report
                .suggested_tests
                .iter()
                .any(|t| t.contains("cargo test -p impact-demo compute_token"))
        );

        // Verify TS support in the same project tree
        fs::create_dir_all(root.join("web")).unwrap();
        fs::write(
            root.join("web/math.ts"),
            "export function calcTotal(a: number) { return a * 2; }\n",
        )
        .unwrap();
        fs::write(
            root.join("web/page.test.ts"),
            "import { calcTotal } from './math';\nconst v = calcTotal(3);\n",
        )
        .unwrap();
        let ts_report = analyze_impact(
            root,
            None,
            Some("calcTotal"),
            2,
            40,
            &ExecutionOptions::default(),
        )
        .unwrap();
        assert_eq!(ts_report.definitions.len(), 1);
        assert_eq!(ts_report.definitions[0].path, "web/math.ts");
        assert!(ts_report.callers.iter().any(|c| c.path == "web/page.test.ts"));
        assert!(
            ts_report
                .suggested_tests
                .iter()
                .any(|t| t.contains("web/page.test.ts"))
        );
    }

    #[test]
    fn impact_path_only_traces_transitive_importers() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("pkg")).unwrap();
        fs::write(root.join("pkg/base.py"), "VALUE = 42\n").unwrap();
        fs::write(root.join("pkg/mid.py"), "from .base import VALUE\n").unwrap();
        fs::write(root.join("pkg/top.py"), "from .mid import VALUE\n").unwrap();

        let report = analyze_impact(
            root,
            Some(&root.join("pkg/base.py")),
            None,
            2,
            40,
            &ExecutionOptions::default(),
        )
        .unwrap();
        assert!(report.dependent_files.iter().any(|p| p == "pkg/mid.py"));
        assert!(report.dependent_files.iter().any(|p| p == "pkg/top.py"));
    }

    #[test]
    fn impact_rejects_empty_symbol_and_missing_path() {
        let empty = serde_json::Map::new();
        assert!(ImpactOptions::parse(&empty).is_err());

        let mut blank_sym = serde_json::Map::new();
        blank_sym.insert("symbol".into(), Value::String("   ".into()));
        assert!(ImpactOptions::parse(&blank_sym).is_err());

        let dir = tempdir().unwrap();
        let missing = dir.path().join("does_not_exist.rs");
        let err = analyze_impact(
            dir.path(),
            Some(&missing),
            None,
            2,
            40,
            &ExecutionOptions::default(),
        )
        .unwrap_err();
        assert!(err.contains("does not exist"));
    }
}
