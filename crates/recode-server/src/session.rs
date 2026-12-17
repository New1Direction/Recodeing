//! Child agent process lifecycle for single-use mock/demo and persistent live sessions.

use crate::{
    CUT_LINE, INPUT_TIMEOUT, MAX_INPUT_LINE, MAX_OUTPUT_LINE, SOCKET_TIMEOUT, Shared,
    fits_input_budget, notice, ready_event, stop_reason, valid_input, write_input,
};
use axum::extract::ws::{Message, WebSocket};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    sync::{Arc, atomic::Ordering},
};
use tokio::{
    io::AsyncWriteExt,
    process::{Child, ChildStdin, Command},
    sync::{Mutex, mpsc},
    task::JoinHandle,
};
use tokio_util::codec::{FramedRead, LinesCodec};

const MAX_EVENTS: usize = 50_000;
const MAX_HISTORY_EVENTS: usize = 1_000;

struct StreamCheck {
    started: bool,
    session_id: Value,
    result: bool,
    events: usize,
}

impl StreamCheck {
    fn new() -> Self {
        Self {
            started: false,
            session_id: Value::Null,
            result: false,
            events: 0,
        }
    }

    fn accept(&mut self, line: &str) -> bool {
        self.events += 1;
        if self.events > MAX_EVENTS || self.result {
            return false;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return false;
        };
        let Some(object) = value.as_object() else {
            return false;
        };
        let Some(kind) = object.get("type").and_then(Value::as_str) else {
            return false;
        };
        if !self.started {
            if kind != "system"
                || object.get("subtype").and_then(Value::as_str) != Some("init")
                || object.get("protocol").and_then(Value::as_str) != Some("recode-line@v1")
            {
                return false;
            }
            let Some(session_id) = object.get("session_id") else {
                return false;
            };
            if !session_id.is_null() && !session_id.is_string() {
                return false;
            }
            self.session_id = session_id.clone();
            self.started = true;
            return true;
        }
        if object.get("session_id") != Some(&self.session_id)
            || object
                .get("parent_tool_use_id")
                .is_some_and(|v| !v.is_null())
            || (kind == "system" && object.get("subtype").and_then(Value::as_str) == Some("init"))
        {
            return false;
        }
        if kind == "result" {
            self.result = true;
        }
        true
    }
}

struct ClientClaimGuard(Arc<Shared>);

impl Drop for ClientClaimGuard {
    fn drop(&mut self) {
        self.0.active_client.store(false, Ordering::SeqCst);
    }
}

struct SessionEnded(Arc<Shared>);

impl Drop for SessionEnded {
    fn drop(&mut self) {
        self.0.session_done.notify_one();
    }
}

/// `--max-requests` caps every model call the chat process makes, helpers included, for the
/// life of the chat, not one turn. Helper modes need a shared cap; size it for a whole chat.
const PLAN_CHAT_REQUEST_CAP: u32 = 60;
const DEEP_CHAT_REQUEST_CAP: u32 = 120;

