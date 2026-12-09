//! The citation check: every `path:line` in a helper's report must name a line of a file the
//! helper could read.
//!
//! The search helper and the read-only helper end with a report that cites `path:line` or
//! `path:start-end`. Before the report reaches the parent, each citation is checked against the
//! folder the helper read: the file must be inside it, readable to the helper, and long enough.
//! Bad citations go back to the helper once with [`correction`], within the requests its first
//! report left; if any remain, the call fails with [`failed_call`].
//!
//! Limits
//!
//! - A citation is a path with a `/` or a file extension that has a letter, then `:` and a line
//!   number, with an optional end line after `-`, `–` or `..`. Other forms, such as
//!   `line 12 of a.rs`, `a.rs#L12`, `Makefile:3` or a Windows path, are not checked.
//! - A host name and port written without `://`, such as `example.com:443`, reads as a citation.
//!   Numeric addresses such as `127.0.0.1:8080` do not.
//! - The check proves the line exists, not that it says what the report claims.
//! - Paths count from the folder the helper read, or from the folder it was asked to search. A
//!   citation passes if either holds the line; a bare file name that lives deeper is bad.
//! - Files are read when the report arrives. A file changed since the helper read it is checked
//!   as it is now. Counting stops at the cited line, and at 64 MiB of a file.
//! - A file outside the folder, missing, or not readable to the helper gets the same reason, so
//!   the check does not tell the helper which of these it is.
//! - Messages list the first 20 bad citations, each shortened to 120 characters and redacted,
//!   and count the rest.

use crate::AgentError;
use recode_core::ToolOutput;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The code a call that failed this check carries.
pub(crate) const BAD_CITATIONS: &str = "bad_citations";

/// The code a call carries when the helper's report, first or corrected, was empty.
pub(crate) const EMPTY_REPORT: &str = "empty_report";

/// The most bad citations a message lists; the rest are counted.
const MAX_LISTED: usize = 20;

/// The most characters of one citation a message shows.
const MAX_SHOWN_CHARS: usize = 120;

/// How much of one file is read to find a cited line.
const MAX_COUNTED_BYTES: u64 = 64 * 1024 * 1024;

/// Characters that end a citation on either side.
const BOUNDARY: &[char] = &[
    ' ', '\t', '\n', '\r', '`', '\'', '"', '(', ')', '[', ']', '<', '>', '{', '}', ',', ';', '*',
    '|', '=',
];

/// The reason given for a file outside the folder, missing, or not readable to the helper.
const NOT_READABLE: &str = "there is no file it could read at that path";

/// Whether the helper could read a file, given a path to it.
pub(crate) type Readable = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// The folder a helper read, and what it was allowed to read in it.
#[derive(Clone)]
pub(crate) struct Files {
    /// The folder the helper worked in: the project, or its filtered copy.
    pub(crate) root: PathBuf,
    /// The folder the helper was asked to search, inside `root`, when there was one.
    pub(crate) scope: Option<PathBuf>,
    /// Whether the helper could read a file. Every form of the path must pass.
    pub(crate) readable: Readable,
}

/// A citation that does not name a line the helper could have read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BadCitation {
    /// As the report wrote it, such as `src/a.rs:12-14`, redacted and shortened.
    pub(crate) citation: String,
    /// Why it is bad, in plain words.
    pub(crate) why: String,
}

/// Why a helper's report was not returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// The helper's first report was empty.
    EmptyReport,
    /// The corrected report still has bad citations.
    StillBad,
    /// The corrected report was empty.
    EmptyCorrection,
    /// The first report used every request, so none was left to correct it.
    NoRequestsLeft,
}

/// A report that was not returned, and its bad citations, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unverified {
    pub(crate) reason: Reason,
    pub(crate) bad: Vec<BadCitation>,
}

impl Unverified {
    /// A first report that was empty.
    pub(crate) fn empty() -> Self {
        Self {
            reason: Reason::EmptyReport,
            bad: Vec::new(),
        }
    }

