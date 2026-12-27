//! Shows what the dashboard has to say outside any answer: a line on standard error for each warning that
//! it logs, such as a list that could not be saved.
//!
//! # Limits
//!
//! - Only `recode dashboard` and `recode desktop` show them. In the terminal UI such a line would land in the
//!   middle of the screen.
//! - Only warnings and errors of Recodeing's own code. The same one several times in a row is shown once.
//! - The Mac app does not show them. It writes them to `~/Library/Logs/Recodeing.log`. What a person has to know is
//!   in the answer to the page.

use crate::terminal::terminal_safe_field;
use std::fmt::{self, Write as _};
use std::io;
use std::sync::{Mutex, PoisonError};
use tracing::field::{Field, Visit};
use tracing::level_filters::LevelFilter;
use tracing::{Event, Level, Metadata, Subscriber, span};

pub(crate) fn show_warnings() {
    let show = |line: &str| write_line(io::stderr().lock(), line);
    // It fails only when somebody else shows them already.
    let _ = tracing::subscriber::set_global_default(Warnings::new(show));
}

fn write_line(mut to: impl io::Write, line: &str) {
    // `eprintln!` ends the thread when nobody reads standard error any more, and the work goes on without a reader.
    let _ = writeln!(to, "recode: {line}");
}

/// Hands each warning to `show` as one line.
struct Warnings<F> {
    show: F,
    last: Mutex<String>,
}

impl<F: Fn(&str)> Warnings<F> {
    fn new(show: F) -> Self {
        Self {
            show,
            last: Mutex::default(),
        }
    }
}

impl<F: Fn(&str) + Send + Sync + 'static> Subscriber for Warnings<F> {
    fn enabled(&self, about: &Metadata<'_>) -> bool {
        about.is_event() && *about.level() <= Level::WARN && about.target().starts_with("recode")
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(LevelFilter::WARN)
    }

    fn event(&self, event: &Event<'_>) {
        let mut text = Text::default();
        event.record(&mut text);
        let line = terminal_safe_field(&text.line());
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if *last != line {
            (self.show)(&line);
            *last = line;
        }
    }

    // Recodeing's code has no spans, and those of others are not looked at.
    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }
    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn enter(&self, _: &span::Id) {}
    fn exit(&self, _: &span::Id) {}
}

/// What an event says, and what it names beside that.
#[derive(Default)]
struct Text {
    message: String,
    named: Vec<String>,
}

impl Text {
    fn line(&self) -> String {
        if self.named.is_empty() {
            return self.message.clone();
        }
        format!("{} ({})", self.message, self.named.join(", "))
    }
}

impl Visit for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            // Writing to a string does not fail.
            let _ = write!(self.message, "{value:?}");
        } else {
            self.named.push(format!("{}: {value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_debug(field, &format_args!("{value}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn shown(log: impl FnOnce()) -> Vec<String> {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let kept = lines.clone();
        let warnings = Warnings::new(move |line: &str| kept.lock().unwrap().push(line.to_owned()));
        tracing::subscriber::with_default(warnings, log);
        lines.lock().unwrap().clone()
    }

    /// As with `recode dashboard 2>&1 | head`, when `head` has ended.
    #[test]
    fn a_warning_that_nobody_can_read_ends_nothing() {
        struct Closed;
        impl std::io::Write for Closed {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        write_line(Closed, "the list was not saved");
        let mut read = Vec::new();
        write_line(&mut read, "the list was not saved");
        assert_eq!(read, b"recode: the list was not saved\n");
    }

    #[test]
    fn a_warning_is_one_line_with_what_it_names() {
        let error = std::io::Error::other("no space left\n\u{1b}[2J");
        let lines = shown(|| {
            tracing::warn!("the list was not saved: {error}");
            tracing::error!(job = "bots", %error, "a pass failed");
        });
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("the list was not saved: no space left"));
        assert!(lines[1].starts_with("a pass failed (job: bots, error: no space left"));
        assert!(!lines.concat().contains(['\n', '\u{1b}']), "{lines:?}");
    }

    #[test]
    fn only_warnings_of_recodeing_are_shown_and_each_once_in_a_row() {
        let lines = shown(|| {
            tracing::info!("nothing to worry about");
            tracing::warn!(target: "hyper", "somebody else's");
            for text in ["one", "one", "two", "one"] {
                tracing::warn!("{text}");
            }
        });
        assert_eq!(lines, ["one", "two", "one"]);
    }
}
