//! `/rewind` as a person types it, and what is said before and after. The work is done by
//! [`Agent::rewind`].

use super::{NAMED, RecoveryError};
use crate::turn_undo::{cut_off_text, missed_text};
use crate::{Agent, RewindPoint, Rewound};
use recode_tape::redact::redact_string;
use std::time::{SystemTime, UNIX_EPOCH};

/// Most messages listed. `/rewind <n>` reaches older ones.
pub const REWIND_POINTS_SHOWN: usize = 12;
/// Of what a person wrote. An entry of the list has to fit on one line of a small terminal.
const LONGEST_TEXT: usize = 36;
pub const REWIND_USAGE: &str = "Usage: /rewind to choose, or /rewind <n> [chat] to go back to before your n-th message, counted from the last. With `chat` your files stay as they are.";
pub const NOTHING_TO_GO_BACK_TO: &str = "There is no message of yours to go back to yet.";

/// Which message to go back to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RewindTo {
    /// By its id.
    Message(String),
    /// Counted from the last one, which is 1.
    Back(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindRequest {
    pub to: RewindTo,
    /// Whether the project's files go back too.
    pub files: bool,
}

/// What `/rewind` with some words after it asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RewindCommand {
    /// Show the messages to choose from.
    List,
    Go(RewindRequest),
}

/// Reads what was typed after `/rewind`. `None`: say [`REWIND_USAGE`].
pub fn rewind_command(arg: &str) -> Option<RewindCommand> {
    let words: Vec<&str> = arg.split_whitespace().collect();
    let (number, files) = match words[..] {
        [] => return Some(RewindCommand::List),
        [number] => (number, true),
        [number, "chat"] => (number, false),
        _ => return None,
    };
    let back = number.parse().ok().filter(|back| *back > 0)?;
    let to = RewindTo::Back(back);
    Some(RewindCommand::Go(RewindRequest { to, files }))
}

impl Agent {
    /// Go back as `request` says. Nothing changes when the error comes, and it says what else
    /// can be done.
    pub async fn go_back(&mut self, request: &RewindRequest) -> Result<Rewound, RecoveryError> {
        let points = self.rewind_points().await?;
        let at = match &request.to {
            RewindTo::Back(back) => back.checked_sub(1).filter(|at| *at < points.len()),
            RewindTo::Message(id) => points.iter().position(|p| p.message.as_str() == id),
        };
        let at = at.ok_or(RecoveryError::NoSuchMessage(points.len()))?;
        let went = self.rewind(&points[at].message, request.files).await;
        went.map_err(|error| {
            if request.files {
                let (error, back) = (Box::new(error), at + 1);
                RecoveryError::FilesStay { error, back }
            } else {
                RecoveryError::Agent(error)
            }
        })
    }
}

/// The first line of what a person wrote, cut to fit a list or a sentence.
pub fn short(text: &str) -> String {
    let clean = redact_string(text).0;
    let line = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut cut: String = line.chars().take(LONGEST_TEXT).collect();
    if cut.len() < line.len() {
        cut.push('…');
    }
    cut
}

/// One message in the list. `files` changed since; `None` when they cannot go back.
pub fn point_line(text: &str, age: &str, files: Option<usize>) -> String {
    let files = match files {
        None => "files stay".into(),
        Some(0) => "no files".into(),
        Some(1) => "1 file".into(),
        Some(count) => format!("{count} files"),
    };
    format!("{}  ({age} · {files})", short(text))
}

/// The messages to choose from as text, newest first, for a front end without a picker.
pub fn listed_points(points: &[RewindPoint]) -> String {
    if points.is_empty() {
        return NOTHING_TO_GO_BACK_TO.into();
    }
    let mut lines = vec!["Go back to before which message? The last one is 1.".to_owned()];
    for (at, point) in points.iter().take(REWIND_POINTS_SHOWN).enumerate() {
        let files = point.files.as_ref().ok().map(|files| files.files.len());
        let line = point_line(&point.text, &ago(point.created_ms), files);
        lines.push(format!("  {}. {line}", at + 1));
    }
    let older = points.len().saturating_sub(REWIND_POINTS_SHOWN);
    if older > 0 {
        lines.push(format!("  {older} older: /rewind <n>."));
    }
    lines.push(
        "/rewind <n> also takes back the files changed since; /rewind <n> chat leaves them as \
         they are."
            .into(),
    );
    lines.join("\n")
}

