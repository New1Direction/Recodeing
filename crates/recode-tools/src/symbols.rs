use crate::command::ExecutionOptions;
use crate::redact_complete_output;
use ignore::WalkBuilder;
use recode_core::ToolOutput;
use serde_json::{Map, Value};
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_FILES: usize = 200;
const DEFAULT_LIMIT: usize = 200;
const MAX_LIMIT: usize = 400;
const DEADLINE: Duration = Duration::from_secs(10);
const MAX_SIGNATURE_LEN: usize = 160;
const MAX_OUTPUT_BYTES: usize = 24 * 1024;

const ALLOWED_KINDS: &[&str] = &[
    "fn",
    "struct",
    "enum",
    "trait",
    "impl",
    "type",
    "const",
    "class",
    "interface",
    "method",
    "mod",
];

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

/// Parameters for bounded codebase symbol extraction.
pub(crate) struct SymbolsOptions {
    query: Option<String>,
    kind: Option<String>,
    limit: usize,
}

impl SymbolsOptions {
    pub fn parse(input: &Map<String, Value>) -> Result<Self, String> {
        let query = match input.get("query") {
            None => None,
            Some(Value::String(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err("`query` must be a non-empty string".into());
                }
                if trimmed.len() > 128 {
                    return Err("`query` exceeds 128 bytes".into());
                }
                Some(trimmed.to_ascii_lowercase())
            }
            Some(_) => return Err("`query` must be a string".into()),
        };

        let kind = match input.get("kind") {
            None => None,
            Some(Value::String(raw)) => {
                let normalized = raw.trim().to_ascii_lowercase();
                if !ALLOWED_KINDS.contains(&normalized.as_str()) {
                    return Err(format!(
                        "`kind` must be one of: {}",
                        ALLOWED_KINDS.join(", ")
                    ));
                }
                Some(normalized)
            }
            Some(_) => return Err("`kind` must be a string".into()),
        };

        let limit = match input.get("limit") {
            None => DEFAULT_LIMIT,
            Some(value) => value
                .as_u64()
                .filter(|v| (1..=MAX_LIMIT as u64).contains(v))
                .ok_or("`limit` must be an integer between 1 and 400")?
                as usize,
        };

        Ok(Self { query, kind, limit })
    }
}

struct FoundSymbol {
    line: usize,
    kind: &'static str,
    name: String,
    signature: String,
}

fn take_ident(s: &str) -> Option<&str> {
    let end = s
        .char_indices()
        .take_while(|&(idx, ch)| {
            if idx == 0 {
                ch.is_ascii_alphabetic() || ch == '_' || ch == '$'
            } else {
                ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'
            }
        })
        .last()
        .map(|(idx, ch)| idx + ch.len_utf8())?;
    (end > 0).then(|| &s[..end])
}

fn compact_signature(line: &str) -> String {
    let trimmed = line.trim();
    let cut = trimmed
        .find('{')
        .map(|idx| trimmed[..idx].trim_end())
        .unwrap_or(trimmed);
    let clean = cut.trim_end_matches(';').trim();
    if clean.len() <= MAX_SIGNATURE_LEN {
        clean.to_owned()
    } else {
        let mut end = MAX_SIGNATURE_LEN - 3;
        while !clean.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &clean[..end])
    }
}