    /// The code the failed call carries.
    pub(crate) fn code(&self) -> &'static str {
        match self.reason {
            Reason::EmptyReport | Reason::EmptyCorrection => EMPTY_REPORT,
            Reason::StillBad | Reason::NoRequestsLeft => BAD_CITATIONS,
        }
    }
}

/// One `path:start` or `path:start-end` found in a report.
#[derive(Debug, PartialEq, Eq)]
struct Citation {
    text: String,
    path: String,
    start: u64,
    end: u64,
}

/// Every distinct citation in `report`, in the order they first appear.
fn find(report: &str) -> Vec<Citation> {
    let mut found: Vec<Citation> = Vec::new();
    for token in report.split(BOUNDARY) {
        if token.contains("://") {
            continue;
        }
        let Some(citation) = parse(token) else {
            continue;
        };
        if !found.iter().any(|seen| seen.text == citation.text) {
            found.push(citation);
        }
    }
    found
}

/// The leading digits of `text` as a line number, and how many bytes they take. A number too
/// large to hold is the largest line number, so it is still checked.
fn digits(text: &str) -> Option<(u64, usize)> {
    let length = text.bytes().take_while(u8::is_ascii_digit).count();
    if length == 0 {
        return None;
    }
    let number = text.get(..length)?.parse().unwrap_or(u64::MAX);
    Some((number, length))
}

/// `token` as a citation: a path that has a `/` or an extension, `:`, a line, maybe an end.
fn parse(token: &str) -> Option<Citation> {
    let (path, rest) = token.split_once(':')?;
    let name = path.rsplit('/').next()?;
    // `a.rs` and `.env` have one; `.`, `..`, `e.g.` and `127.0.0.1` do not.
    let has_extension = name
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.chars().any(|c| c.is_ascii_alphabetic()));
    if path.is_empty() || !(path.contains('/') || has_extension) {
        return None;
    }
    let (start, length) = digits(rest)?;
    let after = rest.get(length..)?;
    let separator = ["-", "\u{2013}", ".."]
        .into_iter()
        .find(|separator| after.starts_with(separator));
    let range = separator.and_then(|separator| {
        let (end, end_length) = digits(after.get(separator.len()..)?)?;
        Some((end, separator.len() + end_length))
    });
    let (end, range_length) = range.unwrap_or((start, 0));
    let text_end = path.len() + 1 + length + range_length;
    Some(Citation {
        text: token.get(..text_end)?.to_string(),
        path: path.to_string(),
        start,
        end,
    })
}

/// `text` as a message may show it: secrets redacted, and at most [`MAX_SHOWN_CHARS`] long.
fn shown(text: &str) -> String {
    let (clean, _) = recode_tape::redact::redact_string(text);
    if clean.chars().count() <= MAX_SHOWN_CHARS {
        return clean;
    }
    let mut short: String = clean.chars().take(MAX_SHOWN_CHARS).collect();
    short.push('\u{2026}');
    short
}

/// The citations in `report` that do not name a line `files` could have given the helper.
pub(crate) fn check(report: &str, files: &Files) -> Vec<BadCitation> {
    let found = find(report);
    let Ok(root) = files.root.canonicalize() else {
        return found
            .into_iter()
            .map(|citation| BadCitation {
                citation: shown(&citation.text),
                why: "the folder it read could not be opened".to_string(),
            })
            .collect();
    };
    let located: Vec<(Citation, Result<Vec<PathBuf>, String>)> = found
        .into_iter()
        .map(|citation| {
            let files_found = where_it_could_be(&citation, &root, files);
            (citation, files_found)
        })
        .collect();
    // Each file is read once, as far as the furthest line cited in it.
    let mut furthest: BTreeMap<PathBuf, u64> = BTreeMap::new();
    for (citation, candidates) in &located {
        for file in candidates.iter().flatten() {
            let line = furthest.entry(file.clone()).or_default();
            *line = (*line).max(citation.end);
        }
    }
    let lines: BTreeMap<PathBuf, Lines> = furthest
        .into_iter()
        .map(|(file, wanted)| {
            let lines = count_lines(&file, wanted, MAX_COUNTED_BYTES);
            (file, lines)
        })
        .collect();
    located
        .into_iter()
        .filter_map(|(citation, candidates)| {
            let why = match candidates {
                Err(why) => why,
                Ok(candidates) => problem(&citation, &candidates, &lines)?,
            };
            Some(BadCitation {
                citation: shown(&citation.text),
                why,
            })
        })
        .collect()
}

