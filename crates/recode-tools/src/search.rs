use crate::command::ExecutionOptions;
use crate::redact_complete_output;
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use recode_core::ToolOutput;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_FILES: usize = 100_000;
const DEADLINE: Duration = Duration::from_secs(20);
const MAX_LINE: usize = 2_000;
const MAX_SCAN_LINE: usize = 16_384;
const MAX_OUTPUT_BYTES: usize = 24 * 1024;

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
    let regex = recode_ffi::Regex::new(
        &search.pattern,
        search.literal,
        search.case_insensitive,
        search.word,
    )
    .map_err(|error| error.to_string())?;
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
    let mut seen = 0;
    let mut skipped = 0;
    let mut unsafe_to_search = 0;
    let mut changed_line_numbers = 0;
    let mut long_lines = 0;
    let mut depth_limited = false;
    let mut results = Vec::new();
    let mut result_bytes = 0usize;
    let mut stopped = None;
    let mut matches_per_file: BTreeMap<String, usize> = BTreeMap::new();
    'files: for item in walk.build() {
        if start.elapsed() >= DEADLINE {
            stopped = Some("the 20-second limit");
            break;
        }
        let entry = match item {
            Ok(entry) => entry,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        let kind = entry.file_type();
        if kind.as_ref().is_some_and(|kind| kind.is_dir()) {
            if entry.depth() == 32 {
                depth_limited = true;
            }
            continue;
        }
        if options
            .read_allowed
            .as_ref()
            .is_some_and(|allowed| !allowed(entry.path()))
        {
            continue;
        }
        if !kind.is_some_and(|kind| kind.is_file()) {
            skipped += 1;
            continue;
        }
        seen += 1;
        if seen > MAX_FILES {
            stopped = Some("the 100000-file limit");
            break;
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| "search found a path outside the project")?;
        let Some(relative_text) = relative.to_str() else {
            skipped += 1;
            continue;
        };
        if !recode_tape::redact::scan(&Value::String(relative_text.to_owned())).is_empty() {
            skipped += 1;
            continue;
        }
        let display_path = crate::encode_display_text(relative_text)?;
        let mut bytes = Vec::new();
        let file = match crate::files::open_relative_file(&project, relative) {
            Ok(file) => file,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        if file.metadata().map_or(true, |metadata| {
            !metadata.is_file() || metadata.len() > MAX_FILE_BYTES
        }) {
            skipped += 1;
            continue;
        }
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
        let original = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        // Fast pre-match scan on raw lines before incurring full-file secret redaction overhead on
        // tens of thousands of non-matching files in large repositories. Any file with a candidate
        // match still undergoes full redaction before emitting output.
        let mut raw_candidate_hit = false;
        for raw_line in original.lines() {
            if start.elapsed() >= DEADLINE {
                stopped = Some("the 20-second limit");
                break 'files;
            }
            let scan_raw = if raw_line.len() > MAX_SCAN_LINE {
                let mut end = MAX_SCAN_LINE;
                while !raw_line.is_char_boundary(end) {
                    end -= 1;
                }
                &raw_line[..end]
            } else {
                raw_line
            };
            if regex
                .find(scan_raw.as_bytes(), 0)
                .map_err(|error| error.to_string())?
                .is_some()
            {
                raw_candidate_hit = true;
                break;
            }
        }
        if !raw_candidate_hit {
            continue;
        }
        // Redact the entire file before matching or truncating. A snippet can start in the
        // middle of a private key, or contain only part of a credential at a line boundary.
        let text = match redact_complete_output(&original) {
            Ok(text) => text,
            Err(_) => {
                unsafe_to_search += 1;
                continue;
            }
        };
        if text.bytes().filter(|byte| *byte == b'\n').count()
            != original.bytes().filter(|byte| *byte == b'\n').count()
        {
            changed_line_numbers += 1;
            continue;
        }
        for (line_number, (line, original_line)) in text.lines().zip(original.lines()).enumerate() {
            if start.elapsed() >= DEADLINE {
                stopped = Some("the 20-second limit");
                break 'files;
            }
            let scan_line = if line.len() > MAX_SCAN_LINE {
                long_lines += 1;
                let mut end = MAX_SCAN_LINE;
                while !line.is_char_boundary(end) {
                    end -= 1;
                }
                &line[..end]
            } else {
                line
            };
            if let Some((offset, _)) = regex
                .find(scan_line.as_bytes(), 0)
                .map_err(|error| error.to_string())?
            {
                if results.len() == search.limit {
                    stopped = Some("the result limit");
                    break 'files;
                }
                if search.files_only {
                    let record = display_path.clone();
                    if result_bytes + record.len() + 1 > MAX_OUTPUT_BYTES - 1024 {
                        stopped = Some("the 24 KiB output limit");
                        break 'files;
                    }
                    *matches_per_file.entry(display_path.clone()).or_insert(0) += 1;
                    result_bytes += record.len() + 1;
                    results.push(record);
                    break;
                }
                let cut = line
                    .char_indices()
                    .map(|(index, _)| index)
                    .take_while(|index| *index <= MAX_LINE)
                    .last()
                    .unwrap_or(0);
                let (shown, marker) = if line.len() > MAX_LINE {
                    (&line[..cut], " [line truncated]")
                } else {
                    (line, "")
                };
                let location = if line == original_line {
                    format!("{}:{}:{}", display_path, line_number + 1, offset + 1)
                } else {
                    format!(
                        "{}:{}: [column unavailable after redaction]",
                        display_path,
                        line_number + 1
                    )
                };
                let record = format!("{location}: {}{marker}", crate::encode_display_text(shown)?);
                if result_bytes + record.len() + 1 > MAX_OUTPUT_BYTES - 1024 {
                    stopped = Some("the 24 KiB output limit");
                    break 'files;
                }
                *matches_per_file.entry(display_path.clone()).or_insert(0) += 1;
                result_bytes += record.len() + 1;
                results.push(record);
            }
        }
    }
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