#[cfg(test)]
pub(crate) fn build_live_args(
    base_args: &[OsString],
    provider: Option<&str>,
    model: Option<&str>,
    orchestrator: &str,
    resume_take_id: Option<&str>,
    gate_mode: Option<&str>,
) -> Vec<OsString> {
    build_live_args_with_flags(
        base_args,
        provider,
        model,
        orchestrator,
        resume_take_id,
        gate_mode,
        false,
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_live_args_with_flags(
    base_args: &[OsString],
    provider: Option<&str>,
    model: Option<&str>,
    orchestrator: &str,
    resume_take_id: Option<&str>,
    gate_mode: Option<&str>,
    ultraspeed: bool,
    no_push: bool,
    unplugged: bool,
) -> Vec<OsString> {
    let is_full_auto = gate_mode == Some("full_auto");
    let mut out = Vec::with_capacity(base_args.len() + 18);
    let mut i = 0;
    while i < base_args.len() {
        let arg = &base_args[i];
        if (arg == "--provider"
            || arg == "--model"
            || arg == "--resume"
            || arg == "--max-requests"
            || arg == "--gate"
            || (is_full_auto && arg == "--booth"))
            && i + 1 < base_args.len()
        {
            i += 2;
            continue;
        }
        if arg == "--delegate-readonly"
            || arg == "--delegate-edit"
            || arg == "--delegate-edit-parallel"
            || arg == "--local-workers"
            || arg == "--full-auto"
            || arg == "--ultraspeed"
            || arg == "--no-push"
            || arg == "--unplugged"
        {
            i += 1;
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    if let Some(p) = provider {
        out.push("--provider".into());
        out.push(p.into());
    }
    if let Some(m) = model {
        out.push("--model".into());
        out.push(m.into());
    }
    if is_full_auto {
        out.push("--full-auto".into());
    } else if let Some(gate) = gate_mode {
        out.push("--gate".into());
        out.push(gate.into());
    }
    if ultraspeed {
        out.push("--ultraspeed".into());
    }
    if unplugged {
        out.push("--unplugged".into());
    }
    if no_push && !is_full_auto {
        out.push("--no-push".into());
    }
    match orchestrator {
        // Rush, like Smart, keeps the agent's per-turn limit and no whole-chat cap.
        "rush" => {}
        "plan" => {
            out.push("--delegate-readonly".into());
            out.push("--local-workers".into());
            out.push("--max-requests".into());
            out.push(PLAN_CHAT_REQUEST_CAP.to_string().into());
        }
        "deep" | "team" | "auto" => {
            out.push("--delegate-readonly".into());
            out.push("--delegate-edit".into());
            out.push("--delegate-edit-parallel".into());
            out.push("--local-workers".into());
            out.push("--max-requests".into());
            out.push(DEEP_CHAT_REQUEST_CAP.to_string().into());
        }
        _ => {}
    }
    if let Some(take_id) = resume_take_id {
        out.push("--resume".into());
        out.push(take_id.into());
    }
    out
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RuntimeOrchEnv {
    pub(crate) verify_command: Option<String>,
    pub(crate) verify_max_retries: Option<u8>,
    pub(crate) verify_in_sandbox: bool,
    pub(crate) escalation_provider: Option<String>,
    pub(crate) escalation_model: Option<String>,
    pub(crate) external_cli_worker: Option<String>,
}

struct LiveChildState {
    generation: u64,
    provider: Option<String>,
    model: Option<String>,
    subagent_provider: Option<String>,
    subagent_model: Option<String>,
    orch_env: Option<RuntimeOrchEnv>,
    orchestrator: String,
    gate_mode: Option<String>,
    ultraspeed: bool,
    no_push: bool,
    unplugged: bool,
    active_take_id: Option<String>,
    history: Vec<String>,
    stream_thinking: String,
    stream_text: String,
    active_turn: bool,
    first_sent: bool,
    sent_bytes: usize,
    child_ended: bool,
    stdin: Option<ChildStdin>,
    child: Option<Child>,
    reader_task: Option<JoinHandle<()>>,
    live_tx: Option<mpsc::Sender<String>>,
}

pub(crate) struct LiveSessionManager {
    inner: Mutex<LiveChildState>,
}

impl LiveSessionManager {
    pub(crate) fn new(
        provider: Option<String>,
        model: Option<String>,
        subagent_provider: Option<String>,
        subagent_model: Option<String>,
    ) -> Self {
        Self {
            inner: Mutex::new(LiveChildState {
                generation: 0,
                provider,
                model,
                subagent_provider,
                subagent_model,
                orch_env: None,
                orchestrator: "smart".into(),
                gate_mode: None,
                ultraspeed: false,
                no_push: false,
                unplugged: false,
                active_take_id: None,
                history: Vec::new(),
                stream_thinking: String::new(),
                stream_text: String::new(),
                active_turn: false,
                first_sent: false,
                sent_bytes: 0,
                child_ended: false,
                stdin: None,
                child: None,
                reader_task: None,
                live_tx: None,
            }),
        }
    }

    fn spawn_child_locked(
        guard: &mut LiveChildState,
        shared: &Arc<Shared>,
        resume_take_id: Option<&str>,
    ) -> Result<(), &'static str> {
        let args = build_live_args_with_flags(
            &shared.config.child_args,
            guard.provider.as_deref(),
            guard.model.as_deref(),
            &guard.orchestrator,
            resume_take_id,
            guard.gate_mode.as_deref(),
            guard.ultraspeed,
            guard.no_push,
            guard.unplugged,
        );
        let mut cmd = Command::new(&shared.config.executable);
        cmd.args(&args)
            .current_dir(shared.current_project())
            .env("RECODE_SWARM_API_URL", &shared.origin)
            .env("RECODE_SWARM_API_TOKEN", &shared.token)
            .env(crate::chat_visuals_assets::AGENT_ENV, "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        if let (Some(sub_p), Some(sub_m)) = (&guard.subagent_provider, &guard.subagent_model) {
            cmd.env("RECODE_SUBAGENT_PROVIDER", sub_p)
                .env("RECODE_SUBAGENT_MODEL", sub_m)
                .env("RECODE_FAST_MODEL", sub_m);
            let same_model = guard.provider.as_deref() == Some(sub_p.as_str())
                && guard.model.as_deref() == Some(sub_m.as_str());
            if !same_model && std::env::var("RECODE_SECOND_EAR").as_deref() != Ok("0") {
                cmd.env("RECODE_SECOND_EAR", "1");
            } else {
                cmd.env_remove("RECODE_SECOND_EAR");
            }
        } else {
            cmd.env_remove("RECODE_SUBAGENT_PROVIDER")
                .env_remove("RECODE_SUBAGENT_MODEL")
                .env_remove("RECODE_FAST_MODEL")
                .env_remove("RECODE_SECOND_EAR");
        }
        if let Some(orch_env) = &guard.orch_env {
            match &orch_env.verify_command {
                Some(v) => {
                    cmd.env("RECODE_VERIFY_CMD", v);
                }
                None => {
                    cmd.env_remove("RECODE_VERIFY_CMD");
                }
            }
            match orch_env.verify_max_retries {
                Some(r) => {
                    cmd.env("RECODE_VERIFY_MAX_RETRIES", r.to_string());
                }
                None => {
                    cmd.env_remove("RECODE_VERIFY_MAX_RETRIES");
                }
            }
            if orch_env.verify_in_sandbox {
                cmd.env("RECODE_VERIFY_SANDBOX", "1");
            } else {
                cmd.env_remove("RECODE_VERIFY_SANDBOX");
            }
            match (&orch_env.escalation_provider, &orch_env.escalation_model) {
                (Some(p), Some(m)) => {
                    cmd.env("RECODE_ESCALATION_PROVIDER", p)
                        .env("RECODE_ESCALATION_MODEL", m);
                }
                _ => {
                    cmd.env_remove("RECODE_ESCALATION_PROVIDER")
                        .env_remove("RECODE_ESCALATION_MODEL");
                }
            }
            match &orch_env.external_cli_worker {
                Some(cli) => {
                    cmd.env("RECODE_EXTERNAL_CLI_WORKER", cli);
                }
                None => {
                    cmd.env_remove("RECODE_EXTERNAL_CLI_WORKER");
                }
            }
        }
        let mut child = cmd
            .spawn()
            .map_err(|_| "Could not start Recode. Check the launching terminal.")?;
        let Some(stdin) = child.stdin.take() else {
            return Err("Could not open the agent session.");
        };
        let Some(stdout) = child.stdout.take() else {
            return Err("Could not open the agent session.");
        };
        let stderr = child.stderr.take().map(stop_reason::relay);
        guard.generation = guard.generation.saturating_add(1);
        let epoch = guard.generation;
        guard.stdin = Some(stdin);
        guard.child = Some(child);
        guard.first_sent = false;
        guard.sent_bytes = 0;
        guard.child_ended = false;
        guard.stream_thinking.clear();
        guard.stream_text.clear();

        let mgr = shared.clone();
        guard.reader_task = Some(tokio::spawn(async move {
            live_reader_loop(mgr, stdout, stderr, epoch).await;
        }));
        Ok(())
    }

    async fn stop_current_child(&self) {
        let (stdin, child, reader, first_sent, sent_bytes) = {
            let mut guard = self.inner.lock().await;
            guard.generation = guard.generation.saturating_add(1);
            (
                guard.stdin.take(),
                guard.child.take(),
                guard.reader_task.take(),
                guard.first_sent,
                guard.sent_bytes,
            )
        };
        if let Some(mut stdin) = stdin {
            if first_sent {
                let shutdown = br#"{"type":"shutdown_after_turn"}"#;
                if fits_input_budget(sent_bytes, shutdown.len() + 1, true) {
                    let _ = write_input(&mut stdin, shutdown, INPUT_TIMEOUT).await;
                } else if fits_input_budget(sent_bytes, CUT_LINE.len(), true) {
                    let _ = write_input(&mut stdin, &CUT_LINE[..CUT_LINE.len() - 1], INPUT_TIMEOUT)
                        .await;
                }
            }
            let _ = stdin.shutdown().await;
            drop(stdin);
        }
        if let Some(mut child) = child {
            let wait_timeout = if first_sent {
                std::time::Duration::from_secs(2)
            } else {
                std::time::Duration::from_millis(250)
            };
            if tokio::time::timeout(wait_timeout, child.wait())
                .await
                .is_err()
            {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
        if let Some(handle) = reader {
            handle.abort();
        }
    }

    /// The provider, model and open conversation a dashboard model request is made for.
    pub(crate) async fn side_target(&self) -> (Option<String>, Option<String>, Option<String>) {
        let guard = self.inner.lock().await;
        (
            guard.provider.clone(),
            guard.model.clone(),
            guard.active_take_id.clone(),
        )
    }

    /// Open `take` as the session's conversation without starting a child process.
    #[cfg(test)]
    pub(crate) async fn open_take_for_test(&self, provider: &str, model: &str, take: &str) {
        let mut guard = self.inner.lock().await;
        guard.provider = Some(provider.into());
        guard.model = Some(model.into());
        guard.active_take_id = Some(take.into());
    }

    pub(crate) async fn switch_model(
        &self,
        shared: &Arc<Shared>,
        provider: String,
        model: String,
    ) -> Result<Option<String>, &'static str> {
        self.stop_current_child().await;
        let mut guard = self.inner.lock().await;
        guard.provider = Some(provider);
        guard.model = Some(model);
        guard.active_turn = false;
        let resume_id = guard.active_take_id.clone();
        Self::spawn_child_locked(&mut guard, shared, resume_id.as_deref())?;
        Ok(resume_id)
    }

    pub(crate) async fn switch_orchestrator(
        &self,
        shared: &Arc<Shared>,
        orchestrator: String,
    ) -> Result<Option<String>, &'static str> {
        self.stop_current_child().await;
        let mut guard = self.inner.lock().await;
        guard.orchestrator = orchestrator;
        guard.active_turn = false;
        let resume_id = guard.active_take_id.clone();
        Self::spawn_child_locked(&mut guard, shared, resume_id.as_deref())?;
        Ok(resume_id)
    }

    pub(crate) async fn update_session_flags(
        &self,
        shared: &Arc<Shared>,
        gate_mode: String,
        ultraspeed: bool,
        no_push: bool,
        unplugged: bool,
    ) -> Result<Option<String>, &'static str> {
        self.stop_current_child().await;
        let mut guard = self.inner.lock().await;
        guard.gate_mode = Some(gate_mode);
        guard.ultraspeed = ultraspeed;
        guard.no_push = no_push;
        guard.unplugged = unplugged;
        guard.active_turn = false;
        let resume_id = guard.active_take_id.clone();
        Self::spawn_child_locked(&mut guard, shared, resume_id.as_deref())?;
        Ok(resume_id)
    }

    pub(crate) async fn start_fresh_take(&self, shared: &Arc<Shared>) -> Result<(), &'static str> {
        self.stop_current_child().await;
        let mut guard = self.inner.lock().await;
        guard.active_take_id = None;
        guard.history.clear();
        guard.stream_thinking.clear();
        guard.stream_text.clear();
        guard.active_turn = false;
        guard.first_sent = false;
        guard.sent_bytes = 0;
        Self::spawn_child_locked(&mut guard, shared, None)
    }

    pub(crate) async fn switch_orchestrator_models(
        &self,
        shared: &Arc<Shared>,
        provider: Option<String>,
        model: Option<String>,
        sub_provider: Option<String>,
        sub_model: Option<String>,
    ) -> Result<Option<String>, &'static str> {
        self.stop_current_child().await;
        let mut guard = self.inner.lock().await;
        if let Some(p) = provider {
            guard.provider = Some(p);
        }
        if let Some(m) = model {
            guard.model = Some(m);
        }
        guard.subagent_provider = sub_provider;
        guard.subagent_model = sub_model;
        guard.active_turn = false;
        let resume_id = guard.active_take_id.clone();
        Self::spawn_child_locked(&mut guard, shared, resume_id.as_deref())?;
        Ok(resume_id)
    }

    pub(crate) async fn update_orchestrator_config(
        &self,
        shared: &Arc<Shared>,
        env: RuntimeOrchEnv,
    ) {
        let should_respawn = {
            let mut guard = self.inner.lock().await;
            guard.orch_env = Some(env);
            !guard.active_turn && guard.child.is_some()
        };
        if should_respawn {
            self.stop_current_child().await;
            let mut guard = self.inner.lock().await;
            let resume_id = guard.active_take_id.clone();
            let _ = Self::spawn_child_locked(&mut guard, shared, resume_id.as_deref());
        }
    }

    pub(crate) async fn resume_take(
        &self,
        shared: &Arc<Shared>,
        take_id: String,
        replay_history: Vec<String>,
    ) -> Result<(), &'static str> {
        self.stop_current_child().await;
        let mut guard = self.inner.lock().await;
        guard.active_take_id = Some(take_id.clone());
        guard.history = replay_history;
        if guard.history.len() > MAX_HISTORY_EVENTS {
            let trim = guard.history.len() - MAX_HISTORY_EVENTS;
            guard.history.drain(..trim);
        }
        guard.active_turn = false;
        guard.stream_thinking.clear();
        guard.stream_text.clear();
        Self::spawn_child_locked(&mut guard, shared, Some(take_id.as_str()))
    }

    pub(crate) async fn shutdown_graceful(&self) {
        self.stop_current_child().await;
    }

    async fn attach_and_snapshot(
        &self,
        shared: &Arc<Shared>,
        tx: mpsc::Sender<String>,
    ) -> Result<LiveSnapshot, &'static str> {
        let mut guard = self.inner.lock().await;
        let need_spawn = guard.child.is_none() || guard.stdin.is_none() || guard.child_ended;
        if need_spawn {
            let resume_id = guard.active_take_id.clone();
            Self::spawn_child_locked(&mut guard, shared, resume_id.as_deref())?;
        }
        guard.live_tx = Some(tx);
        Ok(LiveSnapshot {
            provider: guard.provider.clone(),
            model: guard.model.clone(),
            orchestrator: guard.orchestrator.clone(),
            take_id: guard.active_take_id.clone(),
            history: guard.history.clone(),
            stream_thinking: guard.stream_thinking.clone(),
            stream_text: guard.stream_text.clone(),
            active_turn: guard.active_turn,
        })
    }

    async fn detach_ws(&self) {
        let mut guard = self.inner.lock().await;
        guard.live_tx = None;
    }

    async fn handle_ws_input(
        &self,
        shared: &Arc<Shared>,
        line: &str,
    ) -> Result<(), (&'static str, &'static str)> {
        let size = line.len().saturating_add(1);
        let is_cut = matches!(
            recode_line::parse_in_line(line, 1),
            Ok(Some(recode_line::InMessage::Cut))
        );
        let (mut stdin, respawning_needed, first_sent, sent_bytes) = {
            let mut guard = self.inner.lock().await;
            (
                guard.stdin.take(),
                guard.child.is_none() || guard.child_ended,
                guard.first_sent,
                guard.sent_bytes,
            )
        };
        if respawning_needed {
            if let Some(s) = stdin {
                drop(s);
            }
            let mut guard = self.inner.lock().await;
            let resume_id = guard.active_take_id.clone();
            if Self::spawn_child_locked(&mut guard, shared, resume_id.as_deref()).is_err() {
                return Err(("error", "Could not restart the agent session."));
            }
            stdin = guard.stdin.take();
        }
        let Some(mut stdin) = stdin else {
            return Err(("error", "The agent session is closed."));
        };

        let effective_first_sent = first_sent;
        if size > MAX_INPUT_LINE
            || !fits_input_budget(sent_bytes, size, is_cut)
            || !valid_input(line, effective_first_sent)
        {
            let mut guard = self.inner.lock().await;
            guard.stdin = Some(stdin);
            return Err((
                "input_rejected",
                "Input is unsupported or exceeds the session limit. Stop the turn or close the session, then inspect the project.",
            ));
        }

        if !write_input(&mut stdin, line.as_bytes(), INPUT_TIMEOUT).await {
            return Err((
                "error",
                "The agent's input outcome is unknown; inspect the project before retrying.",
            ));
        }

        let mut guard = self.inner.lock().await;
        guard.sent_bytes += size;
        guard.first_sent = true;
        guard.stdin = Some(stdin);
        if matches!(
            recode_line::parse_in_line(line, 1),
            Ok(Some(recode_line::InMessage::User { .. }))
        ) {
            guard.active_turn = true;
        }
        Ok(())
    }
}

