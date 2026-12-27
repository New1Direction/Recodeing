//! Live `gemini` child process manager with ephemeral isolated settings, `GEMINI_SYSTEM_MD`,
//! stdout JSONL event reader, stderr tail capture, and localhost [`McpBridge`].

use super::GeminiAgentError;
use super::mcp_bridge::{BridgeNotification, McpBridge};
use super::protocol::{apply_isolation_env, build_settings_json, build_spawn_args, mcp_tools_list};
use recode_core::{LlmError, ToolSpec};
use recode_gate::programs::Program;
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const MAX_STDERR_BYTES: usize = 4096;
static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

/// Events multiplexed from `gemini` stdout and the localhost HTTP [`McpBridge`].
#[derive(Debug)]
pub enum ProcessEvent {
    Json(Value),
    BridgeToolCall {
        call_id: String,
        name: String,
        arguments: Value,
    },
    StdoutError(String),
    StdoutEof,
}

struct SessionTempDir(PathBuf);

impl SessionTempDir {
    fn new() -> Result<Self, LlmError> {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("recode-gemini-agent-{}-{}", std::process::id(), id));
        fs::create_dir_all(&dir).map_err(|err| LlmError::Stream {
            message: format!("cannot create temporary gemini session dir: {err}"),
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
        Ok(Self(dir))
    }

    fn write_owner_only(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, LlmError> {
        let path = self.0.join(name);
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path).map_err(|err| LlmError::Stream {
            message: format!("cannot create temporary {name}: {err}"),
        })?;
        file.write_all(bytes).map_err(|err| LlmError::Stream {
            message: format!("cannot write temporary {name}: {err}"),
        })?;
        file.sync_all().map_err(|err| LlmError::Stream {
            message: format!("cannot sync temporary {name}: {err}"),
        })?;
        Ok(path)
    }
}

impl Drop for SessionTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// One live `gemini` CLI process running `--output-format stream-json`.
pub struct GeminiProcess {
    event_rx: mpsc::UnboundedReceiver<ProcessEvent>,
    mcp_bridge: Option<McpBridge>,
    stderr_tail: Arc<Mutex<String>>,
    _temp_dir: SessionTempDir,
    /// Dropped, it is killed with everything it started: `gemini` starts itself again as another process.
    _program: Program,
    _reader_task: JoinHandle<()>,
    _bridge_task: Option<JoinHandle<()>>,
    _stderr_task: JoinHandle<()>,
}

impl std::fmt::Debug for GeminiProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeminiProcess")
            .field("has_mcp_bridge", &self.mcp_bridge.is_some())
            .finish()
    }
}

/// Parameters for spawning one headless `gemini` CLI process.
pub struct SpawnOptions<'a> {
    pub executable: &'a Path,
    pub cwd: Option<&'a Path>,
    pub gemini_home: Option<&'a Path>,
    pub model: Option<&'a str>,
    pub resume_session_id: Option<&'a str>,
    pub system_prompt: &'a str,
    pub tools: &'a [ToolSpec],
    pub prompt_text: &'a str,
}

