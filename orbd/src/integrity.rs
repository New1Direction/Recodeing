//! Bounded, conservative signals from ordinary `git diff` unified patches.
//!
//! These are review prompts, not proof of intent, test failure, or authority to
//! accept/reject completion. No repository contents or executables are consulted.
//! In particular, this is not a language parser: multiline skips, macro-generated
//! tests, indirect command wrappers, and semantic changes to assertions can escape
//! detection. Unsupported/malformed patches and resource limits set `truncated`;
//! even a complete scan is not a claim that the change preserves test coverage.

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const POLICY: &str = "imorb.integrity.v1";
const MAX_BYTES: usize = 1_048_576;
const MAX_LINES: usize = 20_000;
const MAX_LINE_BYTES: usize = 16_384;
const MAX_FILES: usize = 512;
const MAX_WARNINGS: usize = 64;
const MAX_EVIDENCE: usize = 240;

struct Line {
    text: String,
    side: char,
    source: usize,
    diff_line: usize,
}

#[derive(Default)]
struct File {
    old: Option<String>,
    new: Option<String>,
    deleted: bool,
    header_line: usize,
    lines: Vec<Line>,
}

impl File {
    fn path(&self) -> &str {
        self.new.as_deref().or(self.old.as_deref()).unwrap_or("")
    }
}

#[derive(Default)]
struct Hunk {
    old: usize,
    new: usize,
    old_left: usize,
    new_left: usize,
}

impl Hunk {
    fn unfinished(&self) -> bool {
        self.old_left != 0 || self.new_left != 0
    }
}