struct LiveSnapshot {
    provider: Option<String>,
    model: Option<String>,
    orchestrator: String,
    take_id: Option<String>,
    history: Vec<String>,
    stream_thinking: String,
    stream_text: String,
    active_turn: bool,
}

async fn live_reader_loop(
    shared: Arc<Shared>,
    stdout: tokio::process::ChildStdout,
    mut stderr: Option<JoinHandle<Option<String>>>,
    generation: u64,
) {
    let mut output = FramedRead::new(stdout, LinesCodec::new_with_max_length(MAX_OUTPUT_LINE));
    let mut check = StreamCheck::new();
    let Some(manager) = shared.live_manager.as_ref() else {
        return;
    };

    loop {
        let next = output.next().await;
        match next {
            Some(Ok(line)) if check.accept(&line) => {
                let mut tx_opt = None;
                if let Ok(parsed) = serde_json::from_str::<Value>(&line) {
                    let kind = parsed.get("type").and_then(Value::as_str).unwrap_or("");
                    let subtype = parsed.get("subtype").and_then(Value::as_str).unwrap_or("");
                    let parent_is_null =
                        parsed.get("parent_tool_use_id").is_none_or(Value::is_null);

                    let mut guard = manager.inner.lock().await;
                    if guard.generation != generation {
                        return;
                    }
                    if kind == "system" && subtype == "init" {
                        if let Some(sid) = parsed.get("session_id").and_then(Value::as_str) {
                            guard.active_take_id = Some(sid.to_string());
                        }
                    } else if kind == "stream_event" {
                        if parent_is_null
                            && let Some(event) = parsed.get("event")
                            && event.get("type").and_then(Value::as_str)
                                == Some("content_block_delta")
                            && let Some(delta) = event.get("delta")
                        {
                            let dtype = delta.get("type").and_then(Value::as_str).unwrap_or("");
                            if dtype == "thinking_delta"
                                && let Some(chunk) = delta.get("thinking").and_then(Value::as_str)
                            {
                                guard.stream_thinking.push_str(chunk);
                            } else if dtype == "text_delta"
                                && let Some(chunk) = delta.get("text").and_then(Value::as_str)
                            {
                                guard.stream_text.push_str(chunk);
                            }
                        }
                    } else {
                        if kind == "assistant" {
                            guard.stream_thinking.clear();
                            guard.stream_text.clear();
                        } else if kind == "user" {
                            guard.active_turn = true;
                        } else if (kind == "system"
                            && matches!(subtype, "idle" | "turn_finished" | "turn_failed"))
                            || kind == "result"
                        {
                            guard.stream_thinking.clear();
                            guard.stream_text.clear();
                            guard.active_turn = false;
                        }
                        if kind != "result" {
                            guard.history.push(line.clone());
                            if guard.history.len() > MAX_HISTORY_EVENTS {
                                let trim = guard.history.len() - MAX_HISTORY_EVENTS;
                                guard.history.drain(..trim);
                            }
                        }
                    }
                    tx_opt = guard.live_tx.clone();
                }
                if let Some(tx) = tx_opt {
                    let _ = tx.send(line).await;
                }
            }
            Some(_) => {
                let tx_opt = {
                    let mut guard = manager.inner.lock().await;
                    if guard.generation != generation {
                        return;
                    }
                    guard.child_ended = true;
                    guard.active_turn = false;
                    guard.live_tx.clone()
                };
                if let Some(tx) = tx_opt {
                    let err_msg = json!({
                        "type": "dashboard",
                        "format": "recode-dashboard@v2",
                        "subtype": "error",
                        "message": "The agent returned an invalid or oversized event; inspect the project before retrying."
                    });
                    let _ = tx.send(err_msg.to_string()).await;
                }
                break;
            }
            None => {
                let tx_opt = {
                    let mut guard = manager.inner.lock().await;
                    if guard.generation != generation {
                        return;
                    }
                    guard.child_ended = true;
                    guard.active_turn = false;
                    guard.stdin = None;
                    guard.child = None;
                    guard.live_tx.clone()
                };
                if let Some(tx) = tx_opt {
                    let notice_json = if check.result {
                        json!({
                            "type": "dashboard",
                            "format": "recode-dashboard@v2",
                            "subtype": "closed",
                            "message": "Session ended. Send a message or resume a saved session to continue."
                        })
                    } else {
                        json!({
                            "type": "dashboard",
                            "format": "recode-dashboard@v2",
                            "subtype": "error",
                            "message": stop_reason::ended_without_result(stderr.take()).await
                        })
                    };
                    let _ = tx.send(notice_json.to_string()).await;
                }
                break;
            }
        }
    }
}

