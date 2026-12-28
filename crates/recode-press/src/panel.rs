//! Panels: pressings that the dashboard's Home shows, with what the person lets them read.
//!
//! A page says that it is a panel, and what it asks to read, with one tag in its `index.html`:
//!
//! ```html
//! <meta name="recode-panel" content="agents costs">
//! ```
//!
//! The declaration is part of the page, so every version has its own. A version that asks for more than
//! the person allowed gets only what was allowed until they are asked again. Nothing here gives a page
//! anything: the dashboard pins it, asks the person and hands over the data.
//!
//! Limits: only the first [`HEAD_BYTES`] of `index.html` are looked at, and the first such tag counts.
//! The tag is found by its text, so one inside a comment counts too.

use crate::files::INDEX;
use crate::{Press, PressError, PressingId};
use serde::Serialize;
use std::io::Read as _;

/// How much of `index.html` is searched for the tag.
pub const HEAD_BYTES: u64 = 64 * 1024;
const NAME: &str = "recode-panel";

/// What a panel may ask to read: its name in the tag, and what the person is told it is.
pub const READS: [(&str, &str); 4] = [
    (
        "agents",
        "your conversations: title or first words, project, model, state, tokens and cost",
    ),
    (
        "costs",
        "totals of tokens and cost, by model and by kind of work",
    ),
    (
        "tools",
        "which tools ran, how long they took and which failed",
    ),
    ("corrections", "the mistakes you reported, in your words"),
];

/// What a page declares.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Declared {
    /// Names from [`READS`], each once, in the order of that list.
    pub reads: Vec<String>,
    /// Names this version of Recodeing does not have. They are said, never quietly dropped.
    pub unknown: Vec<String>,
}

/// What `html` declares, or `None` when it is not a panel.
pub fn declared(html: &str) -> Option<Declared> {
    // The same length as `html`, so a place in one is a place in the other.
    let lower = html.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find("<meta") {
        let start = from + at + "<meta".len();
        let end = lower[start..].find('>').map_or(lower.len(), |n| start + n);
        let tag = &html[start..end];
        if attribute(tag, "name").is_some_and(|name| name.eq_ignore_ascii_case(NAME)) {
            return Some(asked(attribute(tag, "content").unwrap_or_default()));
        }
        from = end;
    }
    None
}

fn asked(content: &str) -> Declared {
    let names: Vec<String> = content
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|name| !name.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let known = READS.iter().map(|(name, _)| *name);
    let reads = known.filter(|known| names.iter().any(|name| name == known));
    let mut unknown: Vec<String> = Vec::new();
    for name in &names {
        let is_known = READS.iter().any(|(known, _)| known == name);
        if !is_known && !unknown.contains(name) && unknown.len() < READS.len() {
            unknown.push(name.chars().take(32).collect());
        }
    }
    Declared {
        reads: reads.map(str::to_owned).collect(),
        unknown,
    }
}

/// The value of the attribute `wanted` in the inside of a tag.
fn attribute<'a>(tag: &'a str, wanted: &str) -> Option<&'a str> {
    let mut rest = tag;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(rest.len());
        if end == 0 {
            return None;
        }
        let name = &rest[..end];
        rest = rest[end..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
            let (found, left) = match quote {
                Some(quote) => after[1..].split_once(quote).unwrap_or((&after[1..], "")),
                None => {
                    let end = after.find(char::is_whitespace).unwrap_or(after.len());
                    after.split_at(end)
                }
            };
            (value, rest) = (found, left);
        }
        if name.eq_ignore_ascii_case(wanted) {
            return Some(value);
        }
    }
}

impl Press {
    /// What the page of `version` declares, or `None` when it is not a panel.
    pub fn panel(&self, id: &PressingId, version: u32) -> Result<Option<Declared>, PressError> {
        let file = self.open_file(id, version, INDEX)?;
        let mut head = Vec::new();
        std::fs::File::open(&file.blob)?
            .take(HEAD_BYTES)
            .read_to_end(&mut head)?;
        Ok(declared(&String::from_utf8_lossy(&head)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reads(html: &str) -> Option<Vec<String>> {
        declared(html).map(|found| found.reads)
    }

    #[test]
    fn a_page_without_the_tag_is_no_panel() {
        assert_eq!(
            declared("<!DOCTYPE html><meta charset=utf-8><p>recode-panel"),
            None
        );
        assert_eq!(
            declared("<meta name=viewport content=\"recode-panel\">"),
            None
        );
        assert_eq!(declared(""), None);
        assert_eq!(declared("<meta"), None);
    }

    #[test]
    fn the_tag_is_read_in_every_way_it_can_be_written() {
        for tag in [
            r#"<meta name="recode-panel" content="costs agents">"#,
            "<META CONTENT='agents, costs' NAME='Recode-Panel' />",
            "<meta charset=utf-8><meta\n  name = recode-panel\n  content = \"agents\tcosts agents\">",
        ] {
            let expected = Some(vec!["agents".to_owned(), "costs".to_owned()]);
            assert_eq!(reads(tag), expected, "{tag}");
        }
        assert_eq!(reads("<meta name=recode-panel>"), Some(Vec::new()));
        assert_eq!(
            reads("<meta name=recode-panel content=agents>"),
            Some(vec!["agents".into()])
        );
    }

    #[test]
    fn a_name_that_is_not_known_is_said() {
        let found = declared("<meta name=recode-panel content='agents keys Keys é'>").unwrap();
        assert_eq!(found.reads, ["agents"]);
        assert_eq!(found.unknown, ["keys", "é"]);
    }
}
