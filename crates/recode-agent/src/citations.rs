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
//! - Checked forms: `path:12`, `path:12-14` (also `–` or `..`), `path#L12`, `path#L12-L14` and
//!   `path#L12-14`. The path has a `/`, a `\` or a file extension with a letter. A bare name with
//!   none of these, such as `Makefile:3`, is a citation only when it names a file the helper could
//!   read; otherwise it is prose, like `note:3` or `localhost:8080`.
//! - `\` in a path reads as `/`, so a file whose name holds a `\` cannot be cited. A path with a
//!   drive letter, such as `C:\work\a.rs:3`, is absolute and outside the folder, so it is bad.
//! - A line reference in another form is bad, and the correction asks for `path:line`:
//!   `path:L12`, `path#12`, `path line 12`, and `line 12 of path` or `lines 3-4 in path`. In the
//!   word forms the path needs a `/`, a `\` or an extension, or must name a file the helper
//!   could read. Other wording, such as `the 12th line of a.rs`, is not seen, and prose such as
//!   `lines 1-2 in i.e.` can read as a citation.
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

/// The reason given for a line reference in a form the check cannot read.
const UNCHECKABLE: &str = "write it as path:line or path:start-end so it can be checked";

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

/// One line reference found in a report.
#[derive(Debug, PartialEq, Eq)]
struct Citation {
    /// As the report wrote it.
    text: String,
    /// The path, with `\` read as `/`.
    path: String,
    /// The path is a bare name, such as `Makefile`: a citation only if the helper could read
    /// such a file.
    bare: bool,
    /// The first and last line, or `None` for a form the check cannot read, such as
    /// `a.rs line 12`.
    lines: Option<(u64, u64)>,
}

/// Characters a sentence may end a path or a line number with.
const TRAILING: &[char] = &['.', ':', '!', '?'];