pub(crate) async fn handle_socket(socket: WebSocket, state: Arc<Shared>) {
    let _claim_guard = ClientClaimGuard(state.clone());
    if state.live_manager.is_some() {
        run_live_session(socket, state).await;
    } else {
        let _ended = SessionEnded(state.clone());
        run_single_session(socket, state).await;
    }
}

async fn run_live_session(mut socket: WebSocket, state: Arc<Shared>) {
    let Some(manager) = state.live_manager.clone() else {
        return;
    };
    let (tx, mut rx) = mpsc::channel::<String>(256);
    let snapshot = match manager.attach_and_snapshot(&state, tx).await {
        Ok(s) => s,
        Err(msg) => {
            notice(&mut socket, "error", msg).await;
            return;
        }
    };

    let ready = ready_event(
        &state.config,
        snapshot.provider.as_deref(),
        snapshot.model.as_deref(),
        Some(snapshot.orchestrator.as_str()),
        snapshot.take_id.as_deref(),
    );
    if !matches!(
        tokio::time::timeout(
            SOCKET_TIMEOUT,
            socket.send(Message::Text(ready.to_string().into()))
        )
        .await,
        Ok(Ok(()))
    ) {
        manager.detach_ws().await;
        return;
    }

    for line in &snapshot.history {
        if !matches!(
            tokio::time::timeout(
                SOCKET_TIMEOUT,
                socket.send(Message::Text(line.clone().into()))
            )
            .await,
            Ok(Ok(()))
        ) {
            manager.detach_ws().await;
            return;
        }
    }
    if !snapshot.stream_thinking.is_empty() {
        let delta = json!({
            "type": "stream_event",
            "session_id": snapshot.take_id,
            "parent_tool_use_id": null,
            "event": {
                "type": "content_block_delta",
                "index": 0,
                "delta": { "type": "thinking_delta", "thinking": snapshot.stream_thinking }
            }
        });
        let _ = tokio::time::timeout(
            SOCKET_TIMEOUT,
            socket.send(Message::Text(delta.to_string().into())),
        )
        .await;
    }
    if !snapshot.stream_text.is_empty() {
        let delta = json!({
            "type": "stream_event",
            "session_id": snapshot.take_id,
            "parent_tool_use_id": null,
            "event": {
                "type": "content_block_delta",
                "index": 0,
                "delta": { "type": "text_delta", "text": snapshot.stream_text }
            }
        });
        let _ = tokio::time::timeout(
            SOCKET_TIMEOUT,
            socket.send(Message::Text(delta.to_string().into())),
        )
        .await;
    }
    if !snapshot.active_turn && !snapshot.history.is_empty() {
        let idle = json!({
            "type": "system",
            "subtype": "idle",
            "parent_tool_use_id": null,
            "session_id": snapshot.take_id,
        });
        let _ = tokio::time::timeout(
            SOCKET_TIMEOUT,
            socket.send(Message::Text(idle.to_string().into())),
        )
        .await;
    }

    loop {
        tokio::select! {
            incoming = socket.next() => match incoming {
                Some(Ok(Message::Text(line))) => {
                    if let Err((subtype, msg)) = manager.handle_ws_input(&state, &line).await {
                        notice(&mut socket, subtype, msg).await;
                        if subtype == "error" {
                            break;
                        }
                    }
                }
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                Some(Ok(Message::Binary(_))) => {
                    notice(&mut socket, "input_rejected", "Only text messages are supported.").await;
                }
                _ => {
                    break;
                }
            },
            outgoing = rx.recv() => match outgoing {
                Some(line) => {
                    if !matches!(
                        tokio::time::timeout(SOCKET_TIMEOUT, socket.send(Message::Text(line.into()))).await,
                        Ok(Ok(()))
                    ) {
                        break;
                    }
                }
                None => break,
            }
        }
    }

    manager.detach_ws().await;
}