/// [`check`] on a blocking thread, since it reads files.
pub(crate) async fn check_report(
    report: &str,
    files: &Files,
) -> Result<Vec<BadCitation>, AgentError> {
    let (report, files) = (report.to_string(), files.clone());
    tokio::task::spawn_blocking(move || check(&report, &files))
        .await
        .map_err(|_| {
            AgentError::Stop(
                "the citation check stopped unexpectedly; the helper's report was not returned"
                    .into(),
            )
        })
}

/// Why `citation` names no line of any of `candidates`, or `None` when one has it.
fn problem(
    citation: &Citation,
    candidates: &[PathBuf],
    lines: &BTreeMap<PathBuf, Lines>,
) -> Option<String> {
    let mut why = None;
    for file in candidates {
        match lines.get(file) {
            Some(Lines::Reached) => return None,
            Some(Lines::Ends(count)) => {
                let noun = if *count == 1 { "line" } else { "lines" };
                why.get_or_insert_with(|| format!("{} has {count} {noun}", shown(&citation.path)));
            }
            Some(Lines::TooLarge) => {
                why.get_or_insert_with(|| {
                    format!(
                        "{} is too large to check that far (over 64 MiB)",
                        shown(&citation.path)
                    )
                });
            }
            Some(Lines::Unreadable) | None => {
                why.get_or_insert_with(|| "the file could not be read".to_string());
            }
        }
    }
    Some(why.unwrap_or_else(|| NOT_READABLE.to_string()))
}

/// The files the helper could read that `citation` may mean, or why it names none.
fn where_it_could_be(
    citation: &Citation,
    root: &Path,
    files: &Files,
) -> Result<Vec<PathBuf>, String> {
    if citation.start == 0 {
        return Err("line numbers start at 1".to_string());
    }
    if citation.end < citation.start {
        return Err("the range ends before it starts".to_string());
    }
    let written = Path::new(&citation.path);
    let bases: Vec<&Path> = if written.is_absolute() {
        vec![Path::new("/")]
    } else {
        std::iter::once(files.root.as_path())
            .chain(files.scope.as_deref())
            .collect()
    };
    let mut found: Vec<PathBuf> = Vec::new();
    for base in bases {
        let given = base.join(written);
        let Ok(file) = given.canonicalize() else {
            continue;
        };
        let readable = file.starts_with(root)
            && file.is_file()
            && (files.readable)(&file)
            && crate::guard_forms(&given, base)
                .iter()
                .all(|form| (files.readable)(form));
        if readable && !found.contains(&file) {
            found.push(file);
        }
    }
    if found.is_empty() {
        return Err(NOT_READABLE.to_string());
    }
    Ok(found)
}

/// How far a file goes, counted up to a wanted line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lines {
    /// The file has the wanted line.
    Reached,
    /// The file ends after this many lines, before the wanted one.
    Ends(u64),
    /// The byte limit came before the wanted line or the end.
    TooLarge,
    /// The file could not be opened or read.
    Unreadable,
}

