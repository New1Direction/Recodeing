//! The process of a local server: it is watched while it runs, and stopped with everything it started.

use crate::client::{ClientEvent, EventSink};
use crate::util::{Tail, lock};
use process_wrap::tokio::ChildWrapper;
use recode_ffi::groups::Group;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::{oneshot, watch};

/// Bytes of a local server's stderr kept for diagnostics.
const STDERR_TAIL_BYTES: usize = 16 * 1024;
/// Allow the stderr reader to drain after an observed exit, without waiting forever for a pipe
/// inherited by another process.
const STDERR_DRAIN_WAIT: Duration = Duration::from_millis(500);

/// Kills the process group if it is dropped before the process was seen to exit.
struct GroupGuard {
    child: Box<dyn ChildWrapper>,
    /// Until this is dropped, the group is stopped when this program ends.
    _group: Group,
    reaped: bool,
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.start_kill();
        }
    }
}

/// The handle on a supervised server process. Dropping it without calling [`Process::stop`]
/// kills the process group at once.
pub(super) struct Process {
    stop: Mutex<Option<oneshot::Sender<()>>>,
    pub(super) exit: watch::Receiver<Option<String>>,
    pub(super) stderr: Arc<Tail>,
    stderr_done: watch::Receiver<bool>,
}

impl Process {
    pub(super) fn supervise(
        (child, group): (Box<dyn ChildWrapper>, Group),
        stderr: Option<tokio::process::ChildStderr>,
        grace: Duration,
        events: EventSink,
    ) -> Process {
        let tail = Arc::new(Tail::new(STDERR_TAIL_BYTES));
        let (stderr_done_tx, stderr_done) = watch::channel(stderr.is_none());
        if let Some(mut stderr) = stderr {
            let tail = tail.clone();
            tokio::spawn(async move {
                // stderr is free-form logging. It is kept for diagnostics and never read as an
                // error by itself.
                let mut buffer = [0u8; 4096];
                loop {
                    match stderr.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => tail.push(&buffer[..read]),
                    }
                }
                let _ = stderr_done_tx.send(true);
            });
        }
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let (exit_tx, exit_rx) = watch::channel(None);
        let mut stderr_before_notice = stderr_done.clone();
        tokio::spawn(async move {
            let mut guard = GroupGuard {
                child,
                _group: group,
                reaped: false,
            };
            enum Why {
                Exited(std::io::Result<std::process::ExitStatus>),
                StopAsked,
                Abandoned,
            }
            let why = tokio::select! {
                // When close and exit arrive together, preserve the already-recorded intent.
                biased;
                asked = &mut stop_rx => if asked.is_ok() { Why::StopAsked } else { Why::Abandoned },
                status = guard.child.wait() => Why::Exited(status),
            };
            let (description, unexpected) = match why {
                Why::Exited(Ok(status)) => (format!("exited on its own ({status})"), true),
                Why::Exited(Err(error)) => (format!("could not be waited for ({error})"), true),
                Why::StopAsked => (stop_in_stages(guard.child.as_mut(), grace).await, false),
                Why::Abandoned => {
                    let _ = guard.child.start_kill();
                    let _ = tokio::time::timeout(grace, guard.child.wait()).await;
                    (
                        "was killed because its connection was dropped".to_string(),
                        false,
                    )
                }
            };
            // The leader has been waited for. The group id stays valid for as long as any other
            // member lives, so signalling it now reaches exactly the helpers the server left
            // behind; when none are left the signal fails and nothing more is sent.
            guard.reaped = true;
            #[cfg(unix)]
            if guard.child.signal(libc::SIGTERM).is_ok() {
                tokio::time::sleep(grace.min(Duration::from_millis(500))).await;
                let _ = guard.child.start_kill();
            }
            let _ = exit_tx.send(Some(description.clone()));
            if unexpected {
                // Preserve the end of stderr in the status notice without waiting forever for
                // a descendant that inherited the pipe.
                let _ = tokio::time::timeout(
                    STDERR_DRAIN_WAIT,
                    stderr_before_notice.wait_for(|done| *done),
                )
                .await;
                events(ClientEvent::Closed {
                    detail: format!("the server process {description}"),
                });
            }
        });
        Process {
            stop: Mutex::new(Some(stop_tx)),
            exit: exit_rx,
            stderr: tail,
            stderr_done,
        }
    }

    /// Mark an intentional shutdown before closing stdin, so an immediate exit is not reported
    /// as an unexpected failure. The staged stop allows a grace period before signalling.
    pub(super) fn request_stop(&self) {
        if let Some(stop) = lock(&self.stop).take() {
            let _ = stop.send(());
        }
    }

    /// Ask the supervisor to stop and wait for the one-line account of how it ended.
    pub(super) async fn stop(&self) -> String {
        self.request_stop();
        let mut exit = self.exit.clone();
        match exit.wait_for(|state| state.is_some()).await {
            Ok(state) => state.clone().unwrap_or_default(),
            Err(_) => "stopped".to_string(),
        }
    }

    /// How the process ended, if it ends within `wait`.
    pub(super) async fn exit_within(&self, wait: Duration) -> Option<String> {
        let mut exit = self.exit.clone();
        let result = match tokio::time::timeout(wait, exit.wait_for(|state| state.is_some())).await
        {
            Ok(Ok(state)) => state.clone(),
            _ => None,
        };
        if result.is_some() {
            let mut done = self.stderr_done.clone();
            let _ =
                tokio::time::timeout(STDERR_DRAIN_WAIT, done.wait_for(|finished| *finished)).await;
        }
        result
    }
}

