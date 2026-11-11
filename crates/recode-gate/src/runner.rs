//! Running the person's own programs: hooks and delegates.
//!
//! The gate itself is decision logic. The only programs it ever starts are the ones named in
//! settings, and it starts them through [`ProgramRunner`], so tests can stand in a fake and no
//! real process is needed. [`TokioRunner`] is the real one.
//!
//! Limits of [`TokioRunner`]: a program that outlives its deadline is killed, but only the
//! program itself, not processes it started in turn. Output beyond [`OUTPUT_LIMIT`] bytes per
//! stream is read and thrown away.

use crate::error::RunError;
use async_trait::async_trait;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

/// The most output kept from each of a program's two streams.
pub const OUTPUT_LIMIT: usize = 1024 * 1024;

/// What to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invocation {
    /// One program, found on `PATH` or by path, with its arguments. No shell is involved.
    Program {
        /// A name looked up on `PATH`, or a path.
        program: String,
        /// Arguments, passed as they are.
        args: Vec<String>,
    },
    /// A command line handed to `sh -c`.
    Shell {
        /// The command line.
        command: String,
    },
}

impl Invocation {
    /// A short name for messages: the program, or the command line.
    pub fn label(&self) -> &str {
        match self {
            Invocation::Program { program, .. } => program,
            Invocation::Shell { command } => command,
        }
    }
}

/// One run of a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRequest {
    /// What to start.
    pub invocation: Invocation,
    /// Variables added to the environment the program inherits.
    pub env: Vec<(String, String)>,
    /// Bytes written to the program's standard input, which is then closed.
    pub stdin: Vec<u8>,
    /// Working directory. `None` keeps the current one.
    pub cwd: Option<PathBuf>,
    /// How long the program may run before it is stopped.
    pub timeout: Duration,
}

/// What a program did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOutput {
    /// The exit status. `None` when the program was ended by a signal.
    pub exit_code: Option<i32>,
    /// Standard output, with invalid UTF-8 replaced.
    pub stdout: String,
    /// Standard error, with invalid UTF-8 replaced.
    pub stderr: String,
}

/// Something that can run a program and wait for it.
///
/// Implementations must be safe to call from async code: they wait without blocking the thread,
/// and dropping the returned future must stop the program.
#[async_trait]
pub trait ProgramRunner: Send + Sync {
    /// Run the program to completion or to its deadline.
    async fn run(&self, request: RunRequest) -> Result<RunOutput, RunError>;
}

/// Runs programs as child processes with `tokio::process`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TokioRunner;

