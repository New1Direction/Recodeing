//! What may be shown of a command's output when not all of it was captured.
//!
//! The process runner keeps the first and the last part of a long stream, and a command that is
//! stopped can end anywhere. Where a stream was cut, a credential may have been cut too, and what
//! is left of it no longer looks like one to the redactor. So the text beside each cut is left out
//! up to a place where no credential can be under way, and only the rest is redacted and shown.
//!
//! That place is the end of a line: apart from private keys, every rule of `recode-redact@v1`
//! matches within one line. A private key spans many, so what follows a gap is checked for the
//! rest of one.
//!
//! # Limits
//!
//! - One line longer than what is kept has no such place, and nothing of it is shown.
//! - After a gap, the rest of a private key is known by its last line or by looking like one. A key
//!   with something before each line is not known if the command was also stopped before that last
//!   line, which takes a key longer than the 48 KiB that are kept after a gap.
//! - A credential in a form the redactor does not know is shown, as it is in whole output.

use recode_tape::redact::{marker, redact_string};
use std::ops::Range;
use std::path::Path;

/// Shown instead of a stream of which nothing can be shown.
pub(crate) const OUTPUT_OMITTED: &str =
    "[output omitted because capture was incomplete before secret redaction]";

const END_LEFT_OUT: &str = "\n[the unfinished end was left out: it could be part of a credential]";

/// For output whose gap is not known: all of it, or nothing.
pub(crate) fn whole_or_omitted(output: &str, incomplete: bool) -> &str {
    if incomplete { OUTPUT_OMITTED } else { output }
}

/// The redacted text of one stream, in one piece or as the two sides of a gap.
pub(super) struct Kept {
    head: String,
    /// What follows the gap, and how many bytes are missing between the two.
    tail: Option<(String, u64)>,
    /// The stream stopped inside a line, and that end is missing.
    end_left_out: bool,
}

impl Kept {
    /// `gap` is where the runner's own note about `dropped` missing bytes stands in `text`.
    /// `stopped` says that the command did not end by itself.
    pub(super) fn new(text: &str, gap: Option<&Range<usize>>, dropped: u64, stopped: bool) -> Self {
        let end = |text: &'_ str| -> usize {
            if stopped {
                finished_part(text)
            } else {
                text.len()
            }
        };
        let Some(gap) = gap else {
            let shown = end(text);
            return Self {
                head: redact_string(&text[..shown]).0,
                tail: None,
                end_left_out: shown < text.len(),
            };
        };
        let (before, after) = (&text[..gap.start], &text[gap.end..]);
        let head = &before[..finished_part(before)];
        let from = after.find('\n').map_or(after.len(), |newline| newline + 1);
        let shown = end(&after[from..]);
        let (tail, hidden) = after_a_gap(after, from..from + shown);
        let missing = dropped + (before.len() - head.len() + hidden) as u64;
        Self {
            head: redact_string(head).0,
            tail: Some((tail, missing)),
            end_left_out: from + shown < after.len(),
        }
    }

    /// Whether it is longer than what the settings let the model see.
    pub(super) fn is_longer_than(&self, head: usize, tail: usize) -> bool {
        match &self.tail {
            None => self.head.len() > head.saturating_add(tail),
            Some((after, _)) => self.head.len() > head || after.len() > tail,
        }
    }

    /// All of it.
    pub(super) fn text(&self) -> String {
        self.shortened(usize::MAX, usize::MAX, None).0
    }

    /// At most `head` bytes of its start and `tail` of its end, and how many bytes that leaves
    /// out. `saved` is the file that has all of it.
    pub(super) fn shortened(
        &self,
        head: usize,
        tail: usize,
        saved: Option<&Path>,
    ) -> (String, usize) {
        let (mut out, trimmed) = match &self.tail {
            None => super::trim_redacted_stream(&self.head, head, tail, saved),
            Some((after, _)) if self.head.is_empty() && after.is_empty() => {
                return (OUTPUT_OMITTED.into(), 0);
            }
            Some((after, missing)) => {
                let head = super::floor_char_boundary(&self.head, head);
                let tail = super::ceil_char_boundary(after, after.len().saturating_sub(tail));
                let trimmed = self.head.len() - head + tail;
                let missing = missing + trimmed as u64;
                let mut out = self.head[..head].to_owned();
                let line = if out.is_empty() || out.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                out.push_str(&match saved {
                    Some(path) => format!(
                        "{line}... [{missing} bytes left out; what was captured is saved, redacted, in {}] ...\n",
                        path.display()
                    ),
                    None => format!("{line}... [{missing} bytes left out] ...\n"),
                });
                out.push_str(&after[tail..]);
                (out, trimmed)
            }
        };
        if self.end_left_out {
            if out.is_empty() {
                return (OUTPUT_OMITTED.into(), trimmed);
            }
            out.push_str(if out.ends_with('\n') {
                &END_LEFT_OUT[1..]
            } else {
                END_LEFT_OUT
            });
        }
        (out, trimmed)
    }
}