/// Whether `file` has line `wanted`, reading at most `max_bytes`. A last line with no newline
/// counts.
fn count_lines(file: &Path, wanted: u64, max_bytes: u64) -> Lines {
    let Ok(opened) = File::open(file) else {
        return Lines::Unreadable;
    };
    let mut reader = BufReader::new(opened);
    let (mut finished, mut read, mut open_line) = (0u64, 0u64, false);
    loop {
        if finished >= wanted {
            return Lines::Reached;
        }
        let Ok(buffer) = reader.fill_buf() else {
            return Lines::Unreadable;
        };
        if buffer.is_empty() {
            let count = finished + u64::from(open_line);
            return if count >= wanted {
                Lines::Reached
            } else {
                Lines::Ends(count)
            };
        }
        if read >= max_bytes {
            return Lines::TooLarge;
        }
        let newlines = buffer.iter().filter(|byte| **byte == b'\n').count();
        finished = finished.saturating_add(u64::try_from(newlines).unwrap_or(u64::MAX));
        open_line = buffer.last() != Some(&b'\n');
        let length = buffer.len();
        read = read.saturating_add(u64::try_from(length).unwrap_or(u64::MAX));
        reader.consume(length);
    }
}

fn listed(bad: &[BadCitation]) -> String {
    let mut lines: Vec<String> = bad
        .iter()
        .take(MAX_LISTED)
        .map(|bad| format!("- `{}`: {}", bad.citation, bad.why))
        .collect();
    if bad.len() > MAX_LISTED {
        lines.push(format!("- and {} more", bad.len() - MAX_LISTED));
    }
    lines.join("\n")
}

/// The bad citations as JSON, for a failed call's data.
pub(crate) fn as_json(bad: &[BadCitation]) -> Value {
    bad.iter()
        .take(MAX_LISTED)
        .map(|bad| json!({"citation": bad.citation, "why": bad.why}))
        .collect()
}

/// The failed call when `helper`'s report was not returned.
pub(crate) fn failed_call(helper: &str, unverified: &Unverified) -> Result<ToolOutput, AgentError> {
    let data = json!({"code": unverified.code(), "citations": as_json(&unverified.bad)});
    crate::require_clean(&data)?;
    Ok(ToolOutput::error(crate::clean_text(&failure(helper, unverified))?).with_data(data))
}

/// What the helper is sent, once, when its report has bad citations.
pub(crate) fn correction(bad: &[BadCitation]) -> String {
    format!(
        "Some citations in your report do not name a line of a file you read:\n{}\n\nCheck each one and send your whole report again. Every path:line must name a line that exists, with the path relative to the folder you read. Leave out any citation you cannot check.",
        listed(bad)
    )
}

/// What a helper that keeps no conversation is run with, once, to correct `report`.
pub(crate) fn rerun_prompt(task: &str, report: &str, bad: &[BadCitation]) -> String {
    format!(
        "{task}\n\nYour previous report:\n{report}\n\n{}",
        correction(bad)
    )
}

