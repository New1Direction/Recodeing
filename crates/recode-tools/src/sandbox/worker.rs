//! The Node process that holds the sandbox: what it is told, what it answers, and its end.

use serde::Deserialize;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long the worker may take to end after it was told to.
const TO_STOP: Duration = Duration::from_millis(250);
const LOOK_AGAIN: Duration = Duration::from_millis(25);

#[derive(Debug, Deserialize)]
pub(super) struct WorkerResponse {
    pub(super) ok: bool,
    #[serde(default)]
    pub(super) boot_ms: Option<u64>,
    #[serde(default)]
    pub(super) stdout: Option<String>,
    #[serde(default)]
    pub(super) stderr: Option<String>,
    #[serde(default)]
    pub(super) exit_code: Option<i32>,
    #[serde(default)]
    pub(super) duration_ms: Option<u64>,
    #[serde(default)]
    pub(super) error: Option<String>,
}

/// Whether the worker goes on. Apart from its pipes, because a command holds those for as long as it runs.
#[derive(Clone)]
pub(super) struct Life {
    child: Arc<Mutex<Child>>,
    is_running: Arc<AtomicBool>,
}

impl Life {
    pub(super) fn is_running(&self) -> bool {
        self.is_running.load(Ordering::SeqCst)
    }

    /// Notes that it has ended or is to end. Answers whether it was running until now.
    pub(super) fn is_over(&self) -> bool {
        self.is_running.swap(false, Ordering::SeqCst)
    }

    /// Whether it ends by itself within [`TO_STOP`].
    pub(super) fn has_ended_soon(&self) -> bool {
        let until = Instant::now() + TO_STOP;
        while Instant::now() < until {
            if let Ok(Some(_)) = self.child().try_wait() {
                return true;
            }
            std::thread::sleep(LOOK_AGAIN);
        }
        false
    }

    pub(super) fn kill(&self) {
        self.is_over();
        let mut child = self.child();
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn child(&self) -> std::sync::MutexGuard<'_, Child> {
        self.child.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The worker's pipes. It ends with them.
pub(super) struct WorkerProcess {
    life: Life,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl WorkerProcess {
    /// Takes `child` with its pipes. A child without them is ended.
    pub(super) fn of(mut child: Child) -> Result<WorkerProcess, String> {
        let pipes = (child.stdin.take(), child.stdout.take());
        let life = Life {
            child: Arc::new(Mutex::new(child)),
            is_running: Arc::new(AtomicBool::new(true)),
        };
        let (Some(stdin), Some(stdout)) = pipes else {
            life.kill();
            return Err("Sandbox pipes unavailable.".into());
        };
        Ok(WorkerProcess {
            life,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
        })
    }

    pub(super) fn life(&self) -> Life {
        self.life.clone()
    }

    pub(super) fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub(super) fn tell(&mut self, request: &Value) -> std::io::Result<()> {
        writeln!(self.stdin, "{request}")?;
        self.stdin.flush()
    }

    pub(super) fn answer(&mut self) -> Result<WorkerResponse, String> {
        let mut line = String::new();
        match self.stdout.read_line(&mut line) {
            // Whoever stopped it noted that first.
            Ok(0) if !self.life.is_over() => Err("The sandbox was stopped.".into()),
            Ok(0) => Err("Sandbox worker stopped unexpectedly.".into()),
            Ok(_) => serde_json::from_str::<WorkerResponse>(line.trim())
                .map_err(|err| format!("Unexpected response from sandbox worker: {err}")),
            Err(err) => {
                self.life.is_over();
                Err(format!("Failed reading sandbox output: {err}"))
            }
        }
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        self.life.kill();
    }
}
