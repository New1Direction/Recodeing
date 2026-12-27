//! What stops a run. Ctrl-C stops the work in hand and, when there is none, the program. Whoever asks the program to
//! end, or closes its terminal, stops the work and then the program.
//!
//! # Limits
//!
//! - Work that has not stopped [`LONGEST_END`] after the program was asked to end is killed, whatever it was doing.
//! - Only a conversation, a swarm, worktree tasks and a repair of `recode ci` listen. Other commands end at once.
//! - A `recode` that a command of another one's model started has two seconds, not five. If its own command does not
//!   listen, that one goes on.

use anyhow::{Context as _, Result};
use recode_core::CancellationToken;
use recode_gate::end_signals::{EndSignal, EndSignals};
use recode_gate::programs;
use std::io::Write as _;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::process::{Child, Command};

/// How long the work and the MCP servers may take to stop once the program was asked to end. Another `recode` that has this
/// one as a check, a hook or a helper kills it after [`programs::GRACE`], and then nothing could stop what runs here.
const LONGEST_END: Duration = Duration::from_secs(4);
const _: () = assert!(LONGEST_END.as_secs() < programs::GRACE.as_secs());
/// The same for a command that runs another `recode` as a part of its work, which has [`LONGEST_END`] itself.
const LONGEST_PART: Duration = Duration::from_secs(6);
const _: () = assert!(LONGEST_PART.as_secs() > programs::GRACE.as_secs());
/// What a dashboard may still wait for once it has closed, such as an answer of `gh` that nobody needs any more.
#[cfg(feature = "dashboard")]
const LEFT_OVER: Duration = Duration::from_secs(5);
/// The end of that time, in which everything that still runs is asked to end before it is killed.
const LAST_MOMENT: Duration = Duration::from_millis(700);
/// How long the last words may take: who reads them may not read any more.
const LAST_WORDS: Duration = Duration::from_millis(300);
/// What a shell reports for a program that Ctrl-C ended.
const ENDED_BY_CTRL_C: i32 = 130;

pub(crate) struct InterruptState {
    active: Mutex<Option<CancellationToken>>,
    pub(crate) awaiting_input: AtomicBool,
    /// The terminal UI has the screen, and says itself what happened.
    pub(crate) on_screen: AtomicBool,
    pub(crate) mcp: Mutex<Option<recode_mcp::Hub>>,
    pub(crate) mcp_shutdown: tokio::sync::Mutex<()>,
    /// Set once the program was asked to end, with the exit status for that.
    ending: OnceLock<i32>,
}

/// The program was asked to end, and what it was doing came to that end.
#[derive(Debug, thiserror::Error)]
#[error("{said}")]
struct Ended {
    exit_status: i32,
    said: String,
}

impl recode_core::Coded for Ended {
    fn code(&self) -> &'static str {
        "asked_to_end"
    }
}

/// Ends the program with the exit status of the signal when `error` is about one.
pub(crate) fn exit_if_ended(error: &anyhow::Error) {
    if let Some(ended) = error.downcast_ref::<Ended>() {
        say(&format!(
            "Error: {}",
            super::terminal_safe_field(&ended.to_string())
        ));
        std::process::exit(ended.exit_status);
    }
}

pub(crate) fn install_interrupts() -> Result<Arc<InterruptState>> {
    let state = Arc::new(InterruptState {
        active: Mutex::new(None),
        awaiting_input: AtomicBool::new(false),
        on_screen: AtomicBool::new(false),
        mcp: Mutex::new(None),
        mcp_shutdown: tokio::sync::Mutex::new(()),
        ending: OnceLock::new(),
    });
    let mut requests = Requests::listen()?;
    let handler = state.clone();
    tokio::spawn(async move {
        while let Some(request) = requests.next().await {
            handler.heed(request).await;
        }
    });
    Ok(state)
}

#[derive(Clone, Copy)]
enum Request {
    /// Ctrl-C.
    Stop,
    End(EndSignal),
}

struct Requests {
    #[cfg(unix)]
    interrupts: tokio::signal::unix::Signal,
    ends: EndSignals,
}

impl Requests {
    fn listen() -> std::io::Result<Requests> {
        Ok(Requests {
            #[cfg(unix)]
            interrupts: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?,
            ends: EndSignals::listen()?,
        })
    }

    async fn next(&mut self) -> Option<Request> {
        #[cfg(unix)]
        let interrupt = self.interrupts.recv();
        #[cfg(not(unix))]
        let interrupt = async { tokio::signal::ctrl_c().await.ok() };
        tokio::select! {
            came = interrupt => came.map(|()| Request::Stop),
            signal = self.ends.next() => Some(Request::End(signal)),
        }
    }
}

impl InterruptState {
    /// Says which work a request stops. `None` when it is over.
    pub(crate) fn working(&self, cancel: Option<CancellationToken>) -> Result<()> {
        let mut active = self
            .active
            .lock()
            .map_err(|_| anyhow::anyhow!("interrupt controller unavailable"))?;
        *active = cancel;
        Ok(())
    }

    /// Whether the program was asked to end: nothing new is to be started.
    pub(crate) fn is_ending(&self) -> bool {
        self.ending.get().is_some()
    }