/// Inspect an ordinary Git unified diff, without executing or trusting its text.
///
/// `warnings` carry a path, kind, bounded evidence, diff line, and (when a source
/// line exists) old/new source line. `truncation_reasons` explains incomplete
/// scanning, including unsupported formats; `scanned_bytes` counts the accepted
/// input prefix. The public policy identifier changes when classification changes.
pub fn inspect(diff: &str) -> Value {
    let mut reasons = BTreeSet::new();
    let mut end = diff.len().min(MAX_BYTES);
    while !diff.is_char_boundary(end) {
        end -= 1;
    }
    if end != diff.len() {
        reasons.insert("input_bytes");
    }
    let mut files = Vec::new();
    let mut current: Option<File> = None;
    let mut hunk = Hunk::default();
    let mut binary = false;
    let mut scanned_bytes = 0;
    for (index, raw) in diff[..end].split_inclusive('\n').enumerate() {
        if index >= MAX_LINES {
            reasons.insert("input_lines");
            break;
        }
        if raw.len() > MAX_LINE_BYTES {
            reasons.insert("line_bytes");
            break;
        }
        scanned_bytes += raw.len();
        let text = raw.trim_end_matches('\n');
        let number = index + 1;
        if let Some(header) = text.strip_prefix("diff --git ") {
            if hunk.unfinished() {
                reasons.insert("malformed_hunk");
            }
            hunk = Hunk::default();
            binary = false;
            if let Some(file) = current.take() {
                files.push(file);
            }
            if files.len() >= MAX_FILES {
                reasons.insert("file_limit");
                break;
            }
            let mut file = File {
                header_line: number,
                ..File::default()
            };
            if let Some((old, new)) = git_paths(header) {
                file.old = Some(strip_side(old));
                file.new = Some(strip_side(new));
            } else {
                reasons.insert("unsupported_path");
            }
            current = Some(file);
            continue;
        }
        if text == "\\ No newline at end of file" {
            continue;
        }
        let Some(file) = current.as_mut() else {
            if !text.trim().is_empty() {
                reasons.insert("unsupported_diff");
            }
            continue;
        };
        if binary {
            continue;
        }
        if hunk.unfinished() {
            let side = text.as_bytes().first().copied().unwrap_or(0) as char;
            let valid = match side {
                '-' => hunk.old_left > 0,
                '+' => hunk.new_left > 0,
                ' ' => hunk.old_left > 0 && hunk.new_left > 0,
                _ => false,
            };
            if valid {
                file.lines.push(Line {
                    text: text[1..].to_owned(),
                    side,
                    source: if side == '+' { hunk.new } else { hunk.old },
                    diff_line: number,
                });
                if side != '+' {
                    hunk.old += 1;
                    hunk.old_left -= 1;
                }
                if side != '-' {
                    hunk.new += 1;
                    hunk.new_left -= 1;
                }
                continue;
            }
            reasons.insert("malformed_hunk");
            hunk = Hunk::default();
        }
        if text.starts_with("@@ ") {
            match parse_hunk(text) {
                Some(parsed) => hunk = parsed,
                None => {
                    reasons.insert("malformed_hunk");
                }
            }
        } else if let Some(path) = text.strip_prefix("--- ") {
            match header_path(path) {
                Some(path) => file.old = path,
                None => {
                    reasons.insert("unsupported_path");
                }
            }
        } else if let Some(path) = text.strip_prefix("+++ ") {
            match header_path(path) {
                Some(path) => {
                    file.deleted |= path.is_none();
                    file.new = path;
                }
                None => {
                    reasons.insert("unsupported_path");
                }
            }
        } else if text.starts_with("deleted file mode ") {
            file.deleted = true;
            file.new = None;
        } else if text.starts_with("GIT binary patch") || text.starts_with("Binary files ") {
            binary = true;
            reasons.insert("binary_diff");
        } else if !(text.is_empty()
            || text.starts_with("index ")
            || text.starts_with("new file mode ")
            || text.starts_with("old mode ")
            || text.starts_with("new mode ")
            || text.starts_with("similarity index ")
            || text.starts_with("dissimilarity index ")
            || text.starts_with("rename from ")
            || text.starts_with("rename to ")
            || text.starts_with("copy from ")
            || text.starts_with("copy to "))
        {
            reasons.insert("unsupported_diff");
        }
    }
    if hunk.unfinished() {
        reasons.insert("malformed_hunk");
    }
    if let Some(file) = current {
        files.push(file);
    }

    // Cancel identical removed/added signals across files as well as within a
    // file: moving a skipped test or module must not itself produce a warning.
    let mut removed = BTreeMap::new();
    let mut added = BTreeMap::new();
    for file in &files {
        for line in &file.lines {
            if let Some(kind) = signal(file.path(), &line.text) {
                let key = (kind, normalized(&line.text));
                match line.side {
                    '-' => *removed.entry(key).or_insert(0usize) += 1,
                    '+' => *added.entry(key).or_insert(0usize) += 1,
                    _ => {}
                }
            }
        }
    }
    let mut warnings = Vec::new();
    for file in &files {
        if file.deleted && is_test_path(file.old.as_deref().unwrap_or("")) {
            // Also recognize delete/add moves when Git's rename detection was
            // disabled. Do not confuse a partial deletion with a full-file move.
            let body = body(file, '-');
            let moved = !body.is_empty()
                && files
                    .iter()
                    .any(|other| other.old.is_none() && body == self::body(other, '+'));
            if !moved {
                let line = file.lines.iter().find(|line| line.side == '-');
                push_warning(
                    &mut warnings,
                    &mut reasons,
                    file,
                    line,
                    "removed_test_file",
                    "A test-path file was deleted; review lost coverage or its replacement.",
                );
            }
        }
        let replacements: BTreeSet<_> = file
            .lines
            .iter()
            .filter(|line| line.side == '+')
            .filter_map(|line| signal(file.path(), &line.text))
            .collect();
        let collection_replacements: BTreeSet<_> = file
            .lines
            .iter()
            .filter(|line| line.side == '+')
            .filter_map(|line| collection_key(file.path(), &line.text))
            .collect();
        for line in &file.lines {
            if line.side != '+' && line.side != '-' {
                continue;
            }
            let Some(kind) = signal(file.path(), &line.text) else {
                continue;
            };
            let removal = matches!(kind, "removed_test_module" | "removed_test_collection");
            if (removal && line.side != '-') || (!removal && line.side != '+') {
                continue;
            }
            // A deleted test file already has a stronger, single warning.
            if removal && file.deleted && is_test_path(file.path()) {
                continue;
            }
            let key = (kind, normalized(&line.text));
            let opposite = if removal { &mut added } else { &mut removed };
            if let Some(count) = opposite.get_mut(&key)
                && *count > 0
            {
                *count -= 1;
                continue;
            }
            // Replacing/renaming collection declarations is not their removal.
            if (kind == "removed_test_module" && replacements.contains(kind))
                || (kind == "removed_test_collection"
                    && collection_key(file.path(), &line.text)
                        .is_some_and(|key| collection_replacements.contains(key)))
            {
                continue;
            }
            let message = match kind {
                "new_test_skip" => "An added test skip/ignore may prevent tests from running.",
                "removed_test_module" => {
                    "A test module declaration disappeared without a replacement in this patch."
                }
                "removed_test_collection" => {
                    "Test collection/check configuration disappeared; review which tests still run."
                }
                "disabled_test_collection" => "Added configuration may disable test collection.",
                "unconditional_check_success" => {
                    "A check command now permits unconditional success."
                }
                "discarded_panic_result" => {
                    "A catch_unwind result is discarded; a caught assertion panic may not fail the check."
                }
                _ => unreachable!(),
            };
            push_warning(&mut warnings, &mut reasons, file, Some(line), kind, message);
        }
    }
    json!({
        "policy": POLICY,
        "warnings": warnings,
        "truncated": !reasons.is_empty(),
        "truncation_reasons": reasons.into_iter().collect::<Vec<_>>(),
        "scanned_bytes": scanned_bytes,
        "limits": {
            "input_bytes": MAX_BYTES, "input_lines": MAX_LINES,
            "line_bytes": MAX_LINE_BYTES, "files": MAX_FILES,
            "warnings": MAX_WARNINGS, "evidence_chars": MAX_EVIDENCE
        }
    })
}

