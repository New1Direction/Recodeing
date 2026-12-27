//! What a page gets that is opened in the middle of a conversation: the events so far, up to a limit.
//!
//! # Limits
//!
//! - Only the newest [`MAX_EVENTS`] are kept. The page is told when the beginning is missing, and says so in an
//!   export.

const MAX_EVENTS: usize = 1_000;

/// The events of a conversation as lines of JSON, oldest first.
#[derive(Clone, Debug, Default)]
pub(crate) struct History {
    lines: Vec<String>,
    start_missing: bool,
}

impl History {
    /// `start_missing` says whether `lines` lack the beginning already.
    pub(crate) fn new(lines: Vec<String>, start_missing: bool) -> Self {
        let mut history = Self {
            lines,
            start_missing,
        };
        history.keep_newest();
        history
    }

    pub(crate) fn push(&mut self, line: String) {
        self.lines.push(line);
        self.keep_newest();
    }

    pub(crate) fn lines(&self) -> &[String] {
        &self.lines
    }

    pub(crate) fn start_missing(&self) -> bool {
        self.start_missing
    }

    fn keep_newest(&mut self) {
        let over = self.lines.len().saturating_sub(MAX_EVENTS);
        self.lines.drain(..over);
        self.start_missing |= over > 0;
    }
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
}
