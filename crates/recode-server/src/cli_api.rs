//! Embedded Claude Code & Codex CLI session manager for the Recodeing dashboard.

use crate::{Shared, api_authenticated, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

const MAX_CLI_LINES: usize = 500;
const MAX_CLI_INPUT_BYTES: usize = 16 * 1024;
const MAX_CLI_PROMPT_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CliTool {
    Claude,
    Codex,
}

impl CliTool {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Some(Self::Claude),
            "codex" | "codex-cli" => Some(Self::Codex),
            _ => None,
        }
    }

    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex CLI",
        }
    }

    fn resolve_binary(self) -> Option<PathBuf> {
        let env_key = match self {
            Self::Claude => "RECODE_TEST_CLAUDE_BIN",
            Self::Codex => "RECODE_TEST_CODEX_BIN",
        };
        if let Ok(override_path) = std::env::var(env_key) {
            let trimmed = override_path.trim();
            if !trimmed.is_empty() {
                let path = PathBuf::from(trimmed);
                if path.exists() {
                    return Some(path);
                }
            }
        }
        which::which(self.id()).ok()
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct CliLine {
    pub(crate) seq: u64,
    pub(crate) stream: String,
    pub(crate) text: String,
}

#[derive(Default)]
struct CliInner {
    running: bool,
    tool: Option<String>,
    mode: Option<String>,
    exit_code: Option<i32>,
    next_seq: u64,
    lines: VecDeque<CliLine>,
    stdin: Option<ChildStdin>,
    child: Option<Child>,
    tasks: Vec<JoinHandle<()>>,
}

#[derive(Default)]
pub(crate) struct CliManager {
    inner: Mutex<CliInner>,
}

fn sanitize_terminal_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.peek().copied() {
                Some('[') => {
                    let _ = chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    let _ = chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\u{07}' {
                            break;
                        }
                        if next == '\u{1b}' && chars.peek().copied() == Some('\\') {
                            let _ = chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    let _ = chars.next();
                }
                None => {}
            }
            continue;
        }
        if ch == '\r' || ch == '\u{07}' {
            continue;
        }
        if ch.is_control() && ch != '\t' {
            continue;
        }
        out.push(ch);
    }
    out
}

impl CliManager {
    async fn push_line(&self, stream: &str, text: String) {
        let mut guard = self.inner.lock().await;
        Self::push_line_locked(&mut guard, stream, text);
    }

    fn push_line_locked(guard: &mut CliInner, stream: &str, text: String) {
        guard.next_seq = guard.next_seq.saturating_add(1);
        let seq = guard.next_seq;
        let clean = sanitize_terminal_text(&text);
        if guard.lines.len() >= MAX_CLI_LINES {
            let _ = guard.lines.pop_front();
        }
        guard.lines.push_back(CliLine {
            seq,
            stream: stream.to_string(),
            text: clean,
        });
    }

    pub(crate) async fn stop(&self) {
        let (mut stdin, mut child, tasks) = {
            let mut guard = self.inner.lock().await;
            guard.running = false;
            (
                guard.stdin.take(),
                guard.child.take(),
                std::mem::take(&mut guard.tasks),
            )
        };
        if let Some(mut s) = stdin.take() {
            let _ = s.shutdown().await;
        }
        if let Some(mut c) = child.take() {
            let _ = c.kill().await;
            let _ = c.wait().await;
        }
        for handle in tasks {
            handle.abort();
        }
    }

    pub(crate) async fn clear(&self) {
        let mut guard = self.inner.lock().await;
        guard.lines.clear();
    }

