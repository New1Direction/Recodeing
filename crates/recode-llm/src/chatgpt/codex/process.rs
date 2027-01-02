//! The running `codex app-server`: lines of JSON over its input and output, in the manner of JSON-RPC.

use super::CodexError;
use recode_gate::programs::Program;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// How long the program may take for one answer. Without a network it took 2.9 seconds to open a thread.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
/// How much of what it said on its error output is kept for an error.
const MOST_WORDS: usize = 4_096;

/// OpenAI itself is asked, whatever the person's own settings of Codex name. Recodeing shortens a conversation long before
/// Codex would do it by itself.
const ARGS: [&str; 11] = [
    "app-server",
    "--listen",
    "stdio://",
    "-c",
    "model_provider=\"openai\"",
    "-c",
    "model_context_window=1000000",
    "-c",
    "model_auto_compact_token_limit=950000",
    "-c",
    "analytics.enabled=false",
];

/// How the variables begin that it does not get: keys, other addresses, and what would change how it works.
const KEPT_BACK: [&str; 6] = ["OPENAI", "CODEX", "ANTHROPIC", "CLAUDE", "GEMINI", "RECODE"];
/// It needs these to find the person's sign-in and a network's own certificate.
const HANDED_ON: [&str; 2] = ["CODEX_HOME", "CODEX_CA_CERTIFICATE"];

fn is_kept_back(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    KEPT_BACK.iter().any(|begins| name.starts_with(begins)) && !HANDED_ON.contains(&&*name)
}

/// A started program. It is killed with everything that it started when this is dropped, and its folder goes with it.
#[derive(Debug)]
pub(super) struct Process {
    to: mpsc::UnboundedSender<String>,
    from: mpsc::UnboundedReceiver<Value>,
    /// What came while an answer was awaited, and what was read too early.
    unread: VecDeque<Value>,
    last_id: u64,
    words: Arc<Mutex<String>>,
    hears_words: JoinHandle<()>,
    _program: Program,
    folder: tempfile::TempDir,
}

impl Process {
    /// Starts it in an empty folder of its own, so that it reads no settings of a project.
    pub(super) fn start(executable: &Path) -> Result<Self, CodexError> {
        let failed = |error: std::io::Error| CodexError::NotStarted {
            message: error.to_string(),
        };
        let folder = tempfile::Builder::new()
            .prefix("recode-codex-")
            .tempdir()
            .map_err(failed)?;
        let mut command = Command::new(executable);
        command
            .args(ARGS)
            .current_dir(folder.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, _) in std::env::vars_os() {
            if is_kept_back(&name) {
                command.env_remove(name);
            }
        }
        let program = Program::start(&mut command, Stdio::piped()).map_err(failed)?;
        let mut program = program.killed_at_once();
        let (Some(input), Some(output), Some(errors)) = (
            program.take_stdin(),
            program.take_stdout(),
            program.take_stderr(),
        ) else {
            return Err(failed(std::io::ErrorKind::BrokenPipe.into()));
        };
        let words = Arc::new(Mutex::new(String::new()));
        let (to, told) = mpsc::unbounded_channel();
        let (hears, from) = mpsc::unbounded_channel();
        tokio::spawn(tell(input, told));
        tokio::spawn(hear(output, hears));
        Ok(Self {
            to,
            from,
            unread: VecDeque::new(),
            last_id: 0,
            hears_words: tokio::spawn(keep_words(errors, Arc::clone(&words))),
            words,
            _program: program,
            folder,
        })
    }

    pub(super) fn folder(&self) -> &Path {
        self.folder.path()
    }

    /// Whether the program has ended.
    pub(super) fn is_over(&self) -> bool {
        self.from.is_closed()
    }

    /// Writes one line. A program that has ended is noticed when it is read.
    pub(super) fn tell(&self, line: &Value) {
        let _ = self.to.send(format!("{line}\n"));
    }

    /// Asks for `method` and returns its result. What else comes in the meantime is read later.
    pub(super) async fn ask(&mut self, method: &str, params: Value) -> Result<Value, CodexError> {
        self.last_id += 1;
        let id = json!(self.last_id);
        self.tell(&json!({"id": id, "method": method, "params": params}));
        let answer = async {
            loop {
                let Some(line) = self.from.recv().await else {
                    return Err(self.ended().await);
                };
                if line["id"] == id && line.get("method").is_none() {
                    return Ok(line);
                }
                self.unread.push_back(line);
            }
        };
        let Ok(answer) = tokio::time::timeout(ANSWER_TIMEOUT, answer).await else {
            return Err(CodexError::NoAnswer {
                seconds: ANSWER_TIMEOUT.as_secs(),
            });
        };
        let mut answer = answer?;
        match answer.get("error") {
            Some(error) => Err(CodexError::Refused {
                method: method.to_owned(),
                message: error["message"].as_str().unwrap_or("no reason").to_owned(),
            }),
            None => Ok(answer["result"].take()),
        }
    }

    /// The next line that is no answer.
    pub(super) async fn next(&mut self) -> Result<Value, CodexError> {
        if let Some(line) = self.unread.pop_front() {
            return Ok(line);
        }
        match self.from.recv().await {
            Some(line) => Ok(line),
            None => Err(self.ended().await),
        }
    }

    /// `line` is read again.
    pub(super) fn put_back(&mut self, line: Value) {
        self.unread.push_front(line);
    }

    /// It is gone. What it said about it may still be on its way.
    async fn ended(&mut self) -> CodexError {
        if !self.hears_words.is_finished() {
            let moment = Duration::from_millis(500);
            let _ = tokio::time::timeout(moment, &mut self.hears_words).await;
        }
        let words = self.words.lock().map(|words| words.trim().to_owned());
        CodexError::Ended {
            words: words.unwrap_or_default(),
        }
    }
}

async fn tell(mut input: ChildStdin, mut lines: mpsc::UnboundedReceiver<String>) {
    while let Some(line) = lines.recv().await {
        if input.write_all(line.as_bytes()).await.is_err() || input.flush().await.is_err() {
            break;
        }
    }
}

async fn hear(output: ChildStdout, lines: mpsc::UnboundedSender<Value>) {
    let mut output = BufReader::new(output).lines();
    while let Ok(Some(line)) = output.next_line().await {
        // A line that is not JSON is no message of this protocol.
        let Ok(line) = serde_json::from_str(&line) else {
            continue;
        };
        if lines.send(line).is_err() {
            break;
        }
    }
}

async fn keep_words(mut errors: ChildStderr, words: Arc<Mutex<String>>) {
    let mut piece = [0_u8; 1_024];
    while let Ok(read @ 1..) = errors.read(&mut piece).await {
        let Ok(mut words) = words.lock() else { break };
        words.push_str(&String::from_utf8_lossy(&piece[..read]));
        let mut from = words.len().saturating_sub(MOST_WORDS);
        while !words.is_char_boundary(from) {
            from += 1;
        }
        words.drain(..from);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_finds_its_sign_in_and_gets_no_key() {
        for (name, is_kept) in [
            ("OPENAI_API_KEY", true),
            ("CODEX_API_KEY", true),
            ("RECODE_LIVE_TOKEN", true),
            ("ANTHROPIC_API_KEY", true),
            ("CODEX_HOME", false),
            ("CODEX_CA_CERTIFICATE", false),
            ("HOME", false),
            ("HTTPS_PROXY", false),
        ] {
            assert_eq!(is_kept_back(OsStr::new(name)), is_kept, "{name}");
        }
    }
}