/// Every distinct citation in `report`, in the order they first appear.
fn find(report: &str) -> Vec<Citation> {
    let words: Vec<&str> = report
        .split(BOUNDARY)
        .filter(|word| !word.is_empty())
        .collect();
    let mut found: Vec<Citation> = Vec::new();
    for (index, word) in words.iter().enumerate() {
        let citation = parse(word).or_else(|| in_words(words.get(index..)?));
        let Some(citation) = citation else {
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

/// The end of a range that starts a line number's text: `-14`, `–14` or `..14`, and `-L14` after
/// an `L` line. Returns the end line and how many bytes the range takes.
fn range_end(after: &str, lettered: bool) -> Option<(u64, usize)> {
    let separator = ["-", "\u{2013}", ".."]
        .into_iter()
        .find(|separator| after.starts_with(separator))?;
    let rest = after.get(separator.len()..)?;
    let letter = usize::from(lettered && rest.starts_with(['L', 'l']));
    let (end, length) = digits(rest.get(letter..)?)?;
    Some((end, separator.len() + letter + length))
}

/// How long the drive of a Windows path such as `C:\a.rs` or `C:/a.rs` is: 2, or 0 for none.
fn drive_length(path: &str) -> usize {
    match path.as_bytes() {
        [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic() => 2,
        _ => 0,
    }
}

/// Whether `path` reads as a path: `Some(false)` when it has a `/`, a `\` or an extension with a
/// letter, `Some(true)` for a bare name such as `Makefile`, `None` for neither.
fn bare_path(path: &str) -> Option<bool> {
    if path.is_empty() || path.contains("://") {
        return None;
    }
    let name = path.rsplit(['/', '\\']).next()?;
    // `a.rs` and `.env` have one; `.`, `..`, `e.g.` and `127.0.0.1` do not.
    let has_extension = name
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.chars().any(|c| c.is_ascii_alphabetic()));
    if path.contains(['/', '\\']) || has_extension {
        return Some(false);
    }
    let bare = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && name.chars().any(|c| c.is_ascii_alphabetic());
    bare.then_some(true)
}

/// `token` as a citation: a path, then `:12`, `:12-14`, `#L12` or `#L12-L14`, or a form the
/// check cannot read, `:L12` or `#12`.
fn parse(token: &str) -> Option<Citation> {
    if token.contains("://") {
        return None;
    }
    let skip = drive_length(token);
    let at = skip + token.get(skip..)?.find([':', '#'])?;
    let path = token.get(..at)?;
    let bare = bare_path(path)?;
    let after = token.get(at + 1..)?;
    let lettered = after.starts_with(['L', 'l']);
    let numbers = after.get(usize::from(lettered)..)?;
    let (start, length) = digits(numbers)?;
    let (end, range_length) = range_end(numbers.get(length..)?, lettered).unwrap_or((start, 0));
    let checkable = match token.get(at..=at)? {
        ":" => !lettered,
        _ => lettered,
    };
    let text_end = at + 1 + usize::from(lettered) + length + range_length;
    Some(Citation {
        text: token.get(..text_end)?.to_string(),
        path: path.replace('\\', "/"),
        bare,
        lines: checkable.then_some((start, end)),
    })
}

/// Whether `word` is a line number or range, such as `12` or `3-4`, maybe ending a sentence.
fn is_line_number(word: &str) -> bool {
    let word = word.trim_end_matches(TRAILING);
    let Some((_, length)) = digits(word) else {
        return false;
    };
    let rest = word.get(length..).unwrap_or_default();
    rest.len() == range_end(rest, false).map_or(0, |(_, range)| range)
}

/// A line reference in words at the start of `words`, `path line 12` or `line 12 of path`, which
/// the check cannot read.
fn in_words(words: &[&str]) -> Option<Citation> {
    let is_line =
        |word: &str| word.eq_ignore_ascii_case("line") || word.eq_ignore_ascii_case("lines");
    let is_joint = |word: &str| word.eq_ignore_ascii_case("of") || word.eq_ignore_ascii_case("in");
    let (path, text) = match words {
        [line, number, joint, path, ..]
            if is_line(line) && is_line_number(number) && is_joint(joint) =>
        {
            let (number, path) = (
                number.trim_end_matches(TRAILING),
                path.trim_end_matches(TRAILING),
            );
            (path, format!("{line} {number} {joint} {path}"))
        }
        [path, line, number, ..] if is_line(line) && is_line_number(number) => {
            let (path, number) = (
                path.trim_end_matches(TRAILING),
                number.trim_end_matches(TRAILING),
            );
            (path, format!("{path} {line} {number}"))
        }
        _ => return None,
    };
    // A path that holds its own line, such as `a.rs:3`, is read on its own.
    if path.get(drive_length(path)..)?.contains([':', '#']) {
        return None;
    }
    Some(Citation {
        text,
        path: path.replace('\\', "/"),
        bare: bare_path(path)?,
        lines: None,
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

/// What the check makes of one citation before any file is read.
enum Located {
    /// Not a citation after all: a bare name that no file the helper could read has.
    Prose,
    /// Bad, for this reason.
    Bad(String),
    /// These files may hold the cited lines.
    In(Vec<PathBuf>),
}

/// Where `citation` points, or why it is bad, without reading any file.
fn locate(citation: &Citation, root: &Path, files: &Files) -> Located {
    let candidates = where_it_could_be(citation, root, files);
    if citation.bare && candidates.is_err() {
        return Located::Prose;
    }
    let Some((start, end)) = citation.lines else {
        return Located::Bad(UNCHECKABLE.to_string());
    };
    if start == 0 {
        return Located::Bad("line numbers start at 1".to_string());
    }
    if end < start {
        return Located::Bad("the range ends before it starts".to_string());
    }
    match candidates {
        Ok(candidates) => Located::In(candidates),
        Err(why) => Located::Bad(why),
    }
}

/// The citations in `report` that do not name a line `files` could have given the helper.
pub(crate) fn check(report: &str, files: &Files) -> Vec<BadCitation> {
    let found = find(report);
    let Ok(root) = files.root.canonicalize() else {
        return found
            .into_iter()
            .filter(|citation| !citation.bare)
            .map(|citation| BadCitation {
                citation: shown(&citation.text),
                why: "the folder it read could not be opened".to_string(),
            })
            .collect();
    };
    let located: Vec<(Citation, Located)> = found
        .into_iter()
        .map(|citation| {
            let located = locate(&citation, &root, files);
            (citation, located)
        })
        .collect();
    // Each file is read once, as far as the furthest line cited in it.
    let mut furthest: BTreeMap<PathBuf, u64> = BTreeMap::new();
    for (citation, located) in &located {
        let (Located::In(candidates), Some((_, end))) = (located, citation.lines) else {
            continue;
        };
        for file in candidates {
            let line = furthest.entry(file.clone()).or_default();
            *line = (*line).max(end);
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
        .filter_map(|(citation, located)| {
            let why = match located {
                Located::Prose => return None,
                Located::Bad(why) => why,
                Located::In(candidates) => problem(&citation, &candidates, &lines)?,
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

/// Why `citation` names no line of any of `candidates`, or `None` when one has it. A file is
/// counted once, as far as the furthest line any citation wants of it, so a shorter citation of
/// the same file passes when the count reached its own last line.
fn problem(
    citation: &Citation,
    candidates: &[PathBuf],
    lines: &BTreeMap<PathBuf, Lines>,
) -> Option<String> {
    let (_, end) = citation.lines?;
    let mut why = None;
    for file in candidates {
        match lines.get(file) {
            Some(Lines::Reached) => return None,
            Some(Lines::Ends(count) | Lines::TooLarge(count)) if *count >= end => return None,
            Some(Lines::Ends(count)) => {
                let noun = if *count == 1 { "line" } else { "lines" };
                why.get_or_insert_with(|| format!("{} has {count} {noun}", shown(&citation.path)));
            }
            Some(Lines::TooLarge(_)) => {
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
    let written = Path::new(&citation.path);
    // A path with a drive letter is absolute on Windows; elsewhere it names nothing.
    let bases: Vec<&Path> = if written.is_absolute() || drive_length(&citation.path) > 0 {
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
    /// The byte limit came before the wanted line or the end, after this many lines.
    TooLarge(u64),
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
            return Lines::TooLarge(finished);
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
        "Some citations in your report do not name a line of a file you read:\n{}\n\nCheck each one and send your whole report again. Write every citation as path:line or path:start-end, with the path relative to the folder you read, and make sure each names a line that exists. Leave out any citation you cannot check.",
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
mod tests;
