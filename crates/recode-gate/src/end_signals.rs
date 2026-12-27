//! Hearing that this program is asked to end by someone who does not press Ctrl-C.
//!
//! `SIGTERM` is what `timeout`, a job that is cancelled, a service manager and the Mac app send. `SIGHUP` comes when the
//! terminal window is closed or the connection to it is lost. Left alone, both end a program at once, and what it had
//! started goes on by itself.
//!
//! Once the terminal is closed, writing there fails, and a `println!` that fails ends the program in the middle of what
//! it does. So from then on what was to go there goes nowhere.
//!
//! # Limits
//!
//! - A signal that this program was started to ignore stays ignored, as with `nohup`.
//! - Outside Unix nothing is ever heard here.

use std::io::{self, IsTerminal as _};

/// What a shell reports for a program that a signal ended: 128 and the number of the signal.
const ENDED_BY_SIGNAL: i32 = 128;

/// A request to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndSignal {
    /// `SIGTERM`.
    Terminate,
    /// `SIGHUP`.
    HangUp,
}

impl EndSignal {
    /// The exit status that says a program ended for this signal.
    pub fn exit_status(self) -> i32 {
        let number = match self {
            EndSignal::Terminate => 15,
            EndSignal::HangUp => 1,
        };
        ENDED_BY_SIGNAL + number
    }
}

/// The signals that ask this program to end. From [`EndSignals::listen`] on, they no longer end it by themselves.
pub struct EndSignals {
    #[cfg(unix)]
    terminate: Option<tokio::signal::unix::Signal>,
    #[cfg(unix)]
    hang_up: Option<tokio::signal::unix::Signal>,
    #[cfg(unix)]
    terminals: Terminals,
}

#[cfg(unix)]
impl EndSignals {
    /// Listens from now on.
    pub fn listen() -> io::Result<EndSignals> {
        use tokio::signal::unix::SignalKind;
        Ok(EndSignals {
            terminate: Self::heard(SignalKind::terminate())?,
            hang_up: Self::heard(SignalKind::hangup())?,
            terminals: Terminals::now(),
        })
    }

    fn heard(
        kind: tokio::signal::unix::SignalKind,
    ) -> io::Result<Option<tokio::signal::unix::Signal>> {
        if recode_ffi::is_ignored(kind.as_raw_value()) {
            return Ok(None);
        }
        tokio::signal::unix::signal(kind).map(Some)
    }

    /// Waits for the next one.
    pub async fn next(&mut self) -> EndSignal {
        tokio::select! {
            () = came(&mut self.terminate) => EndSignal::Terminate,
            () = came(&mut self.hang_up) => {
                self.terminals.leave();
                EndSignal::HangUp
            }
        }
    }
}

/// Which outputs of this program go to the terminal. Asked before it is closed: later nobody can tell.
#[cfg(unix)]
struct Terminals {
    out: bool,
    err: bool,
}

#[cfg(unix)]
impl Terminals {
    fn now() -> Terminals {
        Terminals {
            out: io::stdout().is_terminal(),
            err: io::stderr().is_terminal(),
        }
    }

    /// What is written there goes nowhere from now on.
    fn leave(&self) {
        let Ok(nowhere) = std::fs::OpenOptions::new().write(true).open("/dev/null") else {
            return;
        };
        if self.out {
            let _ = rustix::stdio::dup2_stdout(&nowhere);
        }
        if self.err {
            let _ = rustix::stdio::dup2_stderr(&nowhere);
        }
    }
}

#[cfg(unix)]
async fn came(signal: &mut Option<tokio::signal::unix::Signal>) {
    let came = match signal {
        Some(signal) => signal.recv().await,
        None => None,
    };
    if came.is_none() {
        std::future::pending::<()>().await;
    }
}

#[cfg(not(unix))]
impl EndSignals {
    /// Listens to nothing.
    pub fn listen() -> io::Result<EndSignals> {
        Ok(EndSignals {})
    }

    /// Never ready.
    pub async fn next(&mut self) -> EndSignal {
        std::future::pending().await
    }
}