impl GeminiProcess {
    /// Spawn a `gemini` CLI process for one prompt turn (plus any interactive MCP tool loops).
    pub async fn spawn(opts: SpawnOptions<'_>) -> Result<Self, LlmError> {
        let SpawnOptions {
            executable,
            cwd,
            gemini_home,
            model,
            resume_session_id,
            system_prompt,
            tools,
            prompt_text,
        } = opts;
        let temp_dir = SessionTempDir::new()?;
        let (event_tx, event_rx) = mpsc::unbounded_channel::<ProcessEvent>();

        let offered_tools = mcp_tools_list(tools);
        let (mcp_bridge, bridge_task, settings_json) = if offered_tools.is_empty() {
            (None, None, build_settings_json(None, None))
        } else {
            let (notify_tx, mut notify_rx) = mpsc::unbounded_channel::<BridgeNotification>();
            let bridge = McpBridge::start(tools, notify_tx).await?;
            let settings = build_settings_json(Some(&bridge.url()), Some(bridge.bearer_token()));
            let relay_tx = event_tx.clone();
            let task = tokio::spawn(async move {
                while let Some(note) = notify_rx.recv().await {
                    match note {
                        BridgeNotification::ToolCall {
                            call_id,
                            name,
                            arguments,
                        } => {
                            if relay_tx
                                .send(ProcessEvent::BridgeToolCall {
                                    call_id,
                                    name,
                                    arguments,
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            });
            (Some(bridge), Some(task), settings)
        };

        let settings_bytes =
            serde_json::to_vec_pretty(&settings_json).map_err(|err| LlmError::Stream {
                message: format!("cannot serialize gemini settings.json: {err}"),
            })?;
        let settings_path = temp_dir.write_owner_only("settings.json", &settings_bytes)?;

        let system_md_path = if system_prompt.trim().is_empty() {
            None
        } else {
            Some(temp_dir.write_owner_only("system.md", system_prompt.as_bytes())?)
        };

        let mut cmd = Command::new(executable);
        cmd.args(build_spawn_args(model, resume_session_id));
        apply_isolation_env(
            &mut cmd,
            system_md_path.as_deref(),
            &settings_path,
            gemini_home,
        );
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

        let program = Program::start(&mut cmd, Stdio::piped()).map_err(|err| {
            GeminiAgentError::Spawn {
                message: err.to_string(),
            }
            .into_llm_error()
        })?;
        let mut program = program.killed_at_once();

        let mut stdin = program.take_stdin().ok_or_else(|| LlmError::Stream {
            message: "gemini stdin pipe unavailable".to_string(),
        })?;
        let stdout = program.take_stdout().ok_or_else(|| LlmError::Stream {
            message: "gemini stdout pipe unavailable".to_string(),
        })?;
        let stderr = program.take_stderr().ok_or_else(|| LlmError::Stream {
            message: "gemini stderr pipe unavailable".to_string(),
        })?;

        if !prompt_text.is_empty() {
            stdin
                .write_all(prompt_text.as_bytes())
                .await
                .map_err(|err| LlmError::Stream {
                    message: format!("failed writing prompt to gemini stdin: {err}"),
                })?;
            if !prompt_text.ends_with('\n') {
                let _ = stdin.write_all(b"\n").await;
            }
        }
        let _ = stdin.flush().await;
        drop(stdin);

        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let stderr_writer = Arc::clone(&stderr_tail);
        let stderr_task = tokio::spawn(async move {
            let mut reader = stderr;
            let mut buf = [0_u8; 1024];
            while let Ok(n) = reader.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let chunk = String::from_utf8_lossy(&buf[..n]);
                if let Ok(mut guard) = stderr_writer.lock() {
                    guard.push_str(&chunk);
                    if guard.len() > MAX_STDERR_BYTES {
                        let excess = guard.len() - MAX_STDERR_BYTES;
                        let mut cut = excess;
                        while !guard.is_char_boundary(cut) && cut < guard.len() {
                            cut += 1;
                        }
                        guard.drain(..cut);
                    }
                }
            }
        });

        let mut lines = BufReader::new(stdout).lines();
        let reader_tx = event_tx;
        let reader_task = tokio::spawn(async move {
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        if reader_tx.send(ProcessEvent::Json(value)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {
                        let _ = reader_tx.send(ProcessEvent::StdoutEof);
                        break;
                    }
                    Err(err) => {
                        let _ = reader_tx.send(ProcessEvent::StdoutError(format!(
                            "gemini stdout error: {err}"
                        )));
                        break;
                    }
                }
            }
        });

        Ok(Self {
            event_rx,
            mcp_bridge,
            stderr_tail,
            _temp_dir: temp_dir,
            _program: program,
            _reader_task: reader_task,
            _bridge_task: bridge_task,
            _stderr_task: stderr_task,
        })
    }

    /// Last stderr output captured from `gemini`, if any.
    pub fn stderr_tail(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }

    /// Deliver tool results to waiting `tools/call` handlers in [`McpBridge`].
    pub fn deliver_tool_results(&self, results: Vec<(String, Value)>) -> Result<(), LlmError> {
        let Some(bridge) = self.mcp_bridge.as_ref() else {
            return Err(LlmError::Stream {
                message: "gemini MCP bridge unavailable for tool delivery".to_string(),
            });
        };
        bridge.deliver_tool_results(results)
    }

    /// Abort any in-flight MCP bridge waiters on cancellation.
    pub fn abort_mcp(&self) {
        if let Some(bridge) = self.mcp_bridge.as_ref() {
            bridge.abort_pending();
        }
    }

    /// Read the next multiplexed process event, or `None` if all channels closed.
    pub async fn next_event(&mut self) -> Option<ProcessEvent> {
        self.event_rx.recv().await
    }
}
