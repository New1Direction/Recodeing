//! Saved conversations as lines of text, for `--list-takes` and `--search-takes`.

use anyhow::{Result, bail};
use recode_store::{Store, Take};
use std::path::Path;

const LISTED: usize = 50;

/// `--list-takes`: the newest conversations of all projects. That there are more is said beside the
/// output, which holds conversations only.
pub(crate) fn print_newest(database: &Path) -> Result<()> {
    let store = Store::open(database)?;
    store.recover()?;
    let mut takes = store.saved_conversations(LISTED + 1, |_| true)?;
    let more = takes.len() > LISTED;
    takes.truncate(LISTED);
    print(takes)?;
    if more {
        eprintln!(
            "These are the {LISTED} newest. To find older ones: recode --search-takes 'repo:FOLDER' for a project's, or words from the conversation."
        );
    }
    Ok(())
}

pub(crate) fn print(takes: impl IntoIterator<Item = Take>) -> Result<()> {
    for take in takes {
        let model = safe_field(&take.model.to_string())?;
        let project = safe_field(&take.project_root)?;
        let title = match take.title.as_deref() {
            None => "untitled".to_owned(),
            Some(title) if title.len() > 64 * 1024 => "[title omitted: too long]".to_owned(),
            Some(title) => safe_field(title)?,
        };
        println!(
            "{}  {}  {}  {:?}  title: {:?}",
            take.id, take.state, model, project, title
        );
    }
    Ok(())
}

fn safe_field(text: &str) -> Result<String> {
    const MAX_BYTES: usize = 2048;
    let (clean, _) = recode_tape::redact::redact_string(text);
    if recode_tape::redact::redact_string(&clean).0 != clean {
        bail!("a saved conversation field could not be redacted safely");
    }
    let mut result: String = clean
        .chars()
        .map(|ch| if ch.is_control() { '\u{fffd}' } else { ch })
        .collect();
    if result.len() > MAX_BYTES {
        let mut end = MAX_BYTES;
        while !result.is_char_boundary(end) {
            end -= 1;
        }
        result.truncate(end);
        result.push_str(" [shortened]");
    }
    Ok(result)
}
