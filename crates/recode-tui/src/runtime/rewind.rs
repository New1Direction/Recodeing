//! `/rewind` in the running terminal: the agent goes back, and the screen follows.

use crate::rewind_picker::{RewindRequest, RewindTo, TuiRewindPoint, short};
use crate::state::AppState;
use recode_agent::{Agent, RewindPoint, Rewound};
use std::time::{SystemTime, UNIX_EPOCH};

/// Most file names in one sentence.
const NAMED: usize = 5;

pub(super) async fn open_rewind_picker(agent: &Agent, state: &mut AppState) {
    match agent.rewind_points().await {
        Ok(points) => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            let now = now.map_or(0, |now| u64::try_from(now.as_millis()).unwrap_or(u64::MAX));
            let shown = |point: RewindPoint| TuiRewindPoint {
                message: point.message.as_str().to_owned(),
                text: point.text,
                age: age(now.saturating_sub(point.created_ms)),
                files: point.files.ok().map(|files| files.files.len()),
            };
            state.open_rewind_picker(points.into_iter().map(shown).collect());
        }
        Err(error) => state.push_notice(&error.to_string(), true),
    }
}

pub(super) async fn rewind(agent: &mut Agent, state: &mut AppState, request: &RewindRequest) {
    let points = match agent.rewind_points().await {
        Ok(points) => points,
        Err(error) => return state.push_notice(&error.to_string(), true),
    };
    let at = match &request.to {
        RewindTo::Back(back) => back.checked_sub(1).filter(|at| *at < points.len()),
        RewindTo::Message(id) => points.iter().position(|p| p.message.as_str() == id),
    };
    let Some(at) = at else {
        let count = points.len();
        let text =
            format!("There are {count} messages of yours to go back to in this conversation.");
        return state.push_notice(&text, true);
    };
    match agent.rewind(&points[at].message, request.files).await {
        Ok(back) => {
            let notice = said(&back);
            state.apply_rewind(back.take.as_str(), &back.messages, &back.text, &notice);
        }
        Err(error) if request.files => {
            let alone = format!(
                "{error}\nTo go back in the conversation only and leave your files: /rewind {} chat",
                at + 1
            );
            state.push_notice(&alone, true);
        }
        Err(error) => state.push_notice(&error.to_string(), true),
    }
}

fn said(back: &Rewound) -> String {
    let mut parts = vec![format!("Went back to before “{}”.", short(&back.text))];
    match &back.files {
        None => parts.push("Your files stay as they are.".into()),
        Some(files) => {
            match files.files.len() {
                0 => parts.push("No files had to go back.".into()),
                1 => parts.push(format!(
                    "{} went back; /redo brings it forward.",
                    files.files[0]
                )),
                count => parts.push(format!(
                    "{count} files went back: {}; /redo brings them forward.",
                    names(&files.files)
                )),
            }
            if !files.missed.is_empty() {
                parts.push(format!(
                    "Changed since, but too large to have been kept, so left as they are: {}.",
                    names(&files.missed)
                ));
            }
        }
    }
    // On a line of its own, so that it can be copied whole.
    let left = back.left.as_str();
    format!(
        "{}\nThe conversation as it was: /resume {left}",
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
    use recode_core::TakeId;
    use recode_ext::turn_undo::RewoundFiles;

    #[test]
    fn what_went_back_and_what_did_not_is_said_with_the_way_forward() {
        let list = |names: &[&str]| names.iter().map(|name| (*name).to_string()).collect();
        let left = TakeId::new();
        let mut back = Rewound {
            take: TakeId::new(),
            messages: Vec::new(),
            left: left.clone(),
            text: "fix it\nplease".into(),
            files: Some(RewoundFiles {
                files: list(&["a", "b", "c", "d", "e", "f", "g"]),
                missed: list(&["data.csv"]),
            }),
        };
        let text = said(&back);
        for part in [
            "before “fix it please”",
            "7 files went back: a, b, c, d, e and 2 more",
            "/redo",
            "left as they are: data.csv",
            left.as_str(),
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        back.files = None;
        assert!(said(&back).contains("Your files stay as they are."));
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
}
