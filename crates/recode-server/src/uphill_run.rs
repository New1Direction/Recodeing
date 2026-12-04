//! One `uphill` run at a time, for the Climb panel. A run starts only when the person asks, in the
//! open project, in its own process group, with the environment the agent's commands get (no keys,
//! tokens or secrets). Its output is kept as a short, redacted tail the page polls. Stop, the
//! one-hour limit, and the dashboard exiting all end the whole group, so the scripts Uphill
//! started end with it.

use recode_core::Coded;
use recode_tape::redact::redact_string;
use serde::Serialize;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;

/// How much of the end of the output the page sees.
const MAX_TAIL_BYTES: usize = 32 * 1024;
/// A longer line is cut, so one line cannot push out the rest of the tail.
const MAX_LINE_CHARS: usize = 2_000;
/// Bytes of one line read before the rest of it is skipped, so a script that prints without a
/// newline cannot fill the server's memory. Larger than the cut, so redaction sees whole secrets.
const MAX_LINE_BYTES: usize = 16 * 1024;
/// What a private-key block in the output becomes: the whole block, not one line of it.
const KEY_OMITTED: &str = "[private key omitted]";
/// The longest a run may take; a script that hangs is stopped then.
const MAX_RUN: Duration = Duration::from_secs(60 * 60);
/// How long the group has to end after `TERM` before it gets `KILL`.
const STOP_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Idle,
    Running,
    /// `uphill` exited 0: every script ran and the reports are written.
    Finished,
    /// `uphill` exited with another status, or could not be waited for.
    Failed,
    Stopped,
    TimedOut,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RunView {
    /// Counts runs since the dashboard started, so the page can tell a new run from the last one.
    pub(crate) id: u64,
    pub(crate) phase: Phase,
    pub(crate) category: Option<String>,
    pub(crate) started_ms: Option<u64>,
    pub(crate) finished_ms: Option<u64>,
    pub(crate) exit_code: Option<i32>,
    pub(crate) tail: String,
}

