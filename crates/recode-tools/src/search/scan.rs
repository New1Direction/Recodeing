//! Searching one file, and putting what the files gave together in the order of the walk.
//!
//! [`Scan::entry`] runs on several threads and decides nothing about the search as a whole.
//! [`Found::add`] takes the outcomes in order and applies the limits, so the result is the one a
//! search of one file after the other gives.

use super::{
    DEADLINE, MAX_FILE_BYTES, MAX_FILES, MAX_LINE, MAX_OUTPUT_BYTES, MAX_SCAN_LINE, SearchOptions,
};
use crate::command::ReadPolicy;
use crate::redact_complete_output;
use recode_ffi::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// How many lines are searched between two looks at the clock.
const LINES_PER_CLOCK: usize = 256;
const RESULT_BYTES: usize = MAX_OUTPUT_BYTES - 1024;

/// One entry of the walk.
pub(super) enum Entry {
    Unreadable,
    Folder {
        at_depth_limit: bool,
    },
    File(PathBuf),
    /// A link or a special file.
    Other(PathBuf),
}

impl Entry {
    pub(super) fn of(item: Result<ignore::DirEntry, ignore::Error>) -> Self {
        let Ok(entry) = item else {
            return Self::Unreadable;
        };
        let kind = entry.file_type();
        if kind.is_some_and(|kind| kind.is_dir()) {
            Self::Folder {
                at_depth_limit: entry.depth() == 32,
            }
        } else if kind.is_some_and(|kind| kind.is_file()) {
            Self::File(entry.into_path())
        } else {
            Self::Other(entry.into_path())
        }
    }
}

/// What one entry gave.
pub(super) enum Outcome {
    /// Not to be mentioned: a folder, or a path that may not be read.
    Nothing,
    AtDepthLimit,
    /// Something that is not a file to search. It does not count as a file.
    NotSearchable,
    /// The 20 seconds were over before this entry.
    Late,
    File(FileOutcome),
}

pub(super) enum FileOutcome {
    Skipped,
    UnsafeToSearch,
    ChangedLineNumbers,
    Searched(Searched),
}

/// The matches of one file, up to the first that must pass a limit.
#[derive(Default)]
pub(super) struct Searched {
    path: String,
    /// Each match, with how many long lines had been cut by then.
    records: Vec<(String, usize)>,
    long_lines: usize,
    late: bool,
}

/// What every file is searched with.
pub(super) struct Scan<'a> {
    pub(super) search: &'a SearchOptions,
    pub(super) root: &'a Path,
    pub(super) project: &'a File,
    pub(super) read_allowed: Option<&'a ReadPolicy>,
    pub(super) start: Instant,
}

impl Scan<'_> {
    pub(super) fn entry(&self, regex: &Regex, entry: &Entry) -> Result<Outcome, String> {
        if self.late() {
            return Ok(Outcome::Late);
        }
        let (path, is_file) = match entry {
            Entry::Unreadable => return Ok(Outcome::NotSearchable),
            Entry::Folder { at_depth_limit } => {
                return Ok(if *at_depth_limit {
                    Outcome::AtDepthLimit
                } else {
                    Outcome::Nothing
                });
            }
            Entry::File(path) => (path, true),
            Entry::Other(path) => (path, false),
        };
        if self.read_allowed.is_some_and(|allowed| !allowed(path)) {
            return Ok(Outcome::Nothing);
        }
        if !is_file {
            return Ok(Outcome::NotSearchable);
        }
        self.file(regex, path).map(Outcome::File)
    }

    fn late(&self) -> bool {
        self.start.elapsed() >= DEADLINE
    }

    fn file(&self, regex: &Regex, path: &Path) -> Result<FileOutcome, String> {
        let relative = path
            .strip_prefix(self.root)
            .map_err(|_| "search found a path outside the project")?;
        let Some(relative_text) = relative.to_str() else {
            return Ok(FileOutcome::Skipped);
        };
        if !recode_tape::redact::scan(&Value::String(relative_text.to_owned())).is_empty() {
            return Ok(FileOutcome::Skipped);
        }
        let original = crate::files::open_relative_file(self.project, relative)
            .ok()
            .and_then(|file| crate::read::read_text_bytes(file, MAX_FILE_BYTES))
            .and_then(|bytes| String::from_utf8(bytes).ok());
        let Some(original) = original else {
            return Ok(FileOutcome::Skipped);
        };
        let mut searched = Searched::default();
        // Fast pre-match scan on raw lines before incurring full-file secret redaction overhead on
        // tens of thousands of non-matching files in large repositories. Any file with a candidate
        // match still undergoes full redaction before emitting output.
        let mut candidate = false;
        for (index, line) in original.lines().enumerate() {
            if index % LINES_PER_CLOCK == 0 && self.late() {
                searched.late = true;
                return Ok(FileOutcome::Searched(searched));
            }
            if find(regex, start_of(line))?.is_some() {
                candidate = true;
                break;
            }
        }
        if !candidate {
            return Ok(FileOutcome::Searched(searched));
        }
        // Redact the entire file before matching or truncating. A snippet can start in the
        // middle of a private key, or contain only part of a credential at a line boundary.
        let Ok(text) = redact_complete_output(&original) else {
            return Ok(FileOutcome::UnsafeToSearch);
        };
        if text.bytes().filter(|byte| *byte == b'\n').count()
            != original.bytes().filter(|byte| *byte == b'\n').count()
        {
            return Ok(FileOutcome::ChangedLineNumbers);
        }
        searched.path = crate::encode_display_text(relative_text)?;
        let mut bytes = 0;
        for (index, (line, original_line)) in text.lines().zip(original.lines()).enumerate() {
            if index % LINES_PER_CLOCK == 0 && self.late() {
                searched.late = true;
                break;
            }
            let start = start_of(line);
            if start.len() < line.len() {
                searched.long_lines += 1;
            }
            let Some(offset) = find(regex, start)? else {
                continue;
            };
            let record = if self.search.files_only {
                searched.path.clone()
            } else {
                record(&searched.path, index + 1, offset + 1, line, original_line)?
            };
            bytes += record.len() + 1;
            searched.records.push((record, searched.long_lines));
            // Whatever the files before this one gave, the last of these passes a limit.
            if self.search.files_only
                || searched.records.len() > self.search.limit
                || bytes > RESULT_BYTES
            {
                break;
            }
        }
        Ok(FileOutcome::Searched(searched))
    }
}