fn strip_rust_prefixes(mut rest: &str) -> &str {
    loop {
        if let Some(after_pub) = rest.strip_prefix("pub") {
            let trimmed = after_pub.trim_start();
            if trimmed.starts_with('(') {
                if let Some(close) = trimmed.find(')') {
                    rest = trimmed[close + 1..].trim_start();
                    continue;
                }
            } else if after_pub.starts_with(char::is_whitespace) || after_pub.is_empty() {
                rest = trimmed;
                continue;
            }
        }
        let mut matched = false;
        for kw in ["default", "async", "unsafe", "const"] {
            if let Some(after) = rest.strip_prefix(kw)
                && after.starts_with(char::is_whitespace)
            {
                rest = after.trim_start();
                matched = true;
                break;
            }
        }
        if matched {
            continue;
        }
        if let Some(after_extern) = rest.strip_prefix("extern")
            && after_extern.starts_with(char::is_whitespace)
        {
            let mut next = after_extern.trim_start();
            if let Some(stripped) = next.strip_prefix('"')
                && let Some(end_quote) = stripped.find('"')
            {
                next = stripped[end_quote + 1..].trim_start();
            }
            rest = next;
            continue;
        }
        break;
    }
    rest
}

fn parse_rust_symbol(raw_line: &str, line_num: usize) -> Option<FoundSymbol> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
        return None;
    }
    let indent = raw_line.len() - raw_line.trim_start().len();
    let is_const_fn = trimmed.contains("const fn ");
    let after_vis = strip_rust_prefixes(trimmed);

    for (kw, kind) in [
        ("fn", "fn"),
        ("struct", "struct"),
        ("enum", "enum"),
        ("trait", "trait"),
        ("type", "type"),
        ("mod", "mod"),
    ] {
        if let Some(after) = after_vis.strip_prefix(kw)
            && after.starts_with(char::is_whitespace)
            && let Some(name) = take_ident(after.trim_start())
        {
            return Some(FoundSymbol {
                line: line_num,
                kind,
                name: name.to_owned(),
                signature: compact_signature(trimmed),
            });
        }
    }

    // Only treat `const NAME:` as a symbol at top-level or impl indent (avoid local variables inside fns),
    // and skip `const fn` here since that matched `"fn"` above.
    if !is_const_fn
        && indent <= 8
        && let Some(after) = trimmed
            .strip_prefix("pub ")
            .or(Some(trimmed))
            .and_then(|s| s.strip_prefix("const "))
            .or_else(|| after_vis.is_empty().then_some("").filter(|_| false))
        && let Some(name) = take_ident(after.trim_start())
        && trimmed.contains(':')
    {
        return Some(FoundSymbol {
            line: line_num,
            kind: "const",
            name: name.to_owned(),
            signature: compact_signature(trimmed),
        });
    }

    if let Some(after_impl) = after_vis.strip_prefix("impl")
        && (after_impl.starts_with('<') || after_impl.starts_with(char::is_whitespace))
    {
        let header = compact_signature(trimmed);
        let name_part = header
            .strip_prefix("unsafe ")
            .unwrap_or(&header)
            .strip_prefix("impl")
            .unwrap_or(&header)
            .trim();
        if !name_part.is_empty() {
            return Some(FoundSymbol {
                line: line_num,
                kind: "impl",
                name: name_part.to_owned(),
                signature: header,
            });
        }
    }
    None
}

fn strip_ts_prefixes(mut rest: &str) -> (&str, bool) {
    let mut exported = false;
    loop {
        if let Some(after) = rest.strip_prefix("export")
            && after.starts_with(char::is_whitespace)
        {
            exported = true;
            rest = after.trim_start();
            continue;
        }
        let mut matched = false;
        for kw in ["default", "declare", "abstract", "async"] {
            if let Some(after) = rest.strip_prefix(kw)
                && after.starts_with(char::is_whitespace)
            {
                rest = after.trim_start();
                matched = true;
                break;
            }
        }
        if !matched {
            break;
        }
    }
    (rest, exported)
}