/// What went back and what did not, and the way forward. `resume` is how this front end opens the
/// conversation that was left, such as `/resume`.
pub fn went_back(back: &Rewound, resume: &str) -> String {
    let mut parts = vec![format!("Went back to before “{}”.", short(&back.text))];
    match &back.files {
        None => parts.push("Your files stay as they are.".into()),
        Some(files) => {
            match files.files.len() {
                0 if files.cut_off.is_empty() => parts.push("No files had to go back.".into()),
                0 => parts.push("No files went back.".into()),
                1 => parts.push(format!(
                    "{} went back; /redo brings it forward.",
                    files.files[0]
                )),
                count => parts.push(format!(
                    "{count} files went back: {}; /redo brings them forward.",
                    names(&files.files)
                )),
            }
            parts.extend(missed_text(&files.missed));
            parts.extend(cut_off_text(&files.cut_off));
        }
    }
    // On a line of its own, so that it can be copied whole.
    let left = back.left.as_str();
    format!(
        "{}\nThe conversation as it was: {resume} {left}",
        parts.join(" ")
    )
}

fn names(files: &[String]) -> String {
    let first: Vec<&str> = files.iter().take(NAMED).map(String::as_str).collect();
    match files.len().saturating_sub(NAMED) {
        0 => first.join(", "),
        more => format!("{} and {more} more", first.join(", ")),
    }
}

/// How long ago a time in milliseconds since the Unix epoch was, in words.
pub fn ago(created_ms: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| u64::try_from(now.as_millis()).unwrap_or(u64::MAX));
    age(now.saturating_sub(created_ms))
}

fn age(ms: u64) -> String {
    match ms / 60_000 {
        0 => "just now".into(),
        minutes @ 1..60 => format!("{minutes} min ago"),
        minutes @ 60..1440 => format!("{} h ago", minutes / 60),
        minutes => format!("{} d ago", minutes / 1440),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn_undo::{CutOff, RewoundFiles};
    use recode_core::{MessageId, TakeId};

    fn list(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    #[test]
    fn what_went_back_and_what_did_not_is_said_with_the_way_forward() {
        let left = TakeId::new();
        let mut back = Rewound {
            take: TakeId::new(),
            messages: Vec::new(),
            left: left.clone(),
            text: "fix it\nplease".into(),
            files: Some(RewoundFiles {
                files: list(&["a", "b", "c", "d", "e", "f", "g"]),
                missed: list(&["data.csv"]),
                cut_off: vec![CutOff::default()],
            }),
        };
        let text = went_back(&back, "/resume");
        for part in [
            "before “fix it please”",
            "7 files went back: a, b, c, d, e and 2 more",
            "/redo",
            "stay as they are, because there is no copy of them (over the 1,500-file or 16 MB snapshot limit, over 512 KB, a link, or the disk was full): `data.csv`",
            "A change right before that may not have been recorded",
            &format!("/resume {left}"),
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        // Nothing is known to have changed, which is not that nothing did.
        let patch = CutOff {
            during: Some("patch".into()),
            ..CutOff::default()
        };
        back.files = Some(RewoundFiles {
            cut_off: vec![patch],
            ..RewoundFiles::default()
        });
        let text = went_back(&back, "/resume");
        assert!(
            text.contains("No files went back. Recodeing was stopped"),
            "{text}"
        );
        assert!(text.contains("its last call (`patch`)"), "{text}");
        back.files = None;
        assert!(went_back(&back, "/resume").contains("Your files stay as they are."));
    }

    #[test]
    fn an_age_is_in_its_largest_unit() {
        let minute = 60_000;
        let ages = [0, 59 * minute, 60 * minute, 1439 * minute, 2880 * minute].map(age);
        assert_eq!(
            ages,
            ["just now", "59 min ago", "1 h ago", "23 h ago", "2 d ago"]
        );
    }

    #[test]
    fn a_number_a_number_with_chat_and_nothing_else_is_understood() {
        let go = |back, files| {
            let to = RewindTo::Back(back);
            Some(RewindCommand::Go(RewindRequest { to, files }))
        };
        assert_eq!(rewind_command("  "), Some(RewindCommand::List));
        assert_eq!(rewind_command("2"), go(2, true));
        assert_eq!(rewind_command(" 3  chat "), go(3, false));
        for wrong in ["0", "-1", "chat", "2 files", "2 chat now", "last"] {
            assert_eq!(rewind_command(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_long_list_is_cut_and_says_how_to_reach_the_rest() {
        let point = |text: String, files| RewindPoint {
            message: MessageId::new(),
            text,
            created_ms: u64::MAX,
            files,
        };
        let some = Ok(RewoundFiles {
            files: list(&["a", "b"]),
            ..RewoundFiles::default()
        });
        let mut points = vec![point("the\nlast".into(), some)];
        points.extend((0..13).map(|n| point(format!("older {n}"), Err("gone".into()))));
        let text = listed_points(&points);
        assert!(
            text.contains("  1. the last  (just now · 2 files)"),
            "{text}"
        );
        assert!(
            text.contains("  2. older 0  (just now · files stay)"),
            "{text}"
        );
        assert!(text.contains(" 12. ") && !text.contains(" 13. "), "{text}");
        assert!(text.contains("2 older: /rewind <n>."), "{text}");
        assert_eq!(listed_points(&[]), NOTHING_TO_GO_BACK_TO);
    }
}