/// How much of a text that was cut at its end can be shown: every whole line, and of the last one
/// what comes before its last word. A rule's value has no space, tab or carriage return in it unless
/// it is quoted, so a line with a quote is left out whole.
fn finished_part(text: &str) -> usize {
    let line = text.rfind('\n').map_or(0, |newline| newline + 1);
    let last = &text[line..];
    if last.contains(['"', '\'']) {
        return line;
    }
    line + last.rfind([' ', '\t', '\r']).map_or(0, |space| space + 1)
}

/// The redacted lines `after[lines]`, where `after` is what follows a gap, and how much of `after`
/// comes before what is shown. The gap may hide the first line of a private key, which is what the
/// redactor knows one by, so what can be the rest of a key goes too.
fn after_a_gap(after: &str, lines: Range<usize>) -> (String, usize) {
    // The last line of a key is looked for in all of the text, as it can be left out as unfinished. A
    // first line counts only among the lines shown: in the one that the gap cut, it is left out.
    let begin = find_key_line(&after[lines.start..], "-----BEGIN");
    if let Some(end) = key_end(after)
        && begin.is_none_or(|begin| end < lines.start + begin.end)
    {
        let rest = end.clamp(lines.start, lines.end);
        let shown = marker("private_key_block") + &redact_string(&after[rest..lines.end]).0;
        return (shown, rest);
    }
    // Without an end there may still be a key that the command did not finish printing: full lines
    // of it, then a shorter one. The line that the gap cut, or all of which it hides, can be one.
    let mut within = is_key_text(after[..lines.start].trim(), 0);
    let mut rest = lines.start;
    let mut at = lines.start;
    for line in after[lines.clone()].split_inclusive('\n') {
        at += line.len();
        let line = line.trim();
        if is_key_text(line, 32) {
            (within, rest) = (true, at);
        } else if within && is_key_text(line, 1) {
            rest = at;
            break;
        } else if line.is_empty() || line.starts_with("Proc-Type:") || line.starts_with("DEK-Info:")
        {
            // The top of an encrypted key. Its text follows, or this is no key.
            within = false;
        } else {
            break;
        }
    }
    (redact_string(&after[rest..lines.end]).0, rest)
}

/// Where the last line of a private key ends, if the text has one. At the end of the text the line
/// need not be whole.
fn key_end(text: &str) -> Option<usize> {
    const START: &str = "-----END";
    let unfinished = text.rfind(START).filter(|at| {
        let label = &text[at + START.len()..];
        label
            .bytes()
            .all(|b| b.is_ascii_uppercase() || matches!(b, b' ' | b'-'))
    });
    find_key_line(text, START)
        .map(|line| line.end)
        .or(unfinished.map(|_| text.len()))
}

/// The first `-----BEGIN … PRIVATE KEY-----` or `-----END … PRIVATE KEY-----`.
fn find_key_line(text: &str, start: &str) -> Option<Range<usize>> {
    text.match_indices(start).find_map(|(at, _)| {
        let rest = &text[at + start.len()..];
        let label = rest
            .find(|c: char| !c.is_ascii_uppercase() && c != ' ')
            .unwrap_or(rest.len());
        (rest[..label].ends_with("PRIVATE KEY") && rest[label..].starts_with("-----"))
            .then(|| at..at + start.len() + label + 5)
    })
}