    async fn start(
        self: &Arc<Self>,
        tool: CliTool,
        bin: PathBuf,
        mode: &str,
        prompt: &str,
        gate_mode: &str,
        cwd: PathBuf,
    ) -> Result<(), String> {
        self.stop().await;

        let mut args: Vec<String> = Vec::new();
        let is_turn = mode == "turn";
        match tool {
            CliTool::Claude => {
                if is_turn {
                    args.push("-p".to_string());
                    args.push(prompt.to_string());
                }
                match gate_mode {
                    "free" => args.push("--dangerously-skip-permissions".to_string()),
                    "workspace" => {
                        args.push("--permission-mode".to_string());
                        args.push("acceptEdits".to_string());
                    }
                    _ => {}
                }
            }
            CliTool::Codex => {
                if is_turn {
                    args.push("exec".to_string());
                    match gate_mode {
                        "free" => {
                            args.push("--dangerously-bypass-approvals-and-sandbox".to_string())
                        }
                        "workspace" => args.push("--full-auto".to_string()),
                        _ => {}
                    }
                    args.push(prompt.to_string());
                } else {
                    match gate_mode {
                        "free" => {
                            args.push("--dangerously-bypass-approvals-and-sandbox".to_string())
                        }
                        "workspace" => args.push("--full-auto".to_string()),
                        _ => {}
                    }
                }
            }
        }

        let direct_test = std::env::var("RECODE_TEST_CLI_DIRECT").as_deref() == Ok("1");
        let use_script_pty = !is_turn
            && !direct_test
            && cfg!(target_os = "macos")
            && Path::new("/usr/bin/script").exists();

        let mut cmd = if use_script_pty {
            let mut c = Command::new("/usr/bin/script");
            c.arg("-q").arg("/dev/null").arg(&bin).args(&args);
            c
        } else {
            let mut c = Command::new(&bin);
            c.args(&args);
            c
        };

        cmd.current_dir(&cwd)
            .env("TERM", "xterm-256color")
            .stdin(if is_turn {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("Could not launch {}: {err}", tool.label()))?;

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        {
            let mut guard = self.inner.lock().await;
            guard.running = true;
            guard.tool = Some(tool.id().to_string());
            guard.mode = Some(mode.to_string());
            guard.exit_code = None;
            guard.stdin = stdin;
            guard.child = Some(child);
            Self::push_line_locked(
                &mut guard,
                "system",
                format!(
                    "Started {} ({}) in {} [gate: {}]",
                    tool.label(),
                    mode,
                    cwd.display(),
                    gate_mode
                ),
            );
            if !is_turn
                && !prompt.trim().is_empty()
                && let Some(ref mut s) = guard.stdin
            {
                let line = format!("{prompt}\n");
                let _ = s.write_all(line.as_bytes()).await;
                let _ = s.flush().await;
            }
        }

        let mut tasks = Vec::new();
        if let Some(out) = stdout {
            let mgr = Arc::clone(self);
            tasks.push(tokio::spawn(async move {
                let mut reader = BufReader::new(out).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    mgr.push_line("stdout", line).await;
                }
            }));
        }
        if let Some(err) = stderr {
            let mgr = Arc::clone(self);
            tasks.push(tokio::spawn(async move {
                let mut reader = BufReader::new(err).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    mgr.push_line("stderr", line).await;
                }
            }));
        }

        let mgr_wait = Arc::clone(self);
        tasks.push(tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                let exited = {
                    let mut guard = mgr_wait.inner.lock().await;
                    if let Some(ref mut child) = guard.child {
                        match child.try_wait() {
                            Ok(Some(status)) => {
                                guard.child = None;
                                guard.stdin = None;
                                guard.running = false;
                                guard.exit_code = status.code();
                                Some(status.code())
                            }
                            Ok(None) => None,
                            Err(_) => {
                                guard.child = None;
                                guard.stdin = None;
                                guard.running = false;
                                guard.exit_code = Some(-1);
                                Some(Some(-1))
                            }
                        }
                    } else {
                        break;
                    }
                };
                if let Some(code) = exited {
                    mgr_wait
                        .push_line(
                            "system",
                            format!(
                                "Process exited ({})",
                                code.map_or_else(|| "signal".to_string(), |c| format!("code {c}"))
                            ),
                        )
                        .await;
                    break;
                }
            }
        }));

        let mut guard = self.inner.lock().await;
        guard.tasks = tasks;
        Ok(())
    }

    async fn send_input(&self, data: &str, signal: Option<&str>) -> Result<(), &'static str> {
        let mut guard = self.inner.lock().await;
        let Some(ref mut stdin) = guard.stdin else {
            return Err("No interactive CLI session is running.");
        };
        if let Some(sig) = signal {
            match sig {
                "ctrl_c" => {
                    stdin
                        .write_all(&[3_u8])
                        .await
                        .map_err(|_| "Failed to send Ctrl-C.")?;
                    let _ = stdin.flush().await;
                    Self::push_line_locked(&mut guard, "system", "^C".to_string());
                    return Ok(());
                }
                "eof" => {
                    stdin
                        .write_all(&[4_u8])
                        .await
                        .map_err(|_| "Failed to send EOF.")?;
                    let _ = stdin.flush().await;
                    return Ok(());
                }
                _ => return Err("Unsupported signal (use `ctrl_c` or `eof`)."),
            }
        }
        if data.len() > MAX_CLI_INPUT_BYTES {
            return Err("CLI input exceeds 16 KiB limit.");
        }
        let payload = if data.ends_with('\n') {
            data.to_string()
        } else {
            format!("{data}\n")
        };
        stdin
            .write_all(payload.as_bytes())
            .await
            .map_err(|_| "Failed to write to CLI stdin.")?;
        let _ = stdin.flush().await;
        Self::push_line_locked(&mut guard, "stdin", format!("> {}", data.trim_end()));
        Ok(())
    }

    async fn snapshot(&self, gate_mode: &str, project: &Path) -> serde_json::Value {
        let guard = self.inner.lock().await;
        let claude_bin = CliTool::Claude.resolve_binary();
        let codex_bin = CliTool::Codex.resolve_binary();
        json!({
            "running": guard.running,
            "tool": guard.tool,
            "mode": guard.mode,
            "exit_code": guard.exit_code,
            "gate_mode": gate_mode,
            "project": project.display().to_string(),
            "lines": guard.lines.iter().cloned().collect::<Vec<_>>(),
            "tools": [
                {
                    "id": "claude",
                    "label": "Claude Code",
                    "installed": claude_bin.is_some(),
                    "path": claude_bin.as_ref().map(|p| p.display().to_string())
                },
                {
                    "id": "codex",
                    "label": "Codex CLI",
                    "installed": codex_bin.is_some(),
                    "path": codex_bin.as_ref().map(|p| p.display().to_string())
                }
            ]
        })
    }
}

