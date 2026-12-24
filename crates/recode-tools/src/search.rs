mod scan;

use crate::command::ExecutionOptions;
use crate::parallel::{map_in_order, threads};
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use recode_core::ToolOutput;
use scan::{Entry, Found, Scan};
use serde_json::{Map, Value};
use std::path::Path;
use std::time::{Duration, Instant};

const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_FILES: usize = 100_000;
const DEADLINE: Duration = Duration::from_secs(20);
const MAX_LINE: usize = 2_000;
const MAX_SCAN_LINE: usize = 16_384;
const MAX_OUTPUT_BYTES: usize = 24 * 1024;
/// Entries are searched in batches, small ones first: a search that fills its result limit in
/// the first files does not read far past them.
const FIRST_BATCH: usize = 32;
const LAST_BATCH: usize = 512;
/// Fewer files than this are not worth another thread.
const FILES_PER_THREAD: usize = 24;

/// Parameters for bounded project search.
pub(crate) struct SearchOptions {
    pattern: String,
    literal: bool,
    case_insensitive: bool,
    word: bool,
    files_only: bool,
    globs: Vec<String>,
    limit: usize,
}

impl SearchOptions {
    pub fn parse(input: &Map<String, Value>) -> Result<Self, String> {
        let pattern = input
            .get("pattern")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or("`pattern` must be a non-empty string")?;
        if pattern.len() > 1_024 {
            return Err("`pattern` exceeds 1024 bytes".into());
        }
        let boolean = |name: &str| match input.get(name) {
            None => Ok(false),
            Some(value) => value
                .as_bool()
                .ok_or_else(|| format!("`{name}` must be a boolean")),
        };
        let globs = match input.get("glob") {
            None => Vec::new(),
            Some(Value::String(glob)) if !glob.is_empty() => vec![glob.clone()],
            Some(Value::Array(values)) if !values.is_empty() => values
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .ok_or("`glob` entries must be non-empty strings".to_string())
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err("`glob` must be a non-empty string or array of strings".into()),
        };
        let limit = match input.get("max_results") {
            None => 100,
            Some(value) => value
                .as_u64()
                .filter(|value| (1..=500).contains(value))
                .ok_or("`max_results` must be between 1 and 500")?
                as usize,
        };
        if globs.len() > 64 || globs.iter().any(|glob| glob.len() > 1024) {
            return Err("`glob` supports at most 64 patterns of 1024 bytes each".into());
        }
        Ok(Self {
            pattern: pattern.into(),
            literal: boolean("literal")?,
            case_insensitive: boolean("case_insensitive")?,
            word: boolean("word")?,
            files_only: boolean("files_only")?,
            globs,
            limit,
        })
    }
}

pub(crate) fn search_code(
    search: &SearchOptions,
    path: &Path,
    root: &Path,
    options: &ExecutionOptions,
) -> ToolOutput {
    match search_inner(search, path, root, options) {
        Ok(output) => ToolOutput::ok(output),
        Err(error) => ToolOutput::error(error),
    }
}

fn search_inner(
    search: &SearchOptions,
    path: &Path,
    root: &Path,
    options: &ExecutionOptions,
) -> Result<String, String> {
    if !path.exists() {
        return Err("search path does not exist".into());
    }
    let compile = || {
        recode_ffi::Regex::new(
            &search.pattern,
            search.literal,
            search.case_insensitive,
            search.word,
        )
        .map_err(|error| error.to_string())
    };
    let project = recode_ffi::open_directory(root)
        .map_err(|_| "cannot open the project directory without following links")?;
    let mut walk = WalkBuilder::new(path);
    walk.hidden(false)
        .follow_links(false)
        .require_git(false)
        .max_depth(Some(32))
        .sort_by_file_path(|left, right| left.cmp(right));
    if !search.globs.is_empty() {
        let mut overrides = OverrideBuilder::new(path);
        for glob in &search.globs {
            overrides
                .add(glob)
                .map_err(|error| format!("invalid glob: {error}"))?;
        }
        walk.overrides(
            overrides
                .build()
                .map_err(|error| format!("invalid glob: {error}"))?,
        );
    }
    let start = Instant::now();
    let scan = Scan {
        search,
        root,
        project: &project,
        read_allowed: options.read_allowed.as_deref(),
        start,
    };
    let mut found = Found::new(search.limit);
    // Each thread has its own compiled pattern, so none waits for another's working memory.
    let mut regex = compile()?;
    let mut more = Vec::new();
    let mut walk = walk.build();
    let mut batch = FIRST_BATCH;
    while found.stopped.is_none() {
        let entries: Vec<Entry> = walk.by_ref().take(batch).map(Entry::of).collect();
        if entries.is_empty() {
            break;
        }
        while more.len() + 1 < threads() && entries.len() / FILES_PER_THREAD > more.len() + 1 {
            more.push(compile()?);
        }
        let outcomes = map_in_order(
            &entries,
            &mut regex,
            &mut more,
            FILES_PER_THREAD,
            |regex, entry| scan.entry(regex, entry),
        );
        for outcome in outcomes {
            found.add(outcome?);
            if found.stopped.is_some() {
                break;
            }
        }
        batch = (batch * 2).min(LAST_BATCH);
    }
    let Found {
        mut results,
        matches_per_file,
        skipped,
        unsafe_to_search,
        changed_line_numbers,
        long_lines,
        depth_limited,
        stopped,
        ..
    } = found;
    if results.is_empty() {
        results.push("no matches".into());
    }
    if let Some(reason) = stopped {
        let mut hotspots: Vec<(String, usize)> = matches_per_file.into_iter().collect();
        hotspots.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let top_hint = if hotspots.is_empty() {
            String::new()
        } else {
            let preview: Vec<String> = hotspots
                .into_iter()
                .take(3)
                .map(|(f, c)| format!("{f} ({c})"))
                .collect();
            format!(
                "; top matching files: {}; narrow with `path`, `glob`, or `files_only=true`",
                preview.join(", ")
            )
        };
        results.push(format!(
            "[search stopped at {reason}{top_hint}; results may be incomplete]"
        ));
    }
    if skipped > 0 {
        results.push(format!(
            "[{skipped} unreadable, linked, unsupported, binary, oversized, non-UTF-8, or credential-like entries skipped; results may be incomplete]"
        ));
    }
    if unsafe_to_search > 0 {
        results.push(format!(
            "[{unsafe_to_search} file(s) skipped because redaction could not safely finish; results may be incomplete]"
        ));
    }
    if changed_line_numbers > 0 {
        results.push(format!(
            "[{changed_line_numbers} file(s) skipped because redaction changed line numbers; results may be incomplete]"
        ));
    }
    if long_lines > 0 {
        results.push(format!(
            "[{long_lines} long line(s) searched only through their first {MAX_SCAN_LINE} bytes]"
        ));
    }
    if depth_limited {
        results.push("[directories deeper than 32 levels were not searched]".into());
    }
    Ok(results.join("\n"))
}
