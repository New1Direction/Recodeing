//! Starting a program so that it can be stopped with everything it started.
//!
//! A program that is started here leads a process group of its own. When it is stopped, the whole group is asked to end
//! (`SIGTERM`), and what is still there after [`GRACE`] is killed. A program is stopped when its time is up, when the
//! caller says so, and when nobody waits for it any more: its [`Program`] was dropped.
//!
//! It is asked first because `recode` starts each command of a model in a session of its own, which no group holds.
//! `recode` stops that command when it is asked to end, and could not if it were killed.
//!
//! # Limits
//!
//! - What a program that ended by itself left running goes on, as in a terminal. [`Program::with_what_it_starts`] stops
//!   what holds the program's output open when the time is up.
//! - A process that left the group is not stopped, such as one that was started with `setsid`.
//! - The program is not in the terminal's group, so it cannot ask anything there.
//! - Dropped when this program ends too, the group is asked, and nobody looks whether it did. So a program that ends
//!   calls [`stop_all`] first. That reaches everything in [`recode_ffi::groups`], whichever part started it.
//! - Of each stream, only the first and the last [`KEPT_AT_EACH_END`] bytes are kept, except with [`Program::whole`].
//! - Outside Unix, only the program itself is stopped, and at once.

mod kept;

pub use crate::error::RunError;
pub use kept::KEPT_AT_EACH_END;
use kept::Kept;
use recode_ffi::groups::{self, Group, Signal};
use std::future::Future;
use std::io;
use std::process::{ExitStatus, Output, Stdio};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::time::Instant;

/// How long a program that was asked to end may take to do so.
pub const GRACE: Duration = Duration::from_secs(5);
/// How often a group that was asked to end is looked at.
const LOOK_AGAIN: Duration = Duration::from_millis(20);

/// A started program and what it starts.
#[derive(Debug)]
pub struct Program {
    label: String,
    /// `None` once it has ended or was stopped.
    running: Option<Running>,
    /// How long each of its streams may be, for who needs all of it.
    most: Option<usize>,
    /// After the time limit there is no answer when something that it started holds its output open.
    counts_what_it_starts: bool,
    /// Whether it is asked to end before it is killed.
    is_asked: bool,
}

impl Program {
    /// Starts `command` in a process group of its own. `input` is what it reads. It cannot be the terminal: that stops a
    /// program that reads there and is not in its group.
    pub fn start(command: &mut Command, input: Stdio) -> io::Result<Program> {
        #[cfg(unix)]
        command.process_group(0);
        command.stdin(input);
        let (mut child, group) = groups::start(|| command.spawn(), Child::id)?;
        let running = Running {
            group,
            stdin: child.stdin.take(),
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
            child,
        };
        Ok(Program {
            label: name_of(command),
            running: Some(running),
            most: None,
            counts_what_it_starts: false,
            is_asked: true,
        })
    }

    /// Starts `command` with nothing to read, and with its output kept.
    pub fn listened_to(command: &mut Command) -> Result<Program, RunError> {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        Program::start_named(command)
    }

    fn start_named(command: &mut Command) -> Result<Program, RunError> {
        Program::start(command, Stdio::null()).map_err(|error| RunError::Spawn {
            program: name_of(command),
            reason: error.to_string(),
        })
    }

    /// Names it in errors, where its own name says little, such as `sh`.
    pub fn called(mut self, label: String) -> Program {
        self.label = label;
        self
    }

    /// Its output is needed whole, for who looks whether something is in there. More than `most` bytes of a stream are an
    /// error.
    pub fn whole(mut self, most: usize) -> Program {
        self.most = Some(most);
        self
    }

    /// It has ended when what it started has let go of its output too. When the time is up before, there is no answer, and
    /// all of it is stopped.
    pub fn with_what_it_starts(mut self) -> Program {
        self.counts_what_it_starts = true;
        self
    }

    /// It has nothing to put in order, such as a browser with an empty profile. So it is killed when it is stopped, and
    /// is gone when this is dropped.
    pub fn killed_at_once(mut self) -> Program {
        self.is_asked = false;
        self
    }

