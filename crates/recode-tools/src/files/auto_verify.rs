//! Post-edit lightweight syntax checks and cached direct-dependent impact hints.

use crate::command::ExecutionOptions;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(super) struct AutoVerifyResult {
    pub(super) text: Option<String>,
    pub(super) data: Option<Value>,
}

fn shell_quote_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut quoted = String::with_capacity(raw.len() + 2);
    quoted.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

fn extract_command_diagnostics(raw: &str) -> String {
    let body = raw
        .split_once("--- stdout ---\n")
        .map(|(_, rest)| rest)
        .unwrap_or(raw);
    let mut lines = Vec::new();
    for part in body.split("\n--- stderr ---\n") {
        let trimmed = part.trim();
        if !trimmed.is_empty()
            && trimmed != "[output omitted because capture was incomplete before secret redaction]"
        {
            lines.push(trimmed);
        }
    }
    let joined = lines.join("\n");
    const MAX_DIAG_BYTES: usize = 4096;
    if joined.len() <= MAX_DIAG_BYTES {
        return joined;
    }
    let mut cut = MAX_DIAG_BYTES;
    while !joined.is_char_boundary(cut) {
        cut -= 1;
    }
    format!(
        "{}\n[auto-verify diagnostics truncated at 4 KiB]",
        &joined[..cut]
    )
}

fn run_single_auto_check(
    kind: &str,
    command: &str,
    root: &Path,
    options: &ExecutionOptions,
) -> Option<(String, bool, Option<String>)> {
    let mut check_options = options.clone();
    check_options.skip_shell_change_report = true;
    let out = crate::command::run_command(command, root, root, 8_000, &check_options);
    let timed_out = out.data.get("timed_out").and_then(Value::as_bool) == Some(true);
    let exit_code = out.data.get("exit_code").and_then(Value::as_i64);
    let outcome_unknown = out.data.get("outcome_unknown").and_then(Value::as_bool) == Some(true);
    if timed_out || outcome_unknown || exit_code == Some(127) {
        return None;
    }
    if !out.is_error {
        return Some((kind.to_owned(), true, None));
    }
    let text = out.text();
    let diag = extract_command_diagnostics(&text);
    if kind == "rust" && (diag.contains("--offline") || diag.contains("as a cache miss")) {
        return None;
    }
    let msg = if diag.is_empty() {
        format!("exit code {}", exit_code.unwrap_or(-1))
    } else {
        diag
    };
    Some((kind.to_owned(), false, Some(msg)))
}