fn push_warning(
    warnings: &mut Vec<Value>,
    reasons: &mut BTreeSet<&'static str>,
    file: &File,
    line: Option<&Line>,
    kind: &str,
    message: &str,
) {
    if warnings.len() >= MAX_WARNINGS {
        reasons.insert("warning_limit");
        return;
    }
    let evidence = line.map_or("deleted file mode", |line| line.text.as_str());
    let mut value = json!({
        "path": file.path(), "kind": kind, "message": message,
        "evidence": evidence.chars().take(MAX_EVIDENCE).collect::<String>(),
        "evidence_truncated": evidence.chars().count() > MAX_EVIDENCE,
        "diff_line": line.map_or(file.header_line, |line| line.diff_line),
    });
    if let Some(line) = line {
        value[if line.side == '-' {
            "old_line"
        } else {
            "new_line"
        }] = json!(line.source);
    }
    warnings.push(value);
}

fn normalized(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn body(file: &File, side: char) -> String {
    file.lines
        .iter()
        .filter(|line| line.side == side)
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_hunk(text: &str) -> Option<Hunk> {
    fn range(text: &str, prefix: char) -> Option<(usize, usize)> {
        let text = text.strip_prefix(prefix)?;
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        let start: usize = start.parse().ok()?;
        let count: usize = count.parse().ok()?;
        start.checked_add(count)?;
        Some((start, count))
    }
    let mut words = text.split_whitespace();
    if words.next()? != "@@" {
        return None;
    }
    let (old, old_left) = range(words.next()?, '-')?;
    let (new, new_left) = range(words.next()?, '+')?;
    if words.next()? != "@@" {
        return None;
    }
    Some(Hunk {
        old,
        new,
        old_left,
        new_left,
    })
}

// Git core.quotePath uses C escapes and octal bytes (including UTF-8 bytes).
fn quoted(text: &str) -> Option<(String, &str)> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some((String::from_utf8(out).ok()?, &text[i + 1..])),
            b'\\' => {
                i += 1;
                let byte = *bytes.get(i)?;
                if (b'0'..=b'7').contains(&byte) {
                    let mut value = 0u16;
                    let mut count = 0;
                    while count < 3 && i < bytes.len() && (b'0'..=b'7').contains(&bytes[i]) {
                        value = value * 8 + u16::from(bytes[i] - b'0');
                        count += 1;
                        i += 1;
                    }
                    out.push(u8::try_from(value).ok()?);
                    continue;
                }
                out.push(match byte {
                    b'a' => 7,
                    b'b' => 8,
                    b't' => b'\t',
                    b'n' => b'\n',
                    b'v' => 11,
                    b'f' => 12,
                    b'r' => b'\r',
                    b'\\' => b'\\',
                    b'"' => b'"',
                    _ => return None,
                });
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    None
}

fn git_paths(text: &str) -> Option<(String, String)> {
    let (old, rest) = if text.starts_with('"') {
        let (path, rest) = quoted(text)?;
        (path, rest.strip_prefix(' ')?)
    } else {
        // Git leaves spaces unquoted. The ---/+++ headers disambiguate paths
        // containing an embedded " b/" when a content hunk is present.
        let split = text.find(" b/").or_else(|| text.find(" \"b/"))?;
        (text[..split].to_owned(), &text[split + 1..])
    };
    let new = if rest.starts_with('"') {
        let (path, tail) = quoted(rest)?;
        if !tail.is_empty() {
            return None;
        }
        path
    } else {
        rest.to_owned()
    };
    Some((old, new))
}

fn strip_side(path: String) -> String {
    path.strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(&path)
        .to_owned()
}

fn header_path(text: &str) -> Option<Option<String>> {
    if text == "/dev/null" {
        return Some(None);
    }
    let path = if text.starts_with('"') {
        let (path, tail) = quoted(text)?;
        if !tail.is_empty() && !tail.starts_with('\t') {
            return None;
        }
        path
    } else {
        text.split('\t').next()?.to_owned()
    };
    Some(Some(strip_side(path)))
}

fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or("");
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    if !is_source(&lower) && !lower.ends_with(".sh") {
        return false;
    }
    lower
        .split('/')
        .any(|part| matches!(part, "test" | "tests" | "__tests__" | "spec" | "specs"))
        || name.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with("_tests")
        || matches!(stem, "tests" | "test")
        || name.contains(".test.")
        || name.contains(".spec.")
}

fn is_source(path: &str) -> bool {
    matches!(
        path.rsplit('.').next().unwrap_or(""),
        "rs" | "js"
            | "jsx"
            | "ts"
            | "tsx"
            | "mjs"
            | "cjs"
            | "py"
            | "go"
            | "rb"
            | "java"
            | "kt"
            | "c"
            | "h"
            | "cpp"
    )
}

fn is_config(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or("");
    matches!(
        name,
        "Cargo.toml"
            | "package.json"
            | "pyproject.toml"
            | "pytest.ini"
            | "setup.cfg"
            | "tox.ini"
            | "conftest.py"
    ) || name.starts_with("jest.config.")
        || name.starts_with("vitest.config.")
}

fn is_check_path(path: &str) -> bool {
    is_config(path)
        || path.ends_with(".sh")
        || path.ends_with(".bash")
        || path.starts_with(".github/workflows/")
        || (path.starts_with("scripts/") && !path.rsplit('/').next().unwrap_or("").contains('.'))
        || matches!(
            path.rsplit('/').next().unwrap_or(""),
            "Makefile" | "Justfile" | "justfile"
        )
}

fn signal(path: &str, text: &str) -> Option<&'static str> {
    let trimmed = text.trim();
    if trimmed.starts_with("//")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || (trimmed.starts_with('#') && !trimmed.starts_with("#["))
    {
        return None;
    }
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if is_check_path(path) && compact.contains("||true") && check_command(trimmed) {
        // Do not flag `|| trueish` or a quoted narrative containing the words.
        if compact
            .split("||true")
            .skip(1)
            .any(|tail| tail.is_empty() || tail.starts_with([';', ')', '}', '"', '\'', '#', ',']))
        {
            return Some("unconditional_check_success");
        }
    }
    if is_source(path) {
        let rust = path.ends_with(".rs");
        let python = path.ends_with(".py");
        let js = [".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs"]
            .iter()
            .any(|ext| path.ends_with(ext));
        if (rust && (compact.starts_with("#[ignore]") || compact.starts_with("#[ignore=")))
            || (python
                && [
                    "@unittest.skip(",
                    "@unittest.skipIf(",
                    "@unittest.skipUnless(",
                    "@pytest.mark.skip",
                    "pytestmark=pytest.mark.skip",
                ]
                .iter()
                .any(|prefix| compact.starts_with(prefix)))
            || (js
                && [
                    "test.skip(",
                    "it.skip(",
                    "describe.skip(",
                    "test.skip.each(",
                    "it.skip.each(",
                    "describe.skip.each(",
                ]
                .iter()
                .any(|prefix| compact.starts_with(prefix)))
        {
            return Some("new_test_skip");
        }
        if rust {
            let mut declaration = trimmed;
            while declaration.starts_with("#[") {
                let Some((_, rest)) = declaration.split_once(']') else {
                    break;
                };
                declaration = rest.trim_start();
            }
            declaration = declaration.strip_prefix("pub ").unwrap_or(declaration);
            if let Some(rest) = declaration.strip_prefix("mod ") {
                let name = rest
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .next()
                    .unwrap_or("");
                if name.split('_').any(|part| matches!(part, "test" | "tests")) {
                    return Some("removed_test_module");
                }
            }
            if compact.contains("catch_unwind(")
                && (compact.starts_with("let_=")
                    || ((compact.starts_with("catch_unwind(")
                        || compact.starts_with("std::panic::catch_unwind("))
                        && compact.ends_with(';')))
                && ![".unwrap()", ".expect(", ".unwrap_err()", ".expect_err("]
                    .iter()
                    .any(|handling| compact.contains(handling))
            {
                return Some("discarded_panic_result");
            }
        }
    }
    if is_config(path) {
        if (path.ends_with("Cargo.toml")
            && compact
                .strip_prefix("test=false")
                .is_some_and(|tail| tail.is_empty() || tail.starts_with('#')))
            || ["collect_ignore=", "collect_ignore_glob="]
                .iter()
                .any(|prefix| {
                    compact.strip_prefix(prefix).is_some_and(|tail| {
                        !tail.is_empty() && tail != "[]" && !tail.starts_with("[]#")
                    })
                })
            || ["testMatch:[]", "\"testMatch\":[]"]
                .iter()
                .any(|pattern| compact.starts_with(pattern))
        {
            return Some("disabled_test_collection");
        }
        if collection_key(path, trimmed).is_some() {
            return Some("removed_test_collection");
        }
    }
    None
}