    /// Its standard input, if that is a pipe that nobody took yet. Closed when what is returned is dropped.
    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.running.as_mut()?.stdin.take()
    }

    /// Its standard output, if that is a pipe that nobody took yet.
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.running.as_mut()?.stdout.take()
    }

    /// Whoever took its standard output reads no more of it. [`Program::stop`] does until the program has ended, so that
    /// it is not stuck on what it says last.
    pub fn give_back_stdout(&mut self, stdout: ChildStdout) {
        if let Some(running) = self.running.as_mut() {
            running.stdout = Some(stdout);
        }
    }

    /// Its standard error, if that is a pipe that nobody took yet.
    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.running.as_mut()?.stderr.take()
    }

    /// Waits for its end. Its standard input is closed first, if nobody took it.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        let Some(running) = self.running.as_mut() else {
            return Err(io::Error::other("the program has ended before"));
        };
        running.stdin = None;
        let status = running.child.wait().await?;
        self.running = None;
        Ok(status)
    }

    /// How it ended, if it has.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let Some(running) = self.running.as_mut() else {
            return Err(io::Error::other("the program has ended before"));
        };
        let ended = running.child.try_wait()?;
        if ended.is_some() {
            self.running = None;
        }
        Ok(ended)
    }

    /// Asks the program and what it started to end, and kills what has not ended after [`GRACE`].
    pub async fn stop(&mut self) {
        // It stays in its place until all of it is over, so that a caller who does not wait stops it all the same.
        match self.running.as_mut() {
            Some(running) if self.is_asked => running.stop().await,
            Some(running) => {
                running.kill();
                let _ = running.child.wait().await;
            }
            None => {}
        }
        self.running = None;
    }

    /// As [`Program::output_unless`], and nobody asks it to end before.
    pub async fn output_within(self, input: &[u8], limit: Duration) -> Result<Output, RunError> {
        let label = self.label.clone();
        let output = self.output_unless(std::future::pending(), input, limit);
        output.await?.ok_or_else(|| lost(&label, "it was stopped"))
    }

    /// What it printed, once it has ended. `input` is written to its standard input first, if that is a pipe. It is
    /// stopped after `limit`, and when `asked` is ready: then there is no output. A program that has ended while
    /// something that it started holds its output open has given its answer: after `limit`, that is the output.
    pub async fn output_unless(
        mut self,
        asked: impl Future<Output = ()>,
        input: &[u8],
        limit: Duration,
    ) -> Result<Option<Output>, RunError> {
        let Some(running) = self.running.as_mut() else {
            return Err(lost(&self.label, "it has ended before"));
        };
        let [mut out, mut err] = [self.most; 2].map(Kept::all_up_to);
        let ended = tokio::select! {
            ended = tokio::time::timeout(limit, running.end(input, &mut out, &mut err)) => Some(ended),
            () = asked => None,
        };
        let status = match ended {
            Some(Ok(status)) => status,
            Some(Err(_)) if self.counts_what_it_starts => Ok(None),
            Some(Err(_)) => running.child.try_wait(),
            None => {
                self.stop().await;
                return Ok(None);
            }
        };
        match status {
            Ok(Some(status)) => {
                self.running = None;
                Ok(Some(Output {
                    status,
                    stdout: out.whole(),
                    stderr: err.whole(),
                }))
            }
            Ok(None) => {
                self.stop().await;
                Err(RunError::Timeout {
                    program: self.label.clone(),
                    timeout_ms: u64::try_from(limit.as_millis()).unwrap_or(u64::MAX),
                })
            }
            Err(error) => {
                self.stop().await;
                Err(lost(&self.label, &error.to_string()))
            }
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let Some(mut running) = self.running.take() else {
            return;
        };
        if !self.is_asked {
            return running.kill();
        }
        running.ask();
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn(async move { running.stop().await })),
            Err(_) => running.kill(),
        }
    }
}

/// Runs `command` to its end and gives what it printed. After `limit` it is stopped with everything it started.
pub async fn output_within(command: &mut Command, limit: Duration) -> Result<Output, RunError> {
    Program::listened_to(command)?
        .output_within(&[], limit)
        .await
}

/// As [`output_within`]. When `asked` is ready first, the command is stopped and there is no output.
pub async fn output_unless(
    command: &mut Command,
    asked: impl Future<Output = ()>,
    limit: Duration,
) -> Result<Option<Output>, RunError> {
    Program::listened_to(command)?
        .output_unless(asked, &[], limit)
        .await
}

