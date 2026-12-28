//! Live `gemini` child process manager with ephemeral isolated settings, `GEMINI_SYSTEM_MD`,
//! stdout JSONL event reader, stderr tail capture, and localhost [`McpBridge`].

use super::GeminiAgentError;
use super::mcp_bridge::{BridgeNotification, McpBridge};
use super::protocol::{apply_isolation_env, build_settings_json, build_spawn_args, mcp_tools_list};
use recode_core::{LlmError, ToolSpec};
use recode_gate::programs::Program;
use serde_json::Value;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const MAX_STDERR_BYTES: usize = 4096;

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

/// The folder with the settings and instructions of one session. It is removed with the session.
struct SessionFolder(TempDir);

impl SessionFolder {
    fn new(work_dir: Option<&Path>) -> Result<Self, LlmError> {
        let place = match work_dir {
            Some(dir) => dir.to_path_buf(),
            None => recode_core::paths::Dirs::from_env()
                .map(|dirs| dirs.work_dir())
                .map_err(|err| LlmError::Stream {
                    message: format!("cannot determine data directory for gemini session: {err}"),
                })?,
        };
        let made = recode_gate::work_folder(&place, "recode-gemini-agent-");
        let made = made.map_err(|err| LlmError::Stream {
            message: format!("cannot create a folder for the gemini session: {err}"),
        })?;
        Ok(Self(made))
    }

    fn tmp_dir(&self) -> Result<PathBuf, LlmError> {
        let dir = self.0.path().join("tmp");
        std::fs::create_dir_all(&dir).map_err(|err| LlmError::Stream {
            message: format!("cannot create temporary folder for gemini session: {err}"),
        })?;
        Ok(dir)
    }

    fn write_owner_only(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, LlmError> {
        let path = self.0.path().join(name);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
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

/// One live `gemini` CLI process running `--output-format stream-json`.
pub struct GeminiProcess {
    event_rx: mpsc::UnboundedReceiver<ProcessEvent>,
    mcp_bridge: Option<McpBridge>,
    stderr_tail: Arc<Mutex<String>>,
    _folder: SessionFolder,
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
    /// [`super::GeminiAgentConfig::work_dir`]
    pub work_dir: Option<&'a Path>,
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
            work_dir,
            model,
            resume_session_id,
            system_prompt,
            tools,
            prompt_text,
        } = opts;
        let folder = SessionFolder::new(work_dir)?;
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
        let settings_path = folder.write_owner_only("settings.json", &settings_bytes)?;

        let system_md_path = if system_prompt.trim().is_empty() {
            None
        } else {
            Some(folder.write_owner_only("system.md", system_prompt.as_bytes())?)
        };

        let tmp_dir = folder.tmp_dir()?;
        let mut cmd = Command::new(executable);
        cmd.args(build_spawn_args(model, resume_session_id));
        apply_isolation_env(
            &mut cmd,
            system_md_path.as_deref(),
            &settings_path,
            gemini_home,
        );
        cmd.env("TMPDIR", &tmp_dir);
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
            _folder: folder,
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
