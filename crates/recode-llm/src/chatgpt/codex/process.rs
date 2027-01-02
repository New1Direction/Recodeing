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
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// How long the program may take for one answer. Without a network it took 2.9 seconds to open a thread.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
/// How much of what it said on its error output is kept for an error.
const MOST_WORDS: usize = 4_096;

/// OpenAI itself is asked, whatever the person's own settings of Codex name. Recodeing shortens a conversation long before
/// Codex would do it by itself, and its tools say what they leave out of a long result. Codex would cut it without a word.
const ARGS: [&str; 13] = [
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
    "tool_output_token_limit=1000000",
    "-c",
    "analytics.enabled=false",
];

/// How the variables begin that it does not get: other addresses, and what would change how it works.
const KEPT_BACK: [&str; 6] = ["OPENAI", "CODEX", "ANTHROPIC", "CLAUDE", "GEMINI", "RECODE"];
/// Nor does it get one whose name has such a word in it, whoever's key it is.
const NAMES_A_SECRET: [&str; 6] = ["KEY", "TOKEN", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL"];
/// It needs these to find the person's sign-in and a network's own certificate.
const HANDED_ON: [&str; 3] = [
    "CODEX_HOME",
    "CODEX_CA_CERTIFICATE",
    "GNOME_KEYRING_CONTROL",
];

fn is_kept_back(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_uppercase();
    let is_named = KEPT_BACK.iter().any(|begins| name.starts_with(begins))
        || NAMES_A_SECRET.iter().any(|word| name.contains(word));
    is_named && !HANDED_ON.contains(&&*name)
}

/// Its log goes to its error output: faults, and how each answer of OpenAI ended. That part has numbers and the names of
/// tools, and nothing that the person or the model wrote (0.180.0).
const LOG: [(&str, &str); 2] = [
    ("RUST_LOG", "error,codex_otel.trace_safe=info"),
    ("LOG_FORMAT", "json"),
];
/// Who writes that part.
const ON_ANSWERS: &str = "codex_otel.trace_safe";
/// The message that is made of it when an answer ended without a count. No message of Codex is called so.
pub(super) const BROKE_OFF: &str = "recodeing/broke_off";

/// Where it is started. Codex reads settings and instructions from its folder, and only the system can put some here. In a
/// folder for temporary files, everybody who uses the computer could.
pub(super) const FOLDER: &str = "/";

/// A started program. It is killed with everything that it started when this is dropped.
#[derive(Debug)]
pub(super) struct Process {
    to: mpsc::UnboundedSender<String>,
    from: mpsc::UnboundedReceiver<Value>,
    /// What came while an answer was awaited, and what was read too early.
    unread: VecDeque<Value>,
    last_id: u64,
    words: Arc<Mutex<String>>,
    reads_log: JoinHandle<()>,
    _program: Program,
}

impl Process {
    pub(super) fn start(executable: &Path) -> Result<Self, CodexError> {
        let failed = |error: std::io::Error| CodexError::NotStarted {
            message: error.to_string(),
        };
        let mut command = Command::new(executable);
        command
            .args(ARGS)
            .envs(LOG)
            .current_dir(FOLDER)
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
        let log = read_log(errors, Arc::clone(&words), hears.downgrade());
        tokio::spawn(hear(output, hears));
        Ok(Self {
            to,
            from,
            unread: VecDeque::new(),
            last_id: 0,
            reads_log: tokio::spawn(log),
            words,
            _program: program,
        })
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
        if !self.reads_log.is_finished() {
            let moment = Duration::from_millis(500);
            let _ = tokio::time::timeout(moment, &mut self.reads_log).await;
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

/// Keeps what the log says for an error, and passes on among the `lines` when an answer broke off. Those end with the
/// program's own output, also when something else still holds its error output.
async fn read_log(
    errors: ChildStderr,
    words: Arc<Mutex<String>>,
    lines: mpsc::WeakUnboundedSender<Value>,
) {
    let mut errors = BufReader::new(errors);
    let mut line = Vec::new();
    while let Ok(1..) = errors.read_until(b'\n', &mut line).await {
        let text = String::from_utf8_lossy(&line);
        let entry = serde_json::from_str::<Value>(&text).unwrap_or_default();
        let about = &entry["fields"];
        if text.contains(ON_ANSWERS) {
            let is_end = about["event.kind"] == "response.completed";
            let why = about["error.message"].as_str().filter(|_| is_end);
            if let (Some(why), Some(lines)) = (why, lines.upgrade()) {
                let _ = lines.send(json!({"method": BROKE_OFF, "params": {"message": why}}));
            }
        } else if let Ok(mut words) = words.lock() {
            // A fault that ends the program is told in plain words.
            words.push_str(about["message"].as_str().unwrap_or(&text).trim_end());
            words.push('\n');
            let mut from = words.len().saturating_sub(MOST_WORDS);
            while !words.is_char_boundary(from) {
                from += 1;
            }
            words.drain(..from);
        }
        line.clear();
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
            ("OPENROUTER_API_KEY", true),
            ("AWS_SECRET_ACCESS_KEY", true),
            ("GITHUB_TOKEN", true),
            ("npm_config__password", true),
            ("GOOGLE_APPLICATION_CREDENTIALS", true),
            ("CODEX_HOME", false),
            ("GNOME_KEYRING_CONTROL", false),
            ("CODEX_CA_CERTIFICATE", false),
            ("HOME", false),
            ("PATH", false),
            ("HTTPS_PROXY", false),
            ("NODE_EXTRA_CA_CERTS", false),
        ] {
            assert_eq!(is_kept_back(OsStr::new(name)), is_kept, "{name}");
        }
    }
}