fn parse_ts_symbol(raw_line: &str, line_num: usize) -> Option<FoundSymbol> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() || trimmed.starts_with("//") {
        return None;
    }
    let (after, exported) = strip_ts_prefixes(trimmed);
    for (kw, kind) in [
        ("function", "fn"),
        ("class", "class"),
        ("interface", "interface"),
        ("type", "type"),
        ("enum", "enum"),
    ] {
        if let Some(tail) = after.strip_prefix(kw)
            && tail.starts_with(char::is_whitespace)
            && let Some(name) = take_ident(tail.trim_start())
        {
            return Some(FoundSymbol {
                line: line_num,
                kind,
                name: name.to_owned(),
                signature: compact_signature(trimmed),
            });
        }
    }
    if exported
        && let Some(tail) = after.strip_prefix("const")
        && tail.starts_with(char::is_whitespace)
        && let Some(name) = take_ident(tail.trim_start())
        && (trimmed.contains("=>") || trimmed.contains("function"))
    {
        return Some(FoundSymbol {
            line: line_num,
            kind: "fn",
            name: name.to_owned(),
            signature: compact_signature(trimmed),
        });
    }
    None
}

fn parse_py_symbol(raw_line: &str, line_num: usize) -> Option<FoundSymbol> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let indent = raw_line.len() - raw_line.trim_start().len();
    let after = trimmed
        .strip_prefix("async ")
        .map(str::trim_start)
        .unwrap_or(trimmed);
    if let Some(tail) = after.strip_prefix("def")
        && tail.starts_with(char::is_whitespace)
        && let Some(name) = take_ident(tail.trim_start())
    {
        return Some(FoundSymbol {
            line: line_num,
            kind: if indent == 0 { "fn" } else { "method" },
            name: name.to_owned(),
            signature: compact_signature(trimmed).trim_end_matches(':').to_owned(),
        });
    }
    if let Some(tail) = after.strip_prefix("class")
        && tail.starts_with(char::is_whitespace)
        && let Some(name) = take_ident(tail.trim_start())
    {
        return Some(FoundSymbol {
            line: line_num,
            kind: "class",
            name: name.to_owned(),
            signature: compact_signature(trimmed).trim_end_matches(':').to_owned(),
        });
    }
    None
}

fn parse_go_symbol(raw_line: &str, line_num: usize) -> Option<FoundSymbol> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() || trimmed.starts_with("//") {
        return None;
    }
    if let Some(after) = trimmed.strip_prefix("func ") {
        let rest = after.trim_start();
        if let Some(after_paren) = rest.strip_prefix('(')
            && let Some(close) = after_paren.find(')')
        {
            let name_part = after_paren[close + 1..].trim_start();
            if let Some(name) = take_ident(name_part) {
                return Some(FoundSymbol {
                    line: line_num,
                    kind: "method",
                    name: name.to_owned(),
                    signature: compact_signature(trimmed),
                });
            }
        }
        if let Some(name) = take_ident(rest) {
            return Some(FoundSymbol {
                line: line_num,
                kind: "fn",
                name: name.to_owned(),
                signature: compact_signature(trimmed),
            });
        }
    }
    if let Some(after) = trimmed.strip_prefix("type ")
        && let Some(name) = take_ident(after.trim_start())
    {
        let rest = after.trim_start()[name.len()..].trim_start();
        let kind = if rest.starts_with("struct") {
            "struct"
        } else if rest.starts_with("interface") {
            "interface"
        } else {
            "type"
        };
        return Some(FoundSymbol {
            line: line_num,
            kind,
            name: name.to_owned(),
            signature: compact_signature(trimmed),
        });
    }
    None
}

fn extract_symbols(text: &str, lang: Lang) -> Vec<FoundSymbol> {
    let mut symbols = Vec::new();
    let mut in_block_comment = false;

    for (idx, line) in text.lines().enumerate() {
        let line_num = idx + 1;
        if lang != Lang::Python {
            let trimmed = line.trim();
            if in_block_comment {
                if trimmed.contains("*/") {
                    in_block_comment = false;
                }
                continue;
            }
            if trimmed.starts_with("/*") {
                if !trimmed.contains("*/") {
                    in_block_comment = true;
                }
                continue;
            }
        }
        let parsed = match lang {
            Lang::Rust => parse_rust_symbol(line, line_num),
            Lang::TsJs => parse_ts_symbol(line, line_num),
            Lang::Python => parse_py_symbol(line, line_num),
            Lang::Go => parse_go_symbol(line, line_num),
        };
        if let Some(sym) = parsed {
            symbols.push(sym);
        }
    }
    symbols
}

