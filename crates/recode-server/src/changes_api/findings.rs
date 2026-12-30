//! What the review of the changes reports: known patterns in the lines that were added. No model is asked.
//!
//! Limits: it knows only these patterns, it stops at [`MAX_FINDINGS`], and of a new file it reads what the page
//! shows, the first 20,000 lines. Lines with a key that follow each other are one finding.

use super::view::{ChangedFileView, DiffHunkView};
use serde::Serialize;

const MAX_FINDINGS: usize = 24;
/// A file that lost more lines than this and got none is reported.
const LARGE_DELETION_LINES: usize = 40;

#[derive(Clone, Debug, Serialize)]
pub(super) struct DiffReviewFinding {
    id: String,
    severity: &'static str,
    path: String,
    line: usize,
    title: &'static str,
    detail: String,
    fix_prompt: String,
}

/// A finding that has no number and no place yet.
struct Found {
    severity: &'static str,
    title: &'static str,
    detail: String,
    fix_prompt: String,
}

/// What is wrong in `files`, or only in the one with the path `only`.
pub(super) fn in_changes(files: &[ChangedFileView], only: Option<&str>) -> Vec<DiffReviewFinding> {
    let files = files
        .iter()
        .filter(|file| only.is_none_or(|path| file.path == path));
    let found = files.flat_map(|file| {
        let deletion = large_deletion(file).map(|found| (1, found));
        let in_lines = file
            .hunks
            .iter()
            .flat_map(move |hunk| in_hunk(&file.path, hunk));
        deletion
            .into_iter()
            .chain(in_lines)
            .map(move |(line, found)| (file, line, found))
    });
    let numbered = found.take(MAX_FINDINGS).enumerate();
    let finding = numbered.map(|(at, (file, line, found))| DiffReviewFinding {
        id: format!("rev-{}", at + 1),
        severity: found.severity,
        path: file.path.clone(),
        line,
        title: found.title,
        detail: found.detail,
        fix_prompt: found.fix_prompt,
    });
    finding.collect()
}

fn large_deletion(file: &ChangedFileView) -> Option<Found> {
    let path = &file.path;
    let removed = file.removed?;
    (removed > LARGE_DELETION_LINES && file.added == Some(0)).then(|| Found {
        severity: "risk",
        title: "Many lines removed",
        detail: format!("{removed} lines are gone and none came. Does nothing else need them?"),
        fix_prompt: format!(
            "Review the large deletion in @{path} and verify nothing required was dropped."
        ),
    })
}

/// The number of each line in the new file that has something, and what.
fn in_hunk(path: &str, hunk: &DiffHunkView) -> Vec<(usize, Found)> {
    let is_added = |at: usize| hunk.lines[at].starts_with('+');
    let has_key = |at: usize| is_added(at) && hunk.hidden.contains(&at);
    let mut number = new_start(&hunk.header);
    let mut all = Vec::new();
    for (at, line) in hunk.lines.iter().enumerate() {
        if let Some(added) = line.strip_prefix('+') {
            let is_first_with_key = has_key(at) && !(at > 0 && has_key(at - 1));
            let found = match is_first_with_key {
                true => Some(key_in_code(path, number)),
                false => in_line(path, number, added.trim()),
            };
            all.extend(found.map(|found| (number, found)));
        }
        number += usize::from(!line.starts_with('-'));
    }
    all
}

/// The first line of the new file that a hunk shows.
fn new_start(header: &str) -> usize {
    let after_plus = header.split_once('+').map_or("", |(_, rest)| rest);
    let digits = after_plus.split(|c: char| !c.is_ascii_digit()).next();
    digits.and_then(|digits| digits.parse().ok()).unwrap_or(1)
}

/// The line was hidden before it came here, because what it has is certainly a key. That holds in a test, too.
fn key_in_code(path: &str, number: usize) -> Found {
    Found {
        severity: "bug",
        title: "Key or password in the code",
        detail: format!(
            "A key or password was added at {path}:{number}. It is hidden here, but not in the file."
        ),
        fix_prompt: format!(
            "Take the key or password at @{path}:{number} out of the code and read it from the environment. Do not repeat it."
        ),
    }
}