#[async_trait]
impl ProgramRunner for TokioRunner {
    async fn run(&self, request: RunRequest) -> Result<RunOutput, RunError> {
        let label = request.invocation.label().to_string();
        let mut command = match &request.invocation {
            Invocation::Program { program, args } => {
                let mut command = Command::new(program);
                command.args(args);
                command
            }
            Invocation::Shell { command: line } => {
                let mut command = Command::new("sh");
                command.arg("-c").arg(line);
                command
            }
        };
        command
            .envs(request.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = &request.cwd {
            command.current_dir(cwd);
        }

        let mut child = command.spawn().map_err(|error| RunError::Spawn {
            program: label.clone(),
            reason: error.to_string(),
        })?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let input = request.stdin;

        let work = async {
            let feed = async {
                if let Some(mut stdin) = stdin {
                    // A program that does not read its input closes the pipe early. That is its
                    // choice, not a failure.
                    let _ = stdin.write_all(&input).await;
                    let _ = stdin.shutdown().await;
                }
            };
            let (_, out, err, status) =
                tokio::join!(feed, capture(stdout), capture(stderr), child.wait());
            status.map(|status| RunOutput {
                exit_code: status.code(),
                stdout: String::from_utf8_lossy(&out).into_owned(),
                stderr: String::from_utf8_lossy(&err).into_owned(),
            })
        };

        let outcome = tokio::time::timeout(request.timeout, work).await;
        match outcome {
            Ok(Ok(output)) => Ok(output),
            Ok(Err(error)) => Err(RunError::Io {
                program: label,
                reason: error.to_string(),
            }),
            Err(_) => {
                // Past the deadline. Stop the program and collect it so no zombie is left.
                let _ = child.start_kill();
                let _ = child.wait().await;
                Err(RunError::Timeout {
                    program: label,
                    timeout_ms: u64::try_from(request.timeout.as_millis()).unwrap_or(u64::MAX),
                })
            }
        }
    }
}

/// Read a stream to its end, keeping at most [`OUTPUT_LIMIT`] bytes. Reading continues past the
/// limit so the program is never stuck on a full pipe.
async fn capture<R: AsyncRead + Unpin>(stream: Option<R>) -> Vec<u8> {
    let mut kept = Vec::new();
    let Some(mut stream) = stream else {
        return kept;
    };
    let mut buffer = [0u8; 8192];
    loop {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let room = OUTPUT_LIMIT.saturating_sub(kept.len());
                kept.extend_from_slice(&buffer[..read.min(room)]);
            }
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(command: &str) -> RunRequest {
        RunRequest {
            invocation: Invocation::Shell {
                command: command.to_string(),
            },
            env: Vec::new(),
            stdin: Vec::new(),
            cwd: None,
            timeout: Duration::from_secs(20),
        }
    }

    #[tokio::test]
    async fn exit_status_and_both_streams_are_captured() {
        let output = TokioRunner
            .run(shell("echo out; echo err >&2; exit 3"))
            .await
            .unwrap();
        assert_eq!(output.exit_code, Some(3));
        assert_eq!(output.stdout, "out\n");
        assert_eq!(output.stderr, "err\n");
    }

    #[tokio::test]
    async fn stdin_and_environment_reach_the_program() {
        let mut request = shell("cat; printf '%s' \"$RECODE_TEST_VALUE\"");
        request.stdin = b"{\"a\":1}".to_vec();
        request.env = vec![("RECODE_TEST_VALUE".into(), "|seen".into())];
        let output = TokioRunner.run(request).await.unwrap();
        assert_eq!(output.exit_code, Some(0));
        assert_eq!(output.stdout, "{\"a\":1}|seen");
    }

    #[tokio::test]
    async fn a_program_that_ignores_stdin_is_fine() {
        let mut request = shell("exit 0");
        request.stdin = vec![b'x'; 300_000];
        let output = TokioRunner.run(request).await.unwrap();
        assert_eq!(output.exit_code, Some(0));
    }

    #[tokio::test]
    async fn the_working_directory_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap();
        let mut request = shell("pwd -P");
        request.cwd = Some(real.clone());
        let output = TokioRunner.run(request).await.unwrap();
        assert_eq!(output.stdout.trim(), real.to_string_lossy());
    }

    #[tokio::test]
    async fn a_slow_program_is_stopped_at_its_deadline() {
        let mut request = shell("sleep 30");
        request.timeout = Duration::from_millis(150);
        let started = std::time::Instant::now();
        let error = TokioRunner.run(request).await.unwrap_err();
        assert!(matches!(
            error,
            RunError::Timeout {
                timeout_ms: 150,
                ..
            }
        ));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn a_missing_program_is_a_spawn_error() {
        let request = RunRequest {
            invocation: Invocation::Program {
                program: "/nonexistent/recode-gate-test-program".into(),
                args: vec![],
            },
            env: Vec::new(),
            stdin: Vec::new(),
            cwd: None,
            timeout: Duration::from_secs(5),
        };
        let error = TokioRunner.run(request).await.unwrap_err();
        assert!(matches!(error, RunError::Spawn { .. }), "{error}");
    }

    #[tokio::test]
    async fn a_program_runs_without_a_shell() {
        let request = RunRequest {
            invocation: Invocation::Program {
                program: "sh".into(),
                args: vec!["-c".into(), "printf '%s' \"$0\"".into(), "a b;c".into()],
            },
            env: Vec::new(),
            stdin: Vec::new(),
            cwd: None,
            timeout: Duration::from_secs(20),
        };
        let output = TokioRunner.run(request).await.unwrap();
        assert_eq!(output.stdout, "a b;c");
    }

    #[tokio::test]
    async fn output_past_the_limit_is_dropped_not_fatal() {
        // 2 MiB of zeros turned into `x`.
        let output = TokioRunner
            .run(shell("head -c 2097152 /dev/zero | tr '\\0' x"))
            .await
            .unwrap();
        assert_eq!(output.exit_code, Some(0));
        assert_eq!(output.stdout.len(), OUTPUT_LIMIT);
    }
}