async fn run_single_session(mut socket: WebSocket, state: Arc<Shared>) {
    let mut child = match Command::new(&state.config.executable)
        .args(&state.config.child_args)
        .current_dir(state.current_project())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(_) => {
            notice(
                &mut socket,
                "error",
                "Could not start Recode. Check the launching terminal.",
            )
            .await;
            return;
        }
    };
    let (Some(mut input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
        notice(&mut socket, "error", "Could not open the agent session.").await;
        return;
    };
    let mut stderr = child.stderr.take().map(stop_reason::relay);
    let ready = ready_event(
        &state.config,
        state.config.intro.provider.as_deref(),
        state.config.intro.model.as_deref(),
        None,
        None,
    );
    if !matches!(
        tokio::time::timeout(
            SOCKET_TIMEOUT,
            socket.send(Message::Text(ready.to_string().into()))
        )
        .await,
        Ok(Ok(()))
    ) {
        return;
    }
    let mut output = FramedRead::new(output, LinesCodec::new_with_max_length(MAX_OUTPUT_LINE));
    let mut check = StreamCheck::new();
    let mut first_sent = false;
    let mut sent_bytes = 0_usize;
    let mut disconnected = false;
    let mut uncertain_input = false;
    loop {
        tokio::select! {
            incoming = socket.next() => match incoming {
                Some(Ok(Message::Text(line))) => {
                    let size = line.len().saturating_add(1);
                    let is_cut = matches!(recode_line::parse_in_line(&line, 1), Ok(Some(recode_line::InMessage::Cut)));
                    if size > MAX_INPUT_LINE || !fits_input_budget(sent_bytes, size, is_cut)
                        || !valid_input(&line, first_sent) {
                        notice(&mut socket, "input_rejected", "Input is unsupported or exceeds the session limit. Stop the turn or close the session, then inspect the project.").await;
                        continue;
                    }
                    if !write_input(&mut input, line.as_bytes(), INPUT_TIMEOUT).await {
                        uncertain_input = true;
                        notice(&mut socket, "error", "The agent's input outcome is unknown; inspect the project before retrying.").await;
                        break;
                    }
                    sent_bytes += size;
                    first_sent = true;
                }
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                Some(Ok(Message::Binary(_))) => notice(&mut socket, "input_rejected", "Only text messages are supported.").await,
                _ => { disconnected = true; break; }
            },
            line = output.next() => match line {
                Some(Ok(line)) if check.accept(&line) => {
                    if !matches!(tokio::time::timeout(SOCKET_TIMEOUT, socket.send(Message::Text(line.into()))).await, Ok(Ok(()))) { disconnected = true; break; }
                }
                Some(_) => {
                    notice(&mut socket, "error", "The agent returned an invalid or oversized event; inspect the project before retrying.").await;
                    break;
                }
                None => {
                    if !check.result {
                        notice(&mut socket, "error", &stop_reason::ended_without_result(stderr.take()).await).await;
                    } else {
                        notice(&mut socket, "closed", "Session ended. Start a new dashboard for another session.").await;
                    }
                    break;
                }
            }
        }
    }
    if disconnected || !check.result {
        if first_sent && !uncertain_input && fits_input_budget(sent_bytes, CUT_LINE.len(), true) {
            let _ = write_input(&mut input, &CUT_LINE[..CUT_LINE.len() - 1], INPUT_TIMEOUT).await;
        }
        eprintln!(
            "Dashboard session interrupted; inspect the project and any running work before retrying."
        );
    }
    drop(input);
    if tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

#[cfg(test)]
pub(crate) fn stream_check_test_helper() -> bool {
    let mut stream = StreamCheck::new();
    assert!(!stream.accept(r#"{"type":"assistant","session_id":null}"#));
    assert!(stream.accept(
        r#"{"type":"system","subtype":"init","protocol":"recode-line@v1","session_id":null}"#
    ));
    assert!(!stream.accept(r#"{"type":"assistant","session_id":"other"}"#));
    assert!(stream.accept(r#"{"type":"result","session_id":null}"#));
    assert!(!stream.accept(r#"{"type":"assistant","session_id":null}"#));
    true
}

#[cfg(test)]
mod mode_limit_tests {
    use super::build_live_args;
    use std::ffi::OsString;

    fn max_requests(args: &[OsString]) -> Option<u32> {
        let pos = args.iter().position(|a| a == "--max-requests")?;
        args.get(pos + 1)?.to_str()?.parse().ok()
    }

    fn args_for(mode: &str) -> Vec<OsString> {
        build_live_args(&[], Some("anthropic"), Some("m"), mode, None, None)
    }

    #[test]
    fn rush_and_smart_chats_have_no_whole_chat_request_cap() {
        // The cap spans the whole chat process, so a small one ends a chat after a few turns.
        assert_eq!(max_requests(&args_for("rush")), None);
        assert_eq!(max_requests(&args_for("smart")), None);
    }

    #[test]
    fn helper_modes_keep_a_cap_sized_for_a_whole_chat() {
        for mode in ["plan", "deep", "team", "auto"] {
            let cap = max_requests(&args_for(mode)).expect("helper modes need a shared cap");
            assert!(
                cap >= 60,
                "{mode} cap {cap} would end a chat after a few turns"
            );
        }
    }
}

#[cfg(test)]
mod unplugged_switch_tests {
    use super::build_live_args_with_flags;
    use std::ffi::OsString;

    fn args(base: &[OsString], unplugged: bool) -> Vec<OsString> {
        build_live_args_with_flags(
            base,
            Some("anthropic"),
            Some("m"),
            "fast",
            None,
            Some("ask"),
            false,
            false,
            unplugged,
        )
    }

    #[test]
    fn the_unplugged_switch_starts_the_chat_with_the_flag() {
        assert!(args(&[], true).iter().any(|a| a == "--unplugged"));
        assert!(!args(&[], false).iter().any(|a| a == "--unplugged"));
    }

    #[test]
    fn turning_the_switch_off_drops_a_flag_from_the_launch_arguments() {
        let base: Vec<OsString> = vec!["--unplugged".into(), "--gate".into(), "ask".into()];
        assert!(!args(&base, false).iter().any(|a| a == "--unplugged"));
        assert_eq!(
            args(&base, true)
                .iter()
                .filter(|a| *a == "--unplugged")
                .count(),
            1
        );
    }
}