fn in_line(path: &str, number: usize, line: &str) -> Option<Found> {
    let has = |patterns: &[&str]| patterns.iter().any(|pattern| line.contains(pattern));
    let lower = line.to_ascii_lowercase();
    let has_secret = ["api_key = \"", "sk-ant-", "sk-or-"]
        .iter()
        .any(|name| lower.contains(name));
    let is_test = path.contains("test");

    if !is_test && has_secret {
        return Some(Found {
            severity: "bug",
            title: "Key or password in the code",
            detail: format!("`{line}` looks like it has a key or a password in it."),
            fix_prompt: format!(
                "Take the key or password at @{path}:{number} out of the code and read it from the environment. Do not repeat it."
            ),
        });
    }
    if !is_test && has(&["eval(", "innerHTML"]) {
        return Some(Found {
            severity: "bug",
            title: "Text that is run or put in a page as code",
            detail: format!("`{line}` does harm when the text comes from outside."),
            fix_prompt: format!(
                "Make @{path}:{number} safe for text from outside: no `eval` and no `innerHTML` ({line})."
            ),
        });
    }
    if !is_test && has(&[".unwrap()", ".expect(", "unsafe {", "process::exit("]) {
        return Some(Found {
            severity: "risk",
            title: "Can stop the whole program",
            detail: format!("`{line}` ends the program, or does what Rust does not check."),
            fix_prompt: format!(
                "Replace the expression in @{path}:{number} that can stop the program with explicit error handling."
            ),
        });
    }
    has(&["TODO", "FIXME", "console.log(", "dbg!("]).then(|| Found {
        severity: "suggestion",
        title: "Left over from working on it",
        detail: format!("`{line}` is a note or prints something to look at."),
        fix_prompt: format!("Clean up the debug statement or TODO at @{path}:{number}."),
    })
}

#[cfg(test)]
mod tests {
    use super::super::view::{Wanted, collect_changed_files};
    use super::*;
    use std::path::Path;

    fn git(repo: &Path, args: &[&str]) {
        let mut git = std::process::Command::new("git");
        assert!(
            git.args(args)
                .current_dir(repo)
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    /// The line and the title of what is found in new files with these texts.
    async fn found(files: &[(&str, &str)]) -> Vec<(String, usize, &'static str)> {
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "-b", "main"]);
        for (name, text) in files {
            std::fs::write(repo.path().join(name), text).unwrap();
        }
        let changes = collect_changed_files(repo.path(), &Wanted::All).await;
        let changes = changes.unwrap();
        let all = in_changes(&changes, None);
        let shown = serde_json::to_string(&all).unwrap();
        assert!(
            !shown.contains("a1B2a1B2") && !shown.contains("MIIEvQ"),
            "{shown}"
        );
        all.into_iter()
            .map(|one| (one.path, one.line, one.title))
            .collect()
    }

    /// The lines are without keys when they are looked at, so the key itself is never there to be seen.
    #[tokio::test]
    async fn a_real_key_in_a_changed_line_is_reported_and_not_repeated() {
        let github = format!("ghp_{}", "a1B2".repeat(9));
        let anthropic = format!("sk-ant-api03-{}", "a1B2".repeat(12));
        let key = "Key or password in the code";
        assert_eq!(
            found(&[
                (
                    "app.js",
                    &format!("start();\nuse(\"{github}\");\nstop();\n")
                ),
                ("app.test.js", &format!("use(\"{anthropic}\");\n")),
            ])
            .await,
            [
                ("app.js".to_owned(), 2, key),
                ("app.test.js".to_owned(), 1, key)
            ]
        );
    }

    #[tokio::test]
    async fn a_key_of_many_lines_is_one_finding() {
        let [begin, end] = ["BEGIN", "END"].map(|word| format!("-----{word} PRIVATE KEY-----"));
        let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASC".repeat(2);
        let text = format!("first\n{begin}\n{body}\n{body}\n{end}\n// TODO: last\n");
        assert_eq!(
            found(&[("key.js", &text)]).await,
            [
                ("key.js".to_owned(), 2, "Key or password in the code"),
                ("key.js".to_owned(), 6, "Left over from working on it"),
            ]
        );
    }

    #[tokio::test]
    async fn the_other_patterns_are_found_in_their_lines() {
        let text = "ok\nx.innerHTML = y\nlet a = b.unwrap();\nconsole.log(a)\n";
        assert_eq!(
            found(&[("a.js", text), ("a.test.js", text)]).await,
            [
                (
                    "a.js".to_owned(),
                    2,
                    "Text that is run or put in a page as code"
                ),
                ("a.js".to_owned(), 3, "Can stop the whole program"),
                ("a.js".to_owned(), 4, "Left over from working on it"),
                ("a.test.js".to_owned(), 4, "Left over from working on it"),
            ]
        );
    }
}
