//! Reading a secret at the terminal without showing it.
//!
//! `recode setup` reads a pasted API key with the terminal's echo turned off, so the key never
//! shows on screen. `ECHONL` stays on, so Enter still moves to the next line. Echo goes off before
//! the prompt is printed, so a fast paste is hidden too.
//!
//! # Limits
//! - Unix only. On other systems, and on a terminal whose echo cannot be turned off, setup refuses
//!   to read the key (`echo_off_unavailable`) and says to set the environment variable instead.
//!   It never falls back to a read that shows the key.
//! - The saved terminal settings are put back on a normal return, on an error and on Ctrl-C. On
//!   Ctrl-C anything typed but not yet entered is discarded. A process ended by another signal
//!   (Ctrl-\, `kill`) while the prompt is open leaves echo off; `stty echo` turns it back on.
//! - Only echo is changed. The line is still edited by the terminal, so Backspace works but is
//!   not shown.

use anyhow::Result;

/// The code on the error when echo cannot be turned off.
const ECHO_OFF_UNAVAILABLE: &str = "echo_off_unavailable";

/// What came back from a hidden read.
pub(crate) enum HiddenLine {
    /// The line as read, with its line ending if one was typed.
    Entered(String),
    /// The person pressed Ctrl-C. Echo is back on and nothing typed was kept.
    Interrupted,
}

fn refusal(env_name: &str, reason: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "the key was not read because {reason}, and it would have shown on screen; \
         set {env_name} in your environment instead ({ECHO_OFF_UNAVAILABLE})"
    )
}

/// Prints `prompt` and reads one line from standard input with echo off.
#[cfg(unix)]
pub(crate) async fn read_hidden_line(prompt: &str, env_name: &str) -> Result<HiddenLine> {
    use anyhow::Context;
    use std::io::{self, BufRead, Write};
    use tokio::signal::unix::{SignalKind, signal};

    // Listen for Ctrl-C before echo goes off. A Ctrl-C between the two would otherwise end the
    // process with echo still off.
    let mut interrupt = signal(SignalKind::interrupt()).context("could not listen for Ctrl-C")?;
    let mut echo = unix::EchoOff::begin(io::stdin()).map_err(|error| {
        refusal(
            env_name,
            &format!("this terminal's echo could not be turned off ({error})"),
        )
    })?;
    print!("{prompt}");
    io::stdout().flush().context("could not show the prompt")?;
    let read = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line).map(|_| line)
    });
    tokio::select! {
        biased;
        _ = interrupt.recv() => {
            echo.restore(unix::Pending::Discard);
            Ok(HiddenLine::Interrupted)
        }
        joined = read => {
            echo.restore(unix::Pending::Keep);
            let line = joined
                .context("the key reader stopped")?
                .context("could not read the key")?;
            Ok(HiddenLine::Entered(line))
        }
    }
}

/// Prints nothing and refuses: this system has no way to turn echo off here.
#[cfg(not(unix))]
pub(crate) async fn read_hidden_line(_prompt: &str, env_name: &str) -> Result<HiddenLine> {
    Err(refusal(
        env_name,
        "recode cannot turn off the terminal's echo on this system",
    ))
}

#[cfg(unix)]
mod unix {
    use rustix::termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcsetattr};
    use std::io;
    use std::os::fd::AsFd;

    /// The code on the warning when the saved settings could not be put back.
    const ECHO_RESTORE_FAILED: &str = "echo_restore_failed";

    /// What to do with input typed but not yet entered when echo comes back on.
    pub(super) enum Pending {
        Keep,
        Discard,
    }

    /// The modes with echo off: no character is shown, but Enter still starts a new line.
    pub(super) fn quiet_modes(modes: LocalModes) -> LocalModes {
        (modes - LocalModes::ECHO) | LocalModes::ECHONL
    }

    /// Echo turned off on a terminal. Dropping it puts the saved settings back.
    pub(super) struct EchoOff<F: AsFd> {
        terminal: F,
        saved: Option<Termios>,
    }

    impl<F: AsFd> EchoOff<F> {
        pub(super) fn begin(terminal: F) -> io::Result<Self> {
            let saved = tcgetattr(&terminal)?;
            let mut quiet = saved.clone();
            quiet.local_modes = quiet_modes(saved.local_modes);
            tcsetattr(&terminal, OptionalActions::Now, &quiet)?;
            let guard = Self {
                terminal,
                saved: Some(saved),
            };
            // tcsetattr succeeds when any one change took effect, so read the settings back.
            if tcgetattr(&guard.terminal)?
                .local_modes
                .contains(LocalModes::ECHO)
            {
                return Err(io::Error::other("the terminal kept echo on"));
            }
            Ok(guard)
        }

        /// Puts the saved settings back. A failure is reported, since the person's terminal is
        /// then left without echo and only they can fix it.
        pub(super) fn restore(&mut self, pending: Pending) {
            let Some(saved) = self.saved.take() else {
                return;
            };
            let when = match pending {
                Pending::Keep => OptionalActions::Now,
                Pending::Discard => OptionalActions::Flush,
            };
            if let Err(error) = tcsetattr(&self.terminal, when, &saved) {
                eprintln!(
                    "warning: could not turn the terminal's echo back on ({error}); \
                     run `stty echo` ({ECHO_RESTORE_FAILED})"
                );
            }
        }
    }

    impl<F: AsFd> Drop for EchoOff<F> {
        fn drop(&mut self) {
            self.restore(Pending::Keep);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusal_names_the_variable_and_carries_the_code() {
        let message = refusal("GEMINI_API_KEY", "the terminal kept echo on").to_string();
        assert!(message.contains("set GEMINI_API_KEY in your environment instead"));
        assert!(message.contains("(echo_off_unavailable)"));
        assert!(message.contains("the key was not read"));
    }

    #[cfg(unix)]
    #[test]
    fn quiet_modes_hide_characters_but_keep_the_new_line_and_ctrl_c() {
        use rustix::termios::LocalModes;

        // As a shell leaves a terminal: echo, line editing and signals on.
        let shell = LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG;
        let quiet = unix::quiet_modes(shell);
        assert!(!quiet.contains(LocalModes::ECHO));
        assert!(quiet.contains(LocalModes::ECHONL));
        assert!(quiet.contains(LocalModes::ICANON));
        assert!(quiet.contains(LocalModes::ISIG));
    }

    #[cfg(unix)]
    #[test]
    fn echo_cannot_be_turned_off_on_something_that_is_not_a_terminal() {
        let file = tempfile::tempfile().expect("temp file");
        assert!(unix::EchoOff::begin(&file).is_err());
    }
}