/// The error when `helper`'s report was not returned.
pub(crate) fn failure(helper: &str, unverified: &Unverified) -> String {
    let opening = match unverified.reason {
        Reason::EmptyReport => {
            format!("the {helper} sent an empty report, so no report was returned")
        }
        Reason::StillBad => format!(
            "the {helper}'s report still cites lines that do not exist after one correction, so it was not returned"
        ),
        Reason::EmptyCorrection => format!(
            "the {helper} sent an empty report when asked to correct its citations, so no report was returned; the citations were"
        ),
        Reason::NoRequestsLeft => format!(
            "the {helper}'s report cites lines that do not exist and it had no requests left to correct them, so it was not returned"
        ),
    };
    if unverified.bad.is_empty() {
        return opening;
    }
    format!("{opening}:\n{}", listed(&unverified.bad))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn project() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join("src")).unwrap();
        fs::write(temp.path().join("src/engine.rs"), "one\ntwo\nthree\n").unwrap();
        fs::write(temp.path().join("src/open.rs"), "one\ntwo").unwrap();
        fs::write(temp.path().join(".env"), "KEY=1\n").unwrap();
        temp
    }

    fn checked(report: &str, root: &Path, scope: Option<&Path>) -> Vec<String> {
        let files = Files {
            root: root.to_path_buf(),
            scope: scope.map(Path::to_path_buf),
            readable: Arc::new(|path: &Path| !path.ends_with(".env")),
        };
        check(report, &files)
            .into_iter()
            .map(|bad| format!("{} | {}", bad.citation, bad.why))
            .collect()
    }

    #[test]
    fn citations_are_found_with_ranges_and_without_urls() {
        let found: Vec<String> = find(
            "See src/a.rs:3, `src/b.rs:10-12` and (lib.rs:7). Docs at https://example.com:443/x and localhost:8080. Again src/a.rs:3.",
        )
        .into_iter()
        .map(|citation| citation.text)
        .collect();
        assert_eq!(found, ["src/a.rs:3", "src/b.rs:10-12", "lib.rs:7"]);
    }

    #[test]
    fn a_column_after_the_line_is_not_part_of_the_line() {
        let found = find("at src/a.rs:3:14.");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].text, "src/a.rs:3");
        assert_eq!((found[0].start, found[0].end), (3, 3));
    }

    #[test]
    fn lines_that_exist_pass_and_lines_past_the_end_do_not() {
        let temp = project();
        assert!(checked("src/engine.rs:1 and src/engine.rs:2-3", temp.path(), None).is_empty());
        assert_eq!(
            checked("src/engine.rs:4 and src/engine.rs:2-9", temp.path(), None),
            [
                "src/engine.rs:4 | src/engine.rs has 3 lines",
                "src/engine.rs:2-9 | src/engine.rs has 3 lines"
            ]
        );
    }

    #[test]
    fn a_last_line_without_a_newline_counts() {
        let temp = project();
        assert!(checked("src/open.rs:2", temp.path(), None).is_empty());
        assert_eq!(
            checked("src/open.rs:3", temp.path(), None),
            ["src/open.rs:3 | src/open.rs has 2 lines"]
        );
    }

    #[test]
    fn missing_outside_unreadable_and_malformed_citations_are_bad() {
        let temp = project();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("other.rs"), "x\n").unwrap();
        let escape = format!(
            "../{}/other.rs:1",
            outside.path().file_name().unwrap().to_str().unwrap()
        );
        let report =
            format!("src/nope.rs:1 {escape} .env:1 src/engine.rs:0 src/engine.rs:3-2 src:1");
        assert_eq!(
            checked(&report, temp.path(), None),
            [
                "src/nope.rs:1 | there is no file it could read at that path".to_string(),
                format!("{escape} | there is no file it could read at that path"),
                ".env:1 | there is no file it could read at that path".to_string(),
                "src/engine.rs:0 | line numbers start at 1".to_string(),
                "src/engine.rs:3-2 | the range ends before it starts".to_string(),
            ]
        );
    }

    #[test]
    fn a_path_may_count_from_the_folder_it_was_asked_to_search() {
        let temp = project();
        let scope = temp.path().join("src");
        assert!(checked("engine.rs:2", temp.path(), Some(&scope)).is_empty());
        assert_eq!(checked("engine.rs:2", temp.path(), None).len(), 1);
    }

    #[test]
    fn an_absolute_path_inside_the_folder_passes() {
        let temp = project();
        let root = temp.path().canonicalize().unwrap();
        let report = format!("{}:2", root.join("src/engine.rs").display());
        assert!(checked(&report, temp.path(), None).is_empty());
    }

    #[test]
    fn numeric_addresses_are_not_citations_and_table_cells_are() {
        let found: Vec<String> =
            find("Listens on 127.0.0.1:8080 or 0.0.0.0:3000 |src/a.rs:3| path=src/b.rs:4")
                .into_iter()
                .map(|citation| citation.text)
                .collect();
        assert_eq!(found, ["src/a.rs:3", "src/b.rs:4"]);
    }

    #[test]
    fn a_dotted_range_and_a_huge_line_number_are_checked() {
        let found = find("src/a.rs:10..20 and src/a.rs:99999999999999999999999");
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].text.as_str(), found[0].end),
            ("src/a.rs:10..20", 20)
        );
        assert_eq!(found[1].start, u64::MAX);
        let temp = project();
        assert_eq!(
            checked("src/engine.rs:99999999999999999999999", temp.path(), None),
            ["src/engine.rs:99999999999999999999999 | src/engine.rs has 3 lines"]
        );
    }

    #[test]
    fn a_name_in_both_folders_passes_when_either_has_the_line() {
        let temp = project();
        fs::write(temp.path().join("engine.rs"), "one\n").unwrap();
        let scope = temp.path().join("src");
        assert!(checked("engine.rs:3", temp.path(), Some(&scope)).is_empty());
        assert_eq!(
            checked("engine.rs:4", temp.path(), Some(&scope)),
            ["engine.rs:4 | engine.rs has 1 line"]
        );
    }

    #[test]
    fn counting_stops_at_the_wanted_line_and_at_the_byte_limit() {
        let temp = project();
        let file = temp.path().join("src/engine.rs");
        assert_eq!(count_lines(&file, 2, 1), Lines::Reached);
        assert_eq!(count_lines(&file, 9, u64::MAX), Lines::Ends(3));
        let big = temp.path().join("big.txt");
        fs::write(&big, "x".repeat(20_000)).unwrap();
        assert_eq!(count_lines(&big, 2, 8_192), Lines::TooLarge);
        assert_eq!(
            count_lines(&temp.path().join("gone"), 1, 9),
            Lines::Unreadable
        );
    }

    #[test]
    fn shown_citations_are_redacted_and_shortened() {
        let temp = project();
        let key = format!("sk-{}", "A".repeat(32));
        let long = format!("src/{}.rs:1", "b".repeat(300));
        let bad = checked(&format!("src/{key}.rs:1 {long}"), temp.path(), None);
        assert_eq!(bad.len(), 2);
        assert!(!bad[0].contains(&key), "{}", bad[0]);
        let (citation, _) = bad[1].split_once(" | ").unwrap();
        assert_eq!(citation.chars().count(), MAX_SHOWN_CHARS + 1);
        assert!(citation.ends_with('\u{2026}'));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_the_helper_could_not_read_as_written_is_bad() {
        let temp = project();
        let link = tempfile::tempdir().unwrap();
        let root = link.path().join("project");
        std::os::unix::fs::symlink(temp.path(), &root).unwrap();
        let guarded = root.join("src/engine.rs");
        let files = Files {
            root: root.clone(),
            scope: None,
            readable: Arc::new(move |path: &Path| path != guarded),
        };
        let bad = check("src/engine.rs:1", &files);
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].why, NOT_READABLE);
    }

    #[test]
    fn the_rerun_prompt_holds_the_task_the_report_and_the_correction() {
        let bad = [BadCitation {
            citation: "a.rs:9".into(),
            why: "a.rs has 1 line".into(),
        }];
        let prompt = rerun_prompt("Find it.", "It is in a.rs:9.", &bad);
        assert!(prompt.starts_with("Find it.\n\nYour previous report:\nIt is in a.rs:9.\n\n"));
        assert!(prompt.ends_with(&correction(&bad)));
    }

    #[test]
    fn the_correction_and_the_failure_list_each_bad_citation() {
        let bad = [BadCitation {
            citation: "src/engine.rs:9".into(),
            why: "src/engine.rs has 3 lines".into(),
        }];
        let correction = correction(&bad);
        assert!(correction.contains("- `src/engine.rs:9`: src/engine.rs has 3 lines"));
        let unverified = |reason| Unverified {
            reason,
            bad: bad.to_vec(),
        };
        let still = failure("search helper", &unverified(Reason::StillBad));
        assert!(still.starts_with("the search helper's report still cites"));
        assert!(still.contains("`src/engine.rs:9`"));
        let empty = failure("code helper", &unverified(Reason::EmptyCorrection));
        assert!(empty.starts_with("the code helper sent an empty report"));
        let spent = failure("code helper", &unverified(Reason::NoRequestsLeft));
        assert!(spent.contains("no requests left"));
    }
}