/// Stdin is already closed. Wait, then `SIGTERM` the group and wait, then `SIGKILL` the group.
async fn stop_in_stages(child: &mut dyn ChildWrapper, grace: Duration) -> String {
    if let Ok(Ok(status)) = tokio::time::timeout(grace, child.wait()).await {
        return format!("exited after stdin was closed ({status})");
    }
    #[cfg(unix)]
    {
        if child.signal(libc::SIGTERM).is_ok()
            && let Ok(Ok(status)) = tokio::time::timeout(grace, child.wait()).await
        {
            return format!("exited after SIGTERM ({status})");
        }
    }
    let _ = child.start_kill();
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(Ok(status)) => format!("was killed after ignoring SIGTERM ({status})"),
        _ => "was sent SIGKILL and has not been seen to exit".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn observed_exit_waits_for_the_stderr_reader_to_finish() {
        let (_exit_tx, exit) = watch::channel(Some("exited".to_string()));
        let (done_tx, stderr_done) = watch::channel(false);
        let stderr = Arc::new(Tail::new(STDERR_TAIL_BYTES));
        let process = Process {
            stop: Mutex::new(None),
            exit,
            stderr: stderr.clone(),
            stderr_done,
        };
        let writer = tokio::spawn(async move {
            tokio::task::yield_now().await;
            stderr.push(b"refusing to start");
            let _ = done_tx.send(true);
        });

        assert_eq!(
            process
                .exit_within(Duration::from_millis(50))
                .await
                .as_deref(),
            Some("exited")
        );
        assert!(process.stderr.text().contains("refusing to start"));
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn stderr_drain_is_bounded_when_a_pipe_stays_open() {
        let (_exit_tx, exit) = watch::channel(Some("exited".to_string()));
        let (_done_tx, stderr_done) = watch::channel(false);
        let process = Process {
            stop: Mutex::new(None),
            exit,
            stderr: Arc::new(Tail::new(STDERR_TAIL_BYTES)),
            stderr_done,
        };
        let exit = tokio::time::timeout(
            Duration::from_secs(3),
            process.exit_within(Duration::from_millis(50)),
        )
        .await
        .expect("stderr drain must be bounded");
        assert_eq!(exit.as_deref(), Some("exited"));
    }
}