pub(super) fn run_auto_verify_paths(
    root: &Path,
    relative_paths: &[PathBuf],
    options: &ExecutionOptions,
) -> AutoVerifyResult {
    if options.booth == crate::Booth::Vm
        || (options.booth == crate::Booth::Required && options.launcher.is_none())
    {
        return AutoVerifyResult {
            text: None,
            data: None,
        };
    }
    let mut py_files = Vec::new();
    let mut js_files = Vec::new();
    let mut ts_files = Vec::new();
    let mut go_dirs = std::collections::BTreeSet::new();
    let mut has_rs = false;
    for relative in relative_paths {
        let Some(ext) = relative.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        if ext == "py" && py_files.len() < 8 {
            py_files.push(shell_quote_path(relative));
        } else if matches!(ext, "js" | "mjs" | "cjs") && js_files.len() < 8 {
            js_files.push(shell_quote_path(relative));
        } else if matches!(ext, "ts" | "tsx") && ts_files.len() < 8 {
            ts_files.push(shell_quote_path(relative));
        } else if ext == "go" && go_dirs.len() < 4 {
            let dir = relative
                .parent()
                .and_then(|p| p.to_str())
                .filter(|s| !s.is_empty() && *s != ".")
                .map(|s| format!("./{}", s.replace('\\', "/")))
                .unwrap_or_else(|| ".".to_string());
            go_dirs.insert(shell_quote_path(Path::new(&dir)));
        } else if ext == "rs" {
            has_rs = true;
        }
    }
    let mut checks = Vec::new();
    let has_tool = crate::graph_cache::tool_on_path;
    if !py_files.is_empty() && has_tool("python3") {
        let joined_py = py_files.join(" ");
        let cmd = format!(
            "python3 -B -c 'import ast, sys\nfor p in sys.argv[1:]:\n    with open(p, \"rb\") as f:\n        ast.parse(f.read(), p)' {joined_py}"
        );
        if let Some(res) = run_single_auto_check("python", &cmd, root, options) {
            let py_ok = res.1;
            checks.push(res);
            if py_ok && has_tool("ruff") {
                let ruff_cmd = format!(
                    "ruff check --no-cache --select F821,F401 --output-format concise {joined_py}"
                );
                if let Some(ruff_res) =
                    run_single_auto_check("python-ruff", &ruff_cmd, root, options)
                {
                    checks.push(ruff_res);
                }
            }
        }
    }
    if !js_files.is_empty() && has_tool("node") {
        let cmd = js_files
            .iter()
            .map(|p| format!("node --check {p}"))
            .collect::<Vec<_>>()
            .join(" && ");
        if let Some(res) = run_single_auto_check("javascript", &cmd, root, options) {
            checks.push(res);
        }
    }
    if !ts_files.is_empty()
        && root.join("tsconfig.json").is_file()
        && (root.join("node_modules/.bin/tsc").is_file() || has_tool("tsc"))
    {
        let cmd = "if [ -x ./node_modules/.bin/tsc ]; then ./node_modules/.bin/tsc --noEmit --pretty false; else tsc --noEmit --pretty false; fi";
        if let Some(res) = run_single_auto_check("typescript", cmd, root, options) {
            checks.push(res);
        }
    }
    if !go_dirs.is_empty() && root.join("go.mod").is_file() && has_tool("go") {
        let pkgs: Vec<String> = go_dirs.into_iter().collect();
        let cmd = format!("go vet {}", pkgs.join(" "));
        if let Some(res) = run_single_auto_check("go", &cmd, root, options) {
            checks.push(res);
        }
    }
    if has_rs && root.join("Cargo.toml").is_file() && has_tool("cargo") {
        let packages = detect_touched_cargo_packages(root, relative_paths);
        let cmd = if (1..=4).contains(&packages.len()) {
            let pkg_flags = packages
                .iter()
                .map(|pkg| format!("-p {pkg}"))
                .collect::<Vec<_>>()
                .join(" ");
            format!("cargo check {pkg_flags} --quiet --offline --message-format=short")
        } else {
            "cargo check --quiet --offline --message-format=short".to_string()
        };
        if let Some(res) = run_single_auto_check("rust", &cmd, root, options) {
            checks.push(res);
        }
    }

    let mut direct_dependents = std::collections::BTreeSet::new();
    let has_code_path = relative_paths
        .iter()
        .any(|p| crate::graph::detect_lang(p).is_some());
    if has_code_path
        && relative_paths.len() <= 4
        && let Ok(graph) = crate::graph::build_code_graph(root, root, None, 250, options)
    {
        let touched_norm: std::collections::HashSet<String> = relative_paths
            .iter()
            .filter_map(|p| p.to_str().map(|s| s.replace('\\', "/")))
            .collect();
        for edge in &graph.edges {
            if touched_norm.contains(&edge.to) && !touched_norm.contains(&edge.from) {
                direct_dependents.insert(edge.from.clone());
                if direct_dependents.len() >= 6 {
                    break;
                }
            }
        }
    }

    if checks.is_empty() && direct_dependents.is_empty() {
        return AutoVerifyResult {
            text: None,
            data: None,
        };
    }
    let mut ok_kinds = Vec::new();
    let mut sections = Vec::new();
    let mut report = Vec::new();
    for (kind, passed, diag) in checks {
        if passed {
            ok_kinds.push(kind.clone());
            report.push(json!({"check": kind, "ok": true}));
        } else {
            let text = diag.unwrap_or_default();
            sections.push(format!("Auto-verify diagnostics ({kind}):\n{text}"));
            report.push(json!({"check": kind, "ok": false, "diagnostics": text}));
        }
    }
    if !ok_kinds.is_empty() {
        sections.insert(0, format!("Auto-verify: ok ({})", ok_kinds.join(", ")));
    }
    if !direct_dependents.is_empty() {
        let deps_list: Vec<String> = direct_dependents.into_iter().collect();
        sections.push(format!(
            "Impact hint: direct dependents: {} (run code_impact or targeted tests)",
            deps_list.join(", ")
        ));
    }
    AutoVerifyResult {
        text: Some(sections.join("\n\n")),
        data: if report.is_empty() {
            None
        } else {
            Some(Value::Array(report))
        },
    }
}

pub(super) fn detect_touched_cargo_packages(
    root: &Path,
    relative_paths: &[PathBuf],
) -> Vec<String> {
    let Ok(root_manifest) = std::fs::read_to_string(root.join("Cargo.toml")) else {
        return Vec::new();
    };
    if !root_manifest
        .lines()
        .any(|line| line.trim() == "[workspace]")
    {
        return Vec::new();
    }
    let mut packages = std::collections::BTreeSet::new();
    for relative in relative_paths {
        if relative.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let abs = root.join(relative);
        let mut cursor = abs.parent();
        while let Some(dir) = cursor {
            if !dir.starts_with(root) {
                break;
            }
            let manifest = dir.join("Cargo.toml");
            if manifest.is_file()
                && let Ok(text) = std::fs::read_to_string(&manifest)
                && let Some(pkg) = parse_cargo_package_name(&text)
            {
                packages.insert(pkg);
                break;
            }
            if dir == root {
                break;
            }
            cursor = dir.parent();
        }
    }
    packages.into_iter().collect()
}

fn parse_cargo_package_name(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for raw in manifest.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package
            && let Some((key, val)) = line.split_once('=')
            && key.trim() == "name"
        {
            let cleaned = val.trim().trim_matches('"').trim_matches('\'').trim();
            if !cleaned.is_empty()
                && cleaned
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}