fn find(regex: &Regex, line: &str) -> Result<Option<usize>, String> {
    let found = regex
        .find(line.as_bytes(), 0)
        .map_err(|error| error.to_string())?;
    Ok(found.map(|(offset, _)| offset))
}

/// The part of a line that is searched.
fn start_of(line: &str) -> &str {
    if line.len() <= MAX_SCAN_LINE {
        return line;
    }
    let mut end = MAX_SCAN_LINE;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[..end]
}

fn record(
    path: &str,
    number: usize,
    column: usize,
    line: &str,
    original_line: &str,
) -> Result<String, String> {
    let (shown, marker) = if line.len() > MAX_LINE {
        let cut = line
            .char_indices()
            .map(|(index, _)| index)
            .take_while(|index| *index <= MAX_LINE)
            .last()
            .unwrap_or(0);
        (&line[..cut], " [line truncated]")
    } else {
        (line, "")
    };
    let location = if line == original_line {
        format!("{path}:{number}:{column}")
    } else {
        format!("{path}:{number}: [column unavailable after redaction]")
    };
    Ok(format!(
        "{location}: {}{marker}",
        crate::encode_display_text(shown)?
    ))
}

/// The search so far.
#[derive(Default)]
pub(super) struct Found {
    limit: usize,
    seen: usize,
    bytes: usize,
    pub(super) results: Vec<String>,
    pub(super) matches_per_file: BTreeMap<String, usize>,
    pub(super) skipped: usize,
    pub(super) unsafe_to_search: usize,
    pub(super) changed_line_numbers: usize,
    pub(super) long_lines: usize,
    pub(super) depth_limited: bool,
    /// Why the search ended early. Nothing may be added after it is set.
    pub(super) stopped: Option<&'static str>,
}

impl Found {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit,
            ..Self::default()
        }
    }

    pub(super) fn add(&mut self, outcome: Outcome) {
        let outcome = match outcome {
            Outcome::Nothing => return,
            Outcome::AtDepthLimit => {
                self.depth_limited = true;
                return;
            }
            Outcome::NotSearchable => {
                self.skipped += 1;
                return;
            }
            Outcome::Late => {
                self.stopped = Some("the 20-second limit");
                return;
            }
            Outcome::File(outcome) => outcome,
        };
        self.seen += 1;
        if self.seen > MAX_FILES {
            self.stopped = Some("the 100000-file limit");
            return;
        }
        match outcome {
            FileOutcome::Skipped => self.skipped += 1,
            FileOutcome::UnsafeToSearch => self.unsafe_to_search += 1,
            FileOutcome::ChangedLineNumbers => self.changed_line_numbers += 1,
            FileOutcome::Searched(searched) => self.add_matches(searched),
        }
    }

    fn add_matches(&mut self, searched: Searched) {
        for (record, long_lines) in searched.records {
            self.stopped = if self.results.len() == self.limit {
                Some("the result limit")
            } else if self.bytes + record.len() + 1 > RESULT_BYTES {
                Some("the 24 KiB output limit")
            } else {
                None
            };
            if self.stopped.is_some() {
                self.long_lines += long_lines;
                return;
            }
            self.bytes += record.len() + 1;
            self.results.push(record);
            *self
                .matches_per_file
                .entry(searched.path.clone())
                .or_insert(0) += 1;
        }
        self.long_lines += searched.long_lines;
        if searched.late {
            self.stopped = Some("the 20-second limit");
        }
    }
}