    /// What the run came to. After a request to end, that is the end that was asked for.
    pub(crate) fn outcome(&self, done: Result<()>) -> Result<()> {
        let Some(exit_status) = self.ending.get().copied() else {
            return done;
        };
        let said = done.map_or_else(
            |error| format!("{error:#}"),
            |()| "asked to end; the work in hand was over".to_owned(),
        );
        Err(Ended { exit_status, said }.into())
    }

    async fn heed(&self, request: Request) {
        let on_screen = self.on_screen.load(Ordering::SeqCst);
        let (what, status) = match request {
            Request::Stop => ("interrupted", ENDED_BY_CTRL_C),
            Request::End(signal) => ("asked to end", signal.exit_status()),
        };
        // On the screen Ctrl-C is a key. As a signal it comes from outside, and ends all of the screen's work.
        if on_screen || matches!(request, Request::End(_)) {
            let _ = self.ending.set(status);
            // Before a word is said: that may take forever when nobody reads it.
            end_at_the_latest(status, LONGEST_END, on_screen);
        }
        if self.awaiting_input.load(Ordering::SeqCst) {
            let said = format!("\n[{what} while awaiting input; review earlier changes]");
            return self.quit(status, &said).await;
        }
        let active = self.active.lock().ok().and_then(|guard| guard.clone());
        let Some(cancel) = active else {
            return self.quit(status, &format!("\n[{what}]")).await;
        };
        cancel.cancel();
        if !on_screen {
            let what = match request {
                Request::Stop => "interrupt requested",
                Request::End(_) => what,
            };
            say(&format!(
                "\n[{what}; waiting for active work to stop; review any changes]"
            ));
        }
    }

    /// Ends the program, and what still runs in the background with it.
    async fn quit(&self, status: i32, said: &str) {
        end_at_the_latest(status, LONGEST_END, false);
        say(said);
        let _shutdown = self.mcp_shutdown.lock().await;
        let hub = self.mcp.lock().ok().and_then(|guard| guard.clone());
        if let Some(hub) = hub {
            hub.shutdown().await;
        }
        programs::stop_all().await;
        std::process::exit(status);
    }
}

/// The parts of a command that is no conversation. When it is asked to end, the part that runs ends first.
pub(crate) struct Parts {
    requests: Requests,
}

impl Parts {
    pub(crate) fn listen() -> std::io::Result<Parts> {
        let requests = Requests::listen()?;
        Ok(Parts { requests })
    }

    /// What `part` came to. When the program is asked to end first, that is an error, and the part is dropped.
    pub(crate) async fn run<T>(&mut self, part: impl Future<Output = T>) -> Result<T> {
        let request = tokio::select! {
            done = part => return Ok(done),
            request = self.requests.next() => request,
        };
        let (said, exit_status) = match request {
            Some(Request::End(signal)) => ("asked to end", signal.exit_status()),
            Some(Request::Stop) | None => ("interrupted", ENDED_BY_CTRL_C),
        };
        end_at_the_latest(exit_status, LONGEST_PART, false);
        let said = format!("{said}; review any changes before continuing");
        Err(Ended { exit_status, said }.into())
    }

    /// Runs a program that can ask in the terminal, such as another `recode`. It is in the terminal's group, so that it
    /// hears Ctrl-C there. Asked to end, it is waited for.
    pub(crate) async fn run_here(&mut self, command: &mut Command) -> Result<ExitStatus> {
        let name = command.as_std().get_program().display().to_string();
        let started = command.spawn();
        let mut other = started.with_context(|| format!("cannot start `{name}`"))?;
        match self.run(other.wait()).await {
            Ok(ended) => Ok(ended?),
            Err(asked) => {
                ask_to_end(&mut other);
                let _ = other.wait().await;
                Err(asked)
            }
        }
    }
}

/// It stops what it runs, and would not if it were killed.
fn ask_to_end(other: &mut Child) {
    #[cfg(unix)]
    if let Some(id) = other.id().and_then(|id| i32::try_from(id).ok())
        && let Some(id) = rustix::process::Pid::from_raw(id)
    {
        // If it has ended just now, nobody is there to hear it.
        let _ = rustix::process::kill_process(id, rustix::process::Signal::TERM);
    }
    #[cfg(not(unix))]
    let _ = other.start_kill();
}

/// Ends the program `limit` after it was asked to end, whatever it does then. For work that stops itself on that request.
#[cfg(feature = "dashboard")]
pub(crate) fn end_within(limit: Duration) -> std::io::Result<()> {
    let mut requests = Requests::listen()?;
    tokio::spawn(async move {
        if requests.next().await.is_some() {
            end_at_the_latest(0, limit, false);
        }
    });
    Ok(())
}

/// The work is over. A thread that still waits for something would hold up the end of the program, so that ends without it.
#[cfg(feature = "dashboard")]
pub(crate) fn end_without_the_rest() {
    end_at_the_latest(0, LEFT_OVER, false);
}

/// Ends the program when its work does not. This is a thread, because the work may hold up the runtime's own end.
fn end_at_the_latest(status: i32, limit: Duration, on_screen: bool) {
    std::thread::spawn(move || {
        std::thread::sleep(limit.saturating_sub(LAST_MOMENT));
        programs::stop_all_in(LAST_MOMENT);
        let (said, is_said) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if on_screen {
                recode_tui::leave_screen();
            }
            say("[the work in hand did not stop in time; review any changes]");
            let _ = said.send(());
        });
        let _ = is_said.recv_timeout(LAST_WORDS);
        std::process::exit(status);
    });
}

/// For the person, who may not be there any more.
fn say(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}