pub(crate) fn list_symbols(
    opts: &SymbolsOptions,
    path: &Path,
    root: &Path,
    exec: &ExecutionOptions,
) -> ToolOutput {
    match list_symbols_inner(opts, path, root, exec) {
        Ok(output) => ToolOutput::ok(output),
        Err(error) => ToolOutput::error(error),
    }
}

fn list_symbols_inner(
    opts: &SymbolsOptions,
    path: &Path,
    root: &Path,
    exec: &ExecutionOptions,
) -> Result<String, String> {
    if !path.exists() {
        return Err("symbols path does not exist".into());
    }
    let project = recode_ffi::open_directory(root)
        .map_err(|_| "cannot open the project directory without following links")?;
    let mut walk = WalkBuilder::new(path);
    walk.follow_links(false)
        .require_git(false)
        .max_depth(Some(32))
        .sort_by_file_path(|left, right| left.cmp(right));

    let start = Instant::now();
    let mut files_scanned = 0usize;
    let mut skipped = 0usize;
    let mut entries = Vec::new();
    let mut output_bytes = 0usize;
    let mut stopped: Option<&'static str> = None;

    'files: for item in walk.build() {
        if start.elapsed() >= DEADLINE {
            stopped = Some("the 10-second deadline");
            break;
        }
        let entry = match item {
            Ok(entry) => entry,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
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
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| "list_symbols encountered a path outside the project")?;
        let Some(relative_text) = relative.to_str() else {
            skipped += 1;
            continue;
        };
        if !recode_tape::redact::scan(&Value::String(relative_text.to_owned())).is_empty() {
            skipped += 1;
            continue;
        }

        files_scanned += 1;
        if files_scanned > MAX_FILES {
            stopped = Some("the 200-file scan cap");
            break;
        }

        let file = match crate::files::open_relative_file(&project, relative) {
            Ok(file) => file,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        if file
            .metadata()
            .map_or(true, |m| !m.is_file() || m.len() > MAX_FILE_BYTES)
        {
            skipped += 1;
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
            skipped += 1;
            continue;
        }
        let Ok(original) = String::from_utf8(bytes) else {
            skipped += 1;
            continue;
        };
        let Ok(redacted) = redact_complete_output(&original) else {
            skipped += 1;
            continue;
        };

        let display_path = crate::encode_display_text(relative_text)?;
        for sym in extract_symbols(&redacted, lang) {
            if let Some(kind_filter) = &opts.kind
                && sym.kind != kind_filter
            {
                continue;
            }
            if let Some(query) = &opts.query
                && !sym.name.to_ascii_lowercase().contains(query)
            {
                continue;
            }
            if entries.len() >= opts.limit {
                stopped = Some("the symbol limit");
                break 'files;
            }
            let line = format!(
                "{}:{} [{}] {}",
                display_path, sym.line, sym.kind, sym.signature
            );
            if output_bytes + line.len() + 1 > MAX_OUTPUT_BYTES {
                stopped = Some("the 24 KiB output cap");
                break 'files;
            }
            output_bytes += line.len() + 1;
            entries.push(line);
        }
    }

    let mut out = if entries.is_empty() {
        format!("No matching symbols found (scanned {files_scanned} supported files).")
    } else {
        entries.join("\n")
    };
    if let Some(reason) = stopped {
        out.push_str(&format!(
            "\n\n[truncated at {reason}; refine `path`, `query`, or `kind` to narrow results]"
        ));
    }
    if skipped > 0 {
        out.push_str(&format!(
            "\n[{skipped} files skipped due to size, link, or binary safety rules]"
        ));
    }
    redact_complete_output(&out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn run_symbols(dir: &Path, input: Value) -> ToolOutput {
        let map = input.as_object().unwrap();
        let opts = SymbolsOptions::parse(map).unwrap();
        let target = map
            .get("path")
            .and_then(Value::as_str)
            .map(|p| dir.join(p))
            .unwrap_or_else(|| dir.to_path_buf());
        list_symbols(&opts, &target, dir, &ExecutionOptions::default())
    }

    #[test]
    fn extracts_rust_ts_python_and_go_symbols() {
        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();

        fs::write(
            root.join("src/lib.rs"),
            "pub struct Engine {\n    id: u64,\n}\nimpl Engine {\n    pub fn run(&self) {}\n}\npub enum State { Idle }\n",
        )
        .unwrap();
        fs::write(
            root.join("src/app.ts"),
            "export interface UserConfig {\n  name: string;\n}\nexport const mountApp = (id: string) => {\n  return id;\n};\n",
        )
        .unwrap();
        fs::write(
            root.join("src/worker.py"),
            "class Runner:\n    def execute(self):\n        pass\ndef helper():\n    return 1\n",
        )
        .unwrap();
        fs::write(
            root.join("src/server.go"),
            "package main\ntype Server struct {}\nfunc (s *Server) Start() {}\nfunc NewServer() *Server { return nil }\n",
        )
        .unwrap();

        let all = run_symbols(&root, serde_json::json!({}));
        assert!(!all.is_error, "{}", all.text());
        let text = all.text();
        assert!(
            text.contains("\"src/lib.rs\":1 [struct] pub struct Engine"),
            "{text}"
        );
        assert!(
            text.contains("\"src/lib.rs\":5 [fn] pub fn run(&self)"),
            "{text}"
        );
        assert!(
            text.contains("\"src/app.ts\":1 [interface] export interface UserConfig"),
            "{text}"
        );
        assert!(
            text.contains("\"src/app.ts\":4 [fn] export const mountApp = (id: string) =>"),
            "{text}"
        );
        assert!(
            text.contains("\"src/worker.py\":1 [class] class Runner"),
            "{text}"
        );
        assert!(
            text.contains("\"src/worker.py\":2 [method] def execute(self)"),
            "{text}"
        );
        assert!(
            text.contains("\"src/server.go\":3 [method] func (s *Server) Start()"),
            "{text}"
        );
        assert!(
            text.contains("\"src/server.go\":4 [fn] func NewServer() *Server"),
            "{text}"
        );
    }

    #[test]
    fn supports_query_kind_and_limit_filtering() {
        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        fs::write(
            root.join("mod.rs"),
            "pub struct Alpha {}\npub struct Beta {}\npub fn alpha_helper() {}\n",
        )
        .unwrap();

        let filtered = run_symbols(&root, serde_json::json!({"query": "alpha", "kind": "fn"}));
        assert!(!filtered.is_error);
        let text = filtered.text();
        assert!(text.contains("alpha_helper"));
        assert!(!text.contains("struct Alpha"));
        assert!(!text.contains("struct Beta"));

        let limited = run_symbols(&root, serde_json::json!({"limit": 1}));
        assert!(!limited.is_error);
        assert!(limited.text().contains("truncated at the symbol limit"));
    }

    #[test]
    fn skips_symlinks_and_rejects_invalid_options() {
        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        fs::write(root.join("real.rs"), "pub fn safe_fn() {}\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("real.rs"), root.join("link.rs")).unwrap();

        let out = run_symbols(&root, serde_json::json!({}));
        let text = out.text();
        assert!(text.contains("\"real.rs\""));
        assert!(!text.contains("\"link.rs\""));

        let bad_kind =
            SymbolsOptions::parse(serde_json::json!({"kind": "bogus"}).as_object().unwrap());
        assert!(bad_kind.is_err());
    }
}