impl Default for RunView {
    fn default() -> Self {
        Self {
            id: 0,
            phase: Phase::Idle,
            category: None,
            started_ms: None,
            finished_ms: None,
            exit_code: None,
            tail: String::new(),
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum RunError {
    #[error("an Uphill run is already going: stop it or wait for it to finish")]
    Running,
    #[error("no Uphill run is going")]
    NotRunning,
    #[error("Uphill could not start: {0}")]
    Spawn(String),
    #[error("the run's state could not be read; restart the dashboard")]
    State,
}

impl Coded for RunError {
    fn code(&self) -> &'static str {
        match self {
            Self::Running => "uphill_running",
            Self::NotRunning => "uphill_not_running",
            Self::Spawn(_) => "uphill_spawn",
            Self::State => "uphill_state",
        }
    }
}

#[derive(Default)]
struct Inner {
    view: RunView,
    stop: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
pub(crate) struct UphillRuns {
    inner: Arc<Mutex<Inner>>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn lock(inner: &Mutex<Inner>) -> Result<MutexGuard<'_, Inner>, RunError> {
    inner.lock().map_err(|_| RunError::State)
}

impl UphillRuns {
    pub(crate) fn view(&self) -> Result<RunView, RunError> {
        Ok(lock(&self.inner)?.view.clone())
    }

    /// Starts `binary [category]` in `project`. Refused while a run is going.
    pub(crate) fn start(
        &self,
        binary: &Path,
        project: &Path,
        category: Option<&str>,
    ) -> Result<RunView, RunError> {
        let mut inner = lock(&self.inner)?;
        if inner.view.phase == Phase::Running {
            return Err(RunError::Running);
        }
        let mut command = Command::new(binary);
        command
            .args(category)
            .current_dir(project)
            .env_clear()
            .envs(recode_tools::command_environment())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command
            .spawn()
            .map_err(|error| RunError::Spawn(error.to_string()))?;
        let id = inner.view.id + 1;
        let (stop, stopped) = oneshot::channel();
        inner.view = RunView {
            id,
            phase: Phase::Running,
            category: category.map(str::to_string),
            started_ms: Some(now_ms()),
            ..RunView::default()
        };
        inner.stop = Some(stop);
        let view = inner.view.clone();
        drop(inner);
        if let Some(out) = child.stdout.take() {
            tokio::spawn(keep_tail(out, Arc::clone(&self.inner), id));
        }
        if let Some(err) = child.stderr.take() {
            tokio::spawn(keep_tail(err, Arc::clone(&self.inner), id));
        }
        tokio::spawn(supervise(child, stopped, Arc::clone(&self.inner), id));
        Ok(view)
    }

    /// Asks the run to stop. Stopping a run that is already stopping is not an error.
    pub(crate) fn stop(&self) -> Result<(), RunError> {
        let mut inner = lock(&self.inner)?;
        if inner.view.phase != Phase::Running {
            return Err(RunError::NotRunning);
        }
        if let Some(stop) = inner.stop.take() {
            // The supervisor holds the receiver until the run ends, so this only fails when the
            // run ended at this moment; either way it is ending.
            let _ = stop.send(());
        }
        Ok(())
    }
}

/// Reads the next line into `kept`, keeping at most `MAX_LINE_BYTES` of it and skipping the rest.
/// Returns whether the line was cut, or `None` at the end of the output.
async fn next_line(reader: &mut (impl AsyncBufRead + Unpin), kept: &mut Vec<u8>) -> Option<bool> {
    kept.clear();
    let mut cut = false;
    loop {
        let chunk = reader.fill_buf().await.ok()?;
        if chunk.is_empty() {
            return (!kept.is_empty() || cut).then_some(cut);
        }
        let (end, done) = match chunk.iter().position(|byte| *byte == b'\n') {
            Some(at) => (at + 1, true),
            None => (chunk.len(), false),
        };
        let room = MAX_LINE_BYTES.saturating_sub(kept.len());
        kept.extend_from_slice(&chunk[..end.min(room)]);
        cut |= end > room;
        reader.consume(end);
        if done {
            return Some(cut);
        }
    }
}

/// Whether `line` belongs to a private-key block, updating `inside`. The whole block is dropped:
/// redacting one line at a time would let the key's body lines through.
fn in_private_key(line: &str, inside: &mut bool) -> bool {
    let marks = |edge: &str| line.contains(edge) && line.contains("PRIVATE KEY-----");
    if marks("-----BEGIN") {
        *inside = !marks("-----END");
        return true;
    }
    if *inside && marks("-----END") {
        *inside = false;
        return true;
    }
    *inside
}

/// One output line as the page sees it: redacted whole, then cut. A line cut while reading ends at
/// its last space before the cut, so no part of a secret that straddled it is kept.
fn tail_line(bytes: &mut Vec<u8>, read_cut: bool) -> String {
    if read_cut {
        let keep = bytes.iter().rposition(u8::is_ascii_whitespace).unwrap_or(0);
        bytes.truncate(keep);
    }
    let text = String::from_utf8_lossy(bytes);
    let clean = redact_string(text.trim_end_matches(['\n', '\r'])).0;
    let mut line: String = clean.chars().take(MAX_LINE_CHARS).collect();
    if read_cut || line.len() < clean.len() {
        line.push('…');
    }
    line
}

/// Appends each line of `reader` to the run's tail, redacted, while the run is still the current one.
async fn keep_tail(reader: impl AsyncRead + Unpin, inner: Arc<Mutex<Inner>>, id: u64) {
    let mut reader = BufReader::new(reader);
    let mut bytes = Vec::new();
    let mut inside_key = false;
    while let Some(read_cut) = next_line(&mut reader, &mut bytes).await {
        let was_inside = inside_key;
        let clean = if in_private_key(&String::from_utf8_lossy(&bytes), &mut inside_key) {
            if was_inside {
                continue;
            }
            KEY_OMITTED.to_string()
        } else {
            tail_line(&mut bytes, read_cut)
        };
        let Ok(mut guard) = inner.lock() else {
            return;
        };
        if guard.view.id != id {
            return;
        }
        let tail = &mut guard.view.tail;
        tail.push_str(&clean);
        tail.push('\n');
        if tail.len() > MAX_TAIL_BYTES {
            let mut cut = tail.len() - MAX_TAIL_BYTES;
            while !tail.is_char_boundary(cut) {
                cut += 1;
            }
            let cut = tail[cut..].find('\n').map_or(cut, |at| cut + at + 1);
            tail.replace_range(..cut, "");
        }
    }
}

/// Ends the run's process group when dropped, unless the run already ended: the dashboard exiting
/// mid-run does not leave Uphill's scripts running.
struct GroupGuard(Option<u32>);

impl GroupGuard {
    fn signal(&self, force: bool) {
        if let Some(pid) = self.0 {
            // The group may already be gone; nothing is left to end then.
            let _ = recode_bots::proc::signal_group(i64::from(pid), force);
        }
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        self.signal(true);
    }
}

enum Ended {
    Exited(Option<i32>),
    Lost,
    Stopped,
    TimedOut,
}

async fn supervise(
    mut child: Child,
    stopped: oneshot::Receiver<()>,
    inner: Arc<Mutex<Inner>>,
    id: u64,
) {
    let mut group = GroupGuard(child.id());
    let ended = tokio::select! {
        status = child.wait() => match status {
            Ok(status) => Ended::Exited(status.code()),
            Err(_) => Ended::Lost,
        },
        _ = stopped => Ended::Stopped,
        () = tokio::time::sleep(MAX_RUN) => Ended::TimedOut,
    };
    if matches!(ended, Ended::Stopped | Ended::TimedOut) {
        group.signal(false);
        if tokio::time::timeout(STOP_GRACE, child.wait())
            .await
            .is_err()
        {
            group.signal(true);
            // `KILL` cannot be refused; the wait only collects the exit.
            let _ = child.wait().await;
        }
    }
    if matches!(ended, Ended::Exited(_)) {
        group.0 = None;
    }
    let Ok(mut guard) = inner.lock() else {
        return;
    };
    if guard.view.id != id {
        return;
    }
    let (phase, code) = match ended {
        Ended::Exited(Some(0)) => (Phase::Finished, Some(0)),
        Ended::Exited(code) => (Phase::Failed, code),
        Ended::Lost => (Phase::Failed, None),
        Ended::Stopped => (Phase::Stopped, None),
        Ended::TimedOut => (Phase::TimedOut, None),
    };
    guard.view.phase = phase;
    guard.view.exit_code = code;
    guard.view.finished_ms = Some(now_ms());
    guard.stop = None;
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(dir: &Path, body: &str) -> std::path::PathBuf {
        let path = dir.join("uphill");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    async fn settle(runs: &UphillRuns) -> RunView {
        for _ in 0..200 {
            let view = runs.view().unwrap();
            if view.phase != Phase::Running {
                // The readers may still be appending the last lines.
                tokio::time::sleep(Duration::from_millis(50)).await;
                return runs.view().unwrap();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the run did not end");
    }

    fn alive(pid: &str) -> bool {
        let out = std::process::Command::new("/bin/ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&out.stdout);
        !stat.trim().is_empty() && !stat.trim().starts_with('Z')
    }

    #[tokio::test]
    async fn a_run_keeps_its_output_and_exit_status_and_refuses_a_second_run() {
        let temp = tempfile::tempdir().unwrap();
        let bin = script(
            temp.path(),
            "echo \"scoring $1 in $(pwd)\"; echo oops >&2; sleep 0.3; exit 3",
        );
        let runs = UphillRuns::default();
        let view = runs.start(&bin, temp.path(), Some("speed")).unwrap();
        assert_eq!((view.id, view.phase), (1, Phase::Running));
        assert_eq!(
            runs.start(&bin, temp.path(), None).unwrap_err(),
            RunError::Running
        );
        let view = settle(&runs).await;
        assert_eq!(view.phase, Phase::Failed);
        assert_eq!(view.exit_code, Some(3));
        assert_eq!(view.category.as_deref(), Some("speed"));
        assert!(view.tail.contains("scoring speed in "), "{}", view.tail);
        assert!(view.tail.contains("oops"));
        assert!(view.finished_ms.is_some());
        assert_eq!(runs.stop().unwrap_err(), RunError::NotRunning);
        let next = runs
            .start(&script(temp.path(), "exit 0"), temp.path(), None)
            .unwrap();
        assert_eq!(next.id, 2);
        assert_eq!(settle(&runs).await.phase, Phase::Finished);
    }

    #[tokio::test]
    async fn stop_ends_the_scripts_uphill_started_too() {
        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("helper.pid");
        let bin = script(
            temp.path(),
            &format!(
                "sleep 60 & echo $! > '{}'; echo started; wait",
                pid_file.display()
            ),
        );
        let runs = UphillRuns::default();
        runs.start(&bin, temp.path(), None).unwrap();
        let mut helper = String::new();
        for _ in 0..200 {
            helper = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if !helper.trim().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let helper = helper.trim().to_string();
        assert!(alive(&helper), "the helper started");
        runs.stop().unwrap();
        runs.stop().unwrap();
        let view = settle(&runs).await;
        assert_eq!(view.phase, Phase::Stopped);
        for _ in 0..100 {
            if !alive(&helper) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the helper Uphill started is still running");
    }

    #[tokio::test]
    async fn the_tail_keeps_the_end_and_redacts_secrets() {
        let temp = tempfile::tempdir().unwrap();
        let bin = script(
            temp.path(),
            "i=0; while [ $i -lt 3000 ]; do echo \"line $i of the output\"; i=$((i+1)); done; \
             echo 'key sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA end'",
        );
        let runs = UphillRuns::default();
        runs.start(&bin, temp.path(), None).unwrap();
        let view = settle(&runs).await;
        assert!(view.tail.len() <= MAX_TAIL_BYTES);
        assert!(view.tail.starts_with("line "), "the tail starts at a line");
        assert!(view.tail.contains("line 2999 of the output"));
        assert!(!view.tail.contains("line 0 of the output"));
        assert!(
            !view.tail.contains("AAAAAAAAAAAAAAAAAAAAAAAA"),
            "{}",
            &view.tail[view.tail.len() - 200..]
        );
    }

    #[tokio::test]
    async fn a_line_without_an_end_is_read_in_bounds_and_a_key_block_is_dropped_whole() {
        let temp = tempfile::tempdir().unwrap();
        let bin = script(
            temp.path(),
            "echo start; head -c 3000000 /dev/zero | tr '\\0' 'a'; echo; \
             echo '-----BEGIN OPENSSH PRIVATE KEY-----'; \
             echo 'b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW'; \
             echo '-----END OPENSSH PRIVATE KEY-----'; \
             printf '%1990s' '' | tr ' ' 'x'; echo ' sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'; \
             echo after",
        );
        let runs = UphillRuns::default();
        runs.start(&bin, temp.path(), None).unwrap();
        let view = settle(&runs).await;
        let lines: Vec<&str> = view.tail.lines().collect();
        assert_eq!(lines[0], "start");
        assert_eq!(
            lines[1], "…",
            "a 3 MB line with no space keeps nothing but the mark"
        );
        assert_eq!(lines[2], "[private key omitted]");
        assert!(
            !view.tail.contains("b3BlbnNzaC1rZXkt"),
            "the key's body is not kept"
        );
        assert!(
            !view.tail.contains("END OPENSSH"),
            "the block's end is dropped with it"
        );
        assert!(
            lines[3].ends_with('…') && !lines[3].contains("sk-ant"),
            "{}",
            lines[3]
        );
        assert_eq!(lines[4], "after");
        assert!(view.tail.len() < 4 * 1024);
    }

    #[test]
    fn a_missing_program_is_a_coded_error() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let error = UphillRuns::default()
                .start(&temp.path().join("nope"), temp.path(), None)
                .unwrap_err();
            assert_eq!(error.code(), "uphill_spawn");
        });
    }
}