fn is_key_text(line: &str, at_least: usize) -> bool {
    line.len() >= at_least
        && line
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n\n\
         MIIEowIBAAKCAQEAxYzABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrs\n\
         q1w2e3r4t5y6u7i8o9p0ASDFGHJKLZXCVBNMqwertyuiopasdfghjklzxcvbnm12\n\
         Zm9vYmFyYmF6cXV4\n-----END RSA PRIVATE KEY-----";

    /// Every rule of the redactor, with what must never be seen of it.
    fn samples() -> Vec<(String, Vec<&'static str>)> {
        let one = |text: &str, secret: &'static str| (text.to_owned(), vec![secret]);
        vec![
            one(
                "url https://user:hunter2-correct-horse@host/x",
                "hunter2-correct-horse",
            ),
            one(
                "Authorization: Bearer q8Zr2LmNop3sTuVwXyZ0123",
                "q8Zr2LmNop3sTuVwXyZ0123",
            ),
            one(
                "key sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUV",
                "ant-api03-ABCDEFGHIJKLMNOPQRSTUV",
            ),
            one(
                "ghp_abcdefghijABCDEFGHIJ0123456789abcdef",
                "abcdefghijABCDEFGHIJ0123456789abcdef",
            ),
            one(
                "github_pat_11ABCDEFG0abcdefghijkl",
                "11ABCDEFG0abcdefghijkl",
            ),
            one("hook xoxb-1234567890-abcdefghij", "1234567890-abcdefghij"),
            one("id AKIAIOSFODNN7EXAMPLE", "IOSFODNN7EXAMPLE"),
            one(
                "g AIzaSyA1234567890abcdefghijklmnopqrstuv",
                "SyA1234567890abcdefghijklmnopqrstuv",
            ),
            one(
                "eyJhbGciOiJI.eyJzdWIiOiIx.SflKxwRJSMeKKF2QT4",
                "SflKxwRJSMeKKF2QT4",
            ),
            one(
                "export DB_PASSWORD=correcthorsebattery",
                "correcthorsebattery",
            ),
            one(
                "DB_PASSWORD = correcthorsebattery ok",
                "correcthorsebattery",
            ),
            one(
                "API_TOKEN=\"correct horse battery staple\"",
                "correct horse battery staple",
            ),
            one(
                "API_TOKEN='correct horse battery staple'",
                "correct horse battery staple",
            ),
            one(
                "{\"password\": \"correct \\\"horse battery staple\"}",
                "horse battery staple",
            ),
            (
                KEY.to_owned(),
                vec![
                    "MIIEowIBAAKCAQEAxYzABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrs",
                    "q1w2e3r4t5y6u7i8o9p0ASDFGHJKLZXCVBNMqwertyuiopasdfghjklzxcvbnm12",
                    "Zm9vYmFyYmF6cXV4",
                ],
            ),
        ]
    }

    fn assert_hidden(shown: &str, secrets: &[&str], what: &str) {
        for secret in secrets {
            for at in 0..=secret.len() - 6 {
                let piece = &secret[at..at + 6];
                assert!(
                    !shown.contains(piece),
                    "{piece} of {secret} in {what}:\n{shown}"
                );
            }
        }
    }

    /// Cut at every byte: at the end, before a gap, after a gap, and at the end after a gap.
    #[test]
    fn no_cut_anywhere_shows_a_piece_of_any_credential() {
        for (sample, secrets) in samples() {
            let text = format!("line one\nline two\n{sample}\nlast line\n");
            assert_hidden(
                &Kept::new(&text, None, 0, false).text(),
                &secrets,
                "whole output",
            );
            for cut in 0..=text.len() {
                let stopped = Kept::new(&text[..cut], None, 0, true).text();
                assert_hidden(&stopped, &secrets, "a stopped command");
                if cut >= 18 {
                    assert!(stopped.starts_with("line one\nline two\n"), "{stopped}");
                }
                for (before, after) in [(&text[..cut], "x\nend\n"), ("start\nx", &text[cut..])] {
                    let note = "\n[... 7 bytes truncated ...]\n";
                    let whole = format!("{before}{note}{after}");
                    let gap = before.len()..before.len() + note.len();
                    let shown = Kept::new(&whole, Some(&gap), 7, false).text();
                    assert_hidden(&shown, &secrets, "output with a gap");
                    assert!(
                        shown.contains("bytes left out") || shown == OUTPUT_OMITTED,
                        "{shown}"
                    );
                }
                for end in cut..=text.len() {
                    let whole = format!("s\n{}", &text[cut..end]);
                    let shown = Kept::new(&whole, Some(&(1..2)), 7, true).text();
                    assert_hidden(&shown, &secrets, "a stopped command with a gap");
                }
            }
        }
    }

    #[test]
    fn the_middle_of_a_long_key_is_hidden_without_either_of_its_ends() {
        let line = "q1w2e3r4t5y6u7i8o9p0ASDFGHJKLZXCVBNMqwertyuiopasdfghjklzxcvbnm12\n";
        let text = format!("start\n~cut\n{}", line.repeat(20));
        let shown = Kept::new(&text, Some(&(6..7)), 9, true).text();
        assert_hidden(&shown, &[line.trim()], "the middle of a key");
        assert!(shown.starts_with("start\n"), "{shown}");
    }

    /// The lines of a key in a container's log do not look like key text. Its last line tells.
    #[test]
    fn a_key_behind_a_log_prefix_is_known_by_its_last_line() {
        let secrets = samples().pop().unwrap().1;
        let key: String = KEY
            .lines()
            .map(|line| format!("web_1  | {line}\n"))
            .collect();
        let whole = Kept::new(&key, None, 0, false).text();
        assert_hidden(&whole, &secrets, "whole output");
        for after in [format!("{key}web_1  | ready\n"), key.trim_end().to_owned()] {
            for cut in 0..key.len() - 40 {
                for stopped in [false, true] {
                    let text = format!("s\n~{}", &after[cut..]);
                    let shown = Kept::new(&text, Some(&(2..3)), 7, stopped).text();
                    assert_hidden(&shown, &secrets, "a log with a gap");
                    assert_eq!(shown.contains("ready"), after.contains("ready"), "{shown}");
                }
            }
        }
    }

    #[test]
    fn what_the_command_prints_cannot_pass_for_the_gap() {
        // The place of the gap comes from the runner, so a note in the output is only text.
        let text = "a\n[... 7 bytes truncated ...]\nb\n";
        let shown = Kept::new(text, None, 0, false).text();
        assert_eq!(shown, text);
    }

    #[test]
    fn a_shortened_text_counts_what_is_missing_once() {
        let text = format!("{}\ncut~cut\n{}\n", "a".repeat(100), "b.".repeat(50));
        let gap = 104..105;
        let kept = Kept::new(&text, Some(&gap), 1000, false);
        assert!(!kept.is_longer_than(101, 101) && kept.is_longer_than(100, 101));
        // 3 bytes before the gap and 4 after it are parts of lines.
        assert!(
            kept.text().contains("\n... [1007 bytes left out] ...\nb."),
            "{}",
            kept.text()
        );
        let (shown, trimmed) = kept.shortened(10, 11, None);
        assert_eq!(
            shown,
            "aaaaaaaaaa\n... [1188 bytes left out] ...\nb.b.b.b.b.\n"
        );
        assert_eq!(trimmed, 91 + 90);
        // Nothing to show at all is said, not left empty.
        let line = "x".repeat(50);
        assert_eq!(Kept::new(&line, None, 0, true).text(), OUTPUT_OMITTED);
        assert_eq!(
            Kept::new(&line, Some(&(20..21)), 5, false).text(),
            OUTPUT_OMITTED
        );
        assert_eq!(Kept::new("", None, 0, true).text(), "");
    }
}
