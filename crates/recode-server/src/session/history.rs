//! What a page gets that is opened in the middle of a conversation: the events so far, up to a limit.
//!
//! # Limits
//!
//! - Only the newest [`MAX_EVENTS`] are kept. The page is told when the beginning is missing, and says so in an
//!   export.
//! - A page that was away gets only what it missed as long as all of that is still kept. Else it gets everything
//!   that is, the question that is open, and what became of the messages that are not in it (`handed.rs`).

use std::path::{Path, PathBuf};

const MAX_EVENTS: usize = 1_000;

/// The events of a conversation as lines of JSON, oldest first. Each has a number, so that a page which lost its
/// connection can say what it has.
#[derive(Clone, Debug, Default)]
pub(crate) struct History {
    lines: Vec<String>,
    start_missing: bool,
    /// How many numbers were given before the first of `lines`.
    before: u64,
    /// The project that was open when it was loaded.
    folder: Option<PathBuf>,
}

impl History {
    /// `start_missing` says whether `lines` lack the beginning already.
    pub(crate) fn new(lines: Vec<String>, start_missing: bool) -> Self {
        let mut history = Self {
            lines,
            start_missing,
            before: 0,
            folder: None,
        };
        history.keep_newest();
        history
    }

    /// This one, loaded while the project in `folder` was open.
    pub(crate) fn of(mut self, folder: &Path) -> Self {
        self.folder = Some(folder.to_path_buf());
        self
    }

    pub(super) fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    /// This one in the place of `other`, in the same chat. No number is used twice, and one is left out: a page
    /// that has the last line of `other` has none of this one.
    pub(crate) fn in_place_of(mut self, other: &Self) -> Self {
        self.before += other.last() + 1;
        self
    }

    /// Adds `line` and returns it with its number, as every page gets it.
    pub(crate) fn push(&mut self, line: String) -> String {
        let numbered = numbered(self.last() + 1, &line);
        self.lines.push(line);
        self.keep_newest();
        numbered
    }

    pub(crate) fn lines(&self) -> &[String] {
        &self.lines
    }

    /// What a page gets that has everything up to the line with the number `seen`, or that has nothing. The
    /// flag says whether it can keep what it has: these lines follow on that.
    pub(crate) fn for_page(&self, seen: Option<u64>) -> (Vec<String>, bool) {
        match seen {
            Some(seen) if (self.before..=self.last()).contains(&seen) => {
                (self.lines_from(seen + 1), true)
            }
            _ => (self.lines_from(0), false),
        }
    }

    /// The number of the newest line.
    pub(super) fn last(&self) -> u64 {
        self.before + self.lines.len() as u64
    }

    fn lines_from(&self, number: u64) -> Vec<String> {
        let kept = (self.before + 1..).zip(&self.lines);
        kept.filter(|(own, _)| *own >= number)
            .map(|(own, line)| numbered(own, line))
            .collect()
    }

    pub(crate) fn start_missing(&self) -> bool {
        self.start_missing
    }

    fn keep_newest(&mut self) {
        let over = self.lines.len().saturating_sub(MAX_EVENTS);
        self.lines.drain(..over);
        self.before += over as u64;
        self.start_missing |= over > 0;
    }
}

/// `line` is an object that has at least its `type`.
fn numbered(number: u64, line: &str) -> String {
    let rest = line.get(1..).unwrap_or_default();
    format!("{{\"n\":{number},{rest}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_history_that_lost_its_beginning_says_so() {
        let lines = |count: usize| (0..count).map(|at| at.to_string()).collect();
        let mut history = History::new(lines(MAX_EVENTS), false);
        assert!(!history.start_missing());
        history.push("newest".into());
        assert!(history.start_missing());
        assert_eq!(history.lines().len(), MAX_EVENTS);
        assert_eq!(history.lines()[0], "1");
        assert_eq!(history.lines().last().unwrap(), "newest");

        assert!(History::new(lines(MAX_EVENTS + 1), false).start_missing());
        assert!(History::new(lines(1), true).start_missing());
    }

    #[test]
    fn a_page_gets_what_follows_the_line_it_has_or_everything() {
        let line = |at: usize| format!(r#"{{"at":{at}}}"#);
        let numbered = |at: usize, n: usize| format!(r#"{{"n":{n},"at":{at}}}"#);
        let mut history = History::new(vec![line(1), line(2)], false);
        assert_eq!(history.push(line(3)), numbered(3, 3));
        let all = vec![numbered(1, 1), numbered(2, 2), numbered(3, 3)];
        assert_eq!(history.for_page(None), (all.clone(), false));
        assert_eq!(history.for_page(Some(1)), (all[1..].to_vec(), true));
        assert_eq!(history.for_page(Some(3)), (Vec::new(), true));
        assert_eq!(history.for_page(Some(4)), (all, false), "from elsewhere");

        // What the page has is no longer followed by what is kept.
        for at in 4..=MAX_EVENTS + 2 {
            history.push(line(at));
        }
        assert_eq!(history.for_page(Some(1)).0.len(), MAX_EVENTS);
        assert!(!history.for_page(Some(1)).1);
        assert_eq!(history.for_page(Some(2)).0[0], numbered(3, 3));
        assert!(history.for_page(Some(2)).1);
    }

    #[test]
    fn another_conversation_in_the_same_chat_does_not_look_like_more_of_the_first() {
        let line = || r#"{"a":1}"#.to_string();
        let first = History::new(vec![line(), line()], false);
        for lines in [0, 1] {
            let second = History::new(vec![line(); lines], false).in_place_of(&first);
            for seen in [0, 1, 2] {
                assert!(!second.for_page(Some(seen)).1, "{lines} {seen}");
            }
        }
    }
}