/// Runs the `command` of a check to its end and gives what it printed. It has not ended while something that it started
/// holds its output open. After `limit` there is no answer, and all of it is stopped.
pub async fn check_within(command: &mut Command, limit: Duration) -> Result<Output, RunError> {
    Program::listened_to(command)?
        .with_what_it_starts()
        .output_within(&[], limit)
        .await
}

/// Runs `command` to its end and says how it ended. What it prints goes where the output of this program goes, and what it
/// left running is not waited for. After `limit` it is stopped with everything it started.
pub async fn status_within(command: &mut Command, limit: Duration) -> Result<ExitStatus, RunError> {
    let ended = Program::start_named(command)?.output_within(&[], limit);
    Ok(ended.await?.status)
}

fn name_of(command: &Command) -> String {
    command
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned()
}

fn lost(program: &str, reason: &str) -> RunError {
    RunError::Io {
        program: program.to_owned(),
        reason: reason.to_owned(),
    }
}

#[derive(Debug)]
struct Running {
    child: Child,
    group: Group,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
}

impl Running {
    async fn end(
        &mut self,
        input: &[u8],
        out: &mut Kept,
        err: &mut Kept,
    ) -> io::Result<Option<ExitStatus>> {
        let stdin = self.stdin.take();
        let feed = async {
            if let Some(mut stdin) = stdin {
                // A program that does not read its input closes the pipe early. That is its choice.
                let _ = stdin.write_all(input).await;
                let _ = stdin.shutdown().await;
            }
            io::Result::Ok(())
        };
        tokio::try_join!(
            feed,
            out.take_all(&mut self.stdout),
            err.take_all(&mut self.stderr)
        )?;
        // Only now: once it was waited for, its number is free for another program, and its group could still be stopped
        // when the time is up.
        Ok(Some(self.child.wait().await?))
    }

    fn ask(&self) {
        self.group.signal(Signal::Ask);
    }

    fn kill(&mut self) {
        self.group.signal(Signal::Kill);
        let _ = self.child.start_kill();
    }

    async fn stop(&mut self) {
        self.ask();
        let until = Instant::now() + if cfg!(unix) { GRACE } else { Duration::ZERO };
        let (child, group) = (&mut self.child, &self.group);
        let gone = async {
            let _ = tokio::time::timeout_at(until, child.wait()).await;
            while group.is_there() && Instant::now() < until {
                tokio::time::sleep(LOOK_AGAIN).await;
            }
        };
        // Its output is read until then. A program that nobody listens to is ended by what it says last, in the middle
        // of putting its things in order.
        let (mut out, mut err) = (Kept::default(), Kept::default());
        let listen = async {
            let _ = tokio::join!(
                out.take_all(&mut self.stdout),
                err.take_all(&mut self.stderr)
            );
            std::future::pending::<()>().await;
        };
        tokio::select! {
            () = gone => {}
            () = listen => {}
        }
        // Once it was waited for and nothing of its group is there, its number can be another program's.
        let has_ended = matches!(self.child.try_wait(), Ok(Some(_)));
        if !has_ended || self.group.is_there() {
            self.kill();
        }
        let _ = self.child.wait().await;
    }
}

/// Stops every program that was started here and what it had started, as [`Program::stop`] does one. For the end of this
/// program: whoever waits for one of them may not get to it any more. From now on nothing starts here.
pub async fn stop_all() {
    groups::end();
    groups::signal_all(Signal::Ask);
    let until = Instant::now() + GRACE;
    while groups::is_any_there() && Instant::now() < until {
        tokio::time::sleep(LOOK_AGAIN).await;
    }
    groups::signal_all(Signal::Kill);
}

/// As [`stop_all`], but what has not ended after `moment` is killed. For a thread of its own: it waits in there.
pub fn stop_all_in(moment: Duration) {
    groups::end();
    groups::signal_all(Signal::Ask);
    let until = std::time::Instant::now() + moment;
    while groups::is_any_there() && std::time::Instant::now() < until {
        std::thread::sleep(LOOK_AGAIN);
    }
    groups::signal_all(Signal::Kill);
}

#[cfg(all(test, unix))]
#[path = "programs/tests.rs"]
mod tests;