fn current_gate(state: &Shared) -> String {
    state
        .permission_state
        .lock()
        .map(|g| g.gate_mode.clone())
        .unwrap_or_else(|_| "ask".to_string())
}

pub(crate) async fn get_status(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let gate = current_gate(&state);
    let project = state.current_project();
    Json(state.cli_manager.snapshot(&gate, &project).await).into_response()
}

#[derive(Deserialize)]
pub(crate) struct RunCliRequest {
    tool: String,
    #[serde(default = "default_turn_mode")]
    mode: String,
    #[serde(default)]
    prompt: String,
}

fn default_turn_mode() -> String {
    "turn".to_string()
}

pub(crate) async fn run_cli(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<RunCliRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(tool) = CliTool::parse(&body.tool) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Unsupported CLI tool (use `claude` or `codex`)." })),
        )
            .into_response();
    };
    let mode = match body.mode.trim().to_ascii_lowercase().as_str() {
        "turn" | "prompt" | "oneshot" => "turn",
        "interactive" | "pty" | "shell" => "interactive",
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Unsupported CLI mode (use `turn` or `interactive`)." })),
            )
                .into_response();
        }
    };
    if mode == "turn" && body.prompt.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Prompt is required in prompt turn mode." })),
        )
            .into_response();
    }
    if body.prompt.len() > MAX_CLI_PROMPT_BYTES {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Prompt exceeds 16 KiB limit." })),
        )
            .into_response();
    }
    let Some(bin) = tool.resolve_binary() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": format!("`{}` was not found in PATH.", tool.id())
            })),
        )
            .into_response();
    };

    let gate = current_gate(&state);
    let project = state.current_project();
    if let Err(err) = state
        .cli_manager
        .start(tool, bin, mode, body.prompt.trim(), &gate, project.clone())
        .await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err })),
        )
            .into_response();
    }
    Json(state.cli_manager.snapshot(&gate, &project).await).into_response()
}

#[derive(Deserialize)]
pub(crate) struct CliInputRequest {
    #[serde(default)]
    data: String,
    signal: Option<String>,
}

pub(crate) async fn send_cli_input(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<CliInputRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if let Err(err) = state
        .cli_manager
        .send_input(&body.data, body.signal.as_deref())
        .await
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err })),
        )
            .into_response();
    }
    let gate = current_gate(&state);
    let project = state.current_project();
    Json(state.cli_manager.snapshot(&gate, &project).await).into_response()
}

pub(crate) async fn stop_cli(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    state.cli_manager.stop().await;
    state
        .cli_manager
        .push_line("system", "Stopped CLI process.".to_string())
        .await;
    let gate = current_gate(&state);
    let project = state.current_project();
    Json(state.cli_manager.snapshot(&gate, &project).await).into_response()
}

pub(crate) async fn clear_cli(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    state.cli_manager.clear().await;
    let gate = current_gate(&state);
    let project = state.current_project();
    Json(state.cli_manager.snapshot(&gate, &project).await).into_response()
}