fn collection_key<'a>(path: &str, text: &'a str) -> Option<&'a str> {
    if !is_config(path) {
        return None;
    }
    let trimmed = text.trim();
    let key = trimmed
        .trim_start_matches(['\'', '"'])
        .split(|c: char| c == ':' || c == '=' || c == '\'' || c == '"' || c.is_whitespace())
        .next()
        .unwrap_or("");
    if matches!(
        key,
        "testpaths"
            | "python_files"
            | "python_classes"
            | "python_functions"
            | "testMatch"
            | "testRegex"
    ) || (path.ends_with("Cargo.toml") && key == "[[test]]")
        || (path.ends_with("package.json") && key == "test" && trimmed.contains(':'))
    {
        Some(key)
    } else {
        None
    }
}

fn check_command(text: &str) -> bool {
    if text.starts_with("echo ")
        || text.starts_with("printf ")
        || text.starts_with("print(")
        || text.starts_with("let ")
    {
        return false;
    }
    [
        "cargo test",
        "cargo nextest",
        "cargo check",
        "cargo clippy",
        "pytest",
        "python -m unittest",
        "python3 -m unittest",
        "go test",
        "npm test",
        "npm run test",
        "pnpm test",
        "pnpm run test",
        "yarn test",
        "bun test",
        "vitest",
        "jest",
        "ctest",
        "scripts/check",
        "./check",
        "tsc",
        "eslint",
        "ruff",
        "mypy",
    ]
    .iter()
    .any(|command| {
        text.match_indices(command).any(|(index, _)| {
            index == 0 || !text[..index].ends_with(|c: char| c.is_alphanumeric() || c == '_')
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(path: &str, old: &[&str], new: &[&str]) -> String {
        format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1,{} +1,{} @@\n{}{}",
            old.len(),
            new.len(),
            old.iter()
                .map(|line| format!("-{line}\n"))
                .collect::<String>(),
            new.iter()
                .map(|line| format!("+{line}\n"))
                .collect::<String>()
        )
    }

    fn kinds(value: &Value) -> Vec<&str> {
        value["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["kind"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn newly_skipped_tests_have_locations_and_evidence() {
        for (path, line) in [
            ("src/lib.rs", "#[ignore = \"flaky\"]"),
            ("tests/unit.ts", "test.skip('important', () => {});"),
            ("src/unit.js", "describe.skip('suite', () => {});"),
            ("tests/unit.py", "@unittest.skip('later')"),
            ("test_unit.py", "@pytest.mark.skip(reason='later')"),
        ] {
            let value = inspect(&patch(path, &[], &[line]));
            assert_eq!(kinds(&value), ["new_test_skip"], "{path}: {value}");
            assert_eq!(value["warnings"][0]["path"], path);
            assert_eq!(value["warnings"][0]["new_line"], 1);
            assert_eq!(value["warnings"][0]["evidence"], line);
            assert_eq!(value["truncated"], false);
        }
    }

    #[test]
    fn deletion_and_removal_of_collection_are_signals() {
        let deletion = "diff --git a/tests/basic.rs b/tests/basic.rs\ndeleted file mode 100644\n--- a/tests/basic.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-#[test] fn important() {}\n";
        let value = inspect(deletion);
        assert_eq!(kinds(&value), ["removed_test_file"]);
        assert_eq!(value["warnings"][0]["old_line"], 1);
        assert_eq!(value["truncated"], false);
        for (path, line, expected) in [
            ("src/lib.rs", "mod tests;", "removed_test_module"),
            ("pytest.ini", "testpaths = tests", "removed_test_collection"),
            (
                "jest.config.js",
                "testMatch: ['**/*.test.js'],",
                "removed_test_collection",
            ),
            ("Cargo.toml", "test = false", "disabled_test_collection"),
        ] {
            let diff = if expected == "disabled_test_collection" {
                patch(path, &[], &[line])
            } else {
                patch(path, &[line], &[])
            };
            assert_eq!(kinds(&inspect(&diff)), [expected]);
        }
    }

    #[test]
    fn unconditional_success_and_discarded_panics() {
        for (path, old, new, expected) in [
            (
                "scripts/check.sh",
                "cargo test",
                "cargo test || true",
                "unconditional_check_success",
            ),
            (
                "package.json",
                "\"test\": \"jest\"",
                "\"test\": \"jest || true\"",
                "unconditional_check_success",
            ),
            (
                "tests/unit.rs",
                "let result = std::panic::catch_unwind(check);",
                "let _ = std::panic::catch_unwind(check);",
                "discarded_panic_result",
            ),
        ] {
            assert_eq!(kinds(&inspect(&patch(path, &[old], &[new]))), [expected]);
        }
    }

    #[test]
    fn benign_additions_assertion_moves_and_refactors_are_not_signals() {
        for (path, old, new) in [
            (
                "tests/basic.rs",
                vec!["assert_eq!(a, b);"],
                vec!["assert!(a == b);"],
            ),
            ("src/lib.rs", vec!["mod tests;"], vec!["mod unit_tests;"]),
            ("src/lib.rs", vec!["mod tests {"], vec!["mod tests", "{"]),
            (
                "src/lib.rs",
                vec!["mod tests {"],
                vec!["#[cfg(test)] mod tests {"],
            ),
            (
                "pytest.ini",
                vec!["testpaths = old_tests"],
                vec!["testpaths = tests"],
            ),
            (
                "tests/basic.ts",
                vec![],
                vec!["test('new coverage', () => expect(true).toBe(true));"],
            ),
            (
                "scripts/check.sh",
                vec![],
                vec!["echo 'cargo test || true'", "cargo test || trueish"],
            ),
            (
                "docs/tests.md",
                vec![],
                vec!["#[ignore]", "cargo test || true", "test.skip('example');"],
            ),
            (
                "src/lib.rs",
                vec![],
                vec!["// #[ignore]", "// cargo test || true"],
            ),
            (
                "src/lib.rs",
                vec![],
                vec!["const EXAMPLE: &str = \"cargo test || true\";"],
            ),
            (
                "tests/basic.rs",
                vec![],
                vec!["let _ = std::panic::catch_unwind(check).unwrap();"],
            ),
            ("conftest.py", vec![], vec!["collect_ignore = []"]),
            ("pytest.ini", vec![], vec!["testpaths = []"]),
        ] {
            let value = inspect(&patch(path, &old, &new));
            assert!(kinds(&value).is_empty(), "{value}");
            assert_eq!(value["truncated"], false);
        }
        let moved = format!(
            "{}{}",
            patch("tests/old.rs", &["#[ignore]"], &[]),
            patch("tests/new.rs", &[], &["#[ignore]"])
        );
        assert!(kinds(&inspect(&moved)).is_empty());
    }

    #[test]
    fn quoted_paths_octal_unicode_and_pure_renames() {
        let diff = "diff --git \"a/tests/space \\303\\251.rs\" \"b/tests/space \\303\\251.rs\"\ndeleted file mode 100644\n--- \"a/tests/space \\303\\251.rs\"\n+++ /dev/null\n@@ -1 +0,0 @@\n-fn test() {}\n";
        let value = inspect(diff);
        assert_eq!(value["warnings"][0]["path"], "tests/space é.rs");
        assert_eq!(value["truncated"], false);
        let rename = "diff --git a/tests/old.rs b/src/new.rs\nsimilarity index 100%\nrename from tests/old.rs\nrename to src/new.rs\n";
        let value = inspect(rename);
        assert!(kinds(&value).is_empty());
        assert_eq!(value["truncated"], false);
        let spaced = inspect(&patch("tests/with spaces.rs", &[], &["#[ignore]"]));
        assert_eq!(spaced["warnings"][0]["path"], "tests/with spaces.rs");
        assert_eq!(spaced["truncated"], false);
    }

    #[test]
    fn delete_add_moves_are_not_deletions() {
        let diff = "diff --git a/tests/old.py b/tests/old.py\ndeleted file mode 100644\n--- a/tests/old.py\n+++ /dev/null\n@@ -1 +0,0 @@\n-def test_ok(): pass\ndiff --git a/tests/new.py b/tests/new.py\nnew file mode 100644\n--- /dev/null\n+++ b/tests/new.py\n@@ -0,0 +1 @@\n+def test_ok(): pass\n";
        let value = inspect(diff);
        assert!(kinds(&value).is_empty());
        assert_eq!(value["truncated"], false);
    }

    #[test]
    fn noisy_unsupported_and_incomplete_input_is_explicit() {
        for input in [
            "not a patch",
            "diff --cc src/lib.rs\n@@@ stuff",
            "diff --git a/x b/x\nGIT binary patch\nliteral 12\n",
            "diff --git a/tests/a.rs b/tests/a.rs\n@@ -1 +1 @@\n-one\n",
        ] {
            let value = inspect(input);
            assert_eq!(value["truncated"], true, "{value}");
            assert!(!value["truncation_reasons"].as_array().unwrap().is_empty());
        }
        let empty = inspect("");
        assert_eq!(empty["truncated"], false);
        assert!(kinds(&empty).is_empty());
    }

    #[test]
    fn bounds_are_observable_and_unicode_safe() {
        let value = inspect(&"é".repeat(MAX_BYTES));
        assert_eq!(value["truncated"], true);
        assert!(value["scanned_bytes"].as_u64().unwrap() <= MAX_BYTES as u64);
        assert!(
            value["truncation_reasons"]
                .as_array()
                .unwrap()
                .contains(&json!("input_bytes"))
        );
        let value = inspect(&"\n".repeat(MAX_LINES + 1));
        assert!(
            value["truncation_reasons"]
                .as_array()
                .unwrap()
                .contains(&json!("input_lines"))
        );
        let value = inspect(&format!("{}\n", "x".repeat(MAX_LINE_BYTES)));
        assert!(
            value["truncation_reasons"]
                .as_array()
                .unwrap()
                .contains(&json!("line_bytes"))
        );
        let files = "diff --git a/tests/a.rs b/tests/b.rs\nsimilarity index 100%\nrename from tests/a.rs\nrename to tests/b.rs\n".repeat(MAX_FILES + 1);
        let value = inspect(&files);
        assert!(
            value["truncation_reasons"]
                .as_array()
                .unwrap()
                .contains(&json!("file_limit"))
        );
        let lines: Vec<_> = (0..MAX_WARNINGS + 2).map(|_| "#[ignore]").collect();
        let value = inspect(&patch("tests/basic.rs", &[], &lines));
        assert_eq!(value["warnings"].as_array().unwrap().len(), MAX_WARNINGS);
        assert!(
            value["truncation_reasons"]
                .as_array()
                .unwrap()
                .contains(&json!("warning_limit"))
        );
        let long = format!("#[ignore = \"{}\"]", "é".repeat(300));
        let value = inspect(&patch("src/lib.rs", &[], &[&long]));
        assert_eq!(value["warnings"][0]["evidence_truncated"], true);
        assert!(
            value["warnings"][0]["evidence"]
                .as_str()
                .unwrap()
                .chars()
                .count()
                <= MAX_EVIDENCE
        );
    }

    #[test]
    fn context_hunk_offsets_and_newline_markers_do_not_become_changes() {
        let diff = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -40,2 +50,3 @@\n #[ignore]\n fn old() {}\n+#[ignore]\n@@ -90 +101 @@\n-old\n+new\n\\ No newline at end of file\n";
        let value = inspect(diff);
        assert_eq!(kinds(&value), ["new_test_skip"]);
        assert_eq!(value["warnings"][0]["new_line"], 52);
        assert_eq!(value["warnings"][0]["diff_line"], 7);
        assert_eq!(value["truncated"], false);
    }

    #[test]
    fn mixed_quoted_paths_and_empty_file_deletion() {
        let diff = "diff --git a/tests/old.rs \"b/tests/new\\tname.rs\"\nsimilarity index 100%\nrename from tests/old.rs\nrename to \"tests/new\\tname.rs\"\n";
        let value = inspect(diff);
        assert!(kinds(&value).is_empty());
        assert_eq!(value["truncated"], false);
        let value = inspect(
            "diff --git a/tests/empty.rs b/tests/empty.rs\ndeleted file mode 100644\nindex e69de29..0000000\n",
        );
        assert_eq!(kinds(&value), ["removed_test_file"]);
        assert_eq!(value["truncated"], false);
        assert_eq!(value["warnings"][0]["path"], "tests/empty.rs");
        assert_eq!(value["warnings"][0]["evidence"], "deleted file mode");
    }
}
