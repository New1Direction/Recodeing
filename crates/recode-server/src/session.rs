//! Child agent process lifecycle for single-use mock/demo and persistent live sessions.

use crate::chat_visuals_assets::tool_stream_api;
use crate::{
    CUT_LINE, INPUT_TIMEOUT, MAX_INPUT_LINE, MAX_OUTPUT_LINE, Shared, fits_input_budget,
    stop_reason, valid_input, write_input,
};
use axum::extract::ws::WebSocket;
use futures_util::StreamExt;
use recode_gate::programs::Program;
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::Ordering};
use tokio::{
    io::AsyncWriteExt,
    process::{ChildStdin, Command},
    sync::Mutex,
    task::JoinHandle,
};
use tokio_util::codec::{FramedRead, LinesCodec};

pub(crate) mod attach;
pub(crate) mod bus;
pub(crate) mod changed;
pub(crate) mod chats;
pub(crate) mod choices;
mod handed;
pub(crate) mod history;

use bus::StreamCheck;
pub(crate) use chats::LiveSessionManager;
use history::History;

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

#[path = "session_args.rs"]
mod args;
#[cfg(test)]
pub(crate) use args::build_live_args;
pub(crate) use args::build_live_args_with_flags;

/// Sets `key` in the agent's environment, or removes it so the dashboard's own value is not passed.
fn env_or_remove(cmd: &mut Command, key: &str, value: Option<&str>) {
    match value {
        Some(value) => cmd.env(key, value),
        None => cmd.env_remove(key),
    };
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

#[derive(Default)]
struct LiveChildState {
    generation: u64,
    /// The agent that is being stopped. What it says until it is gone still belongs to the conversation.
    leaving: Option<u64>,
    provider: Option<String>,
    model: Option<String>,
    subagent_provider: Option<String>,
    subagent_model: Option<String>,
    orch_env: Option<RuntimeOrchEnv>,
    orchestrator: String,
    choices: choices::RunChoices,
    gate_mode: Option<String>,
    ultraspeed: bool,
    no_push: bool,
    unplugged: bool,
    active_take_id: Option<String>,
    /// Something in this conversation is of the person's home folder, or of one that holds it. No guest gets it.
    is_wide: bool,
    history: History,
    stream_thinking: String,
    stream_text: String,
    active_turn: bool,
    /// How many messages wait at its agent, as it said last. `None` until one has said so.
    waits: Option<u64>,
    /// The messages that its agent was handed and has not read yet, by their line in its input.
    unread: VecDeque<u64>,
    /// What became of the messages that its agent was handed.
    handed: handed::Handed,
    /// Its agent was told to stop the turn, and has not ended it yet.
    is_stopping: bool,
    /// The question that waits for the person.
    asked: Option<String>,
    /// What other chats changed that the pages were told of since the last message: the chat and the file.
    told: HashSet<(String, String)>,
    first_sent: bool,
    sent_bytes: usize,
    sent_lines: u64,
    /// How many lines its agent has said.
    heard: usize,
    /// Where its agent keeps the output of the command it runs.
    output: Option<PathBuf>,
    child_ended: bool,
    /// Nobody can come back to it: it is not among the open chats any more.
    closed: bool,
    stdin: Option<ChildStdin>,
    child: Option<Program>,
    reader_task: Option<JoinHandle<()>>,
    bus: bus::SessionBus,
}

impl LiveChildState {
    /// Send `line` to every page. One that does not keep up is let go of: it comes back for what it missed.
    async fn tell_pages(&mut self, line: &str) {
        let dead = bus::fanout(self.bus.senders(), line).await;
        self.bus.prune(&dead);
    }

    /// The same for what belongs to the conversation, so that a page which opens later gets it too.
    async fn record(&mut self, line: String) {
        let line = self.history.push(line);
        self.tell_pages(&line).await;
    }

    fn end_turn(&mut self) {
        self.stream_thinking.clear();
        self.stream_text.clear();
        self.active_turn = false;
        self.is_stopping = false;
        self.waits = self.waits.map(|_| 0);
        self.unread.clear();
        self.handed.drop_waiting();
        self.asked = None;
    }

    /// Whether its agent has more to do when it says that a turn is over: a message waits there, or is on its way.
    fn goes_on(&self) -> bool {
        self.waits
            .is_some_and(|waits| waits > 0 || !self.unread.is_empty())
    }

    /// The output is that of the agent that was there, or of the conversation.
    fn forget_output(&self) {
        if let Some(folder) = &self.output {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// Something that the dashboard itself says in a conversation.
fn event(subtype: &str, more: Value) -> String {
    let mut event =
        json!({"type": "dashboard", "format": "recode-dashboard@v2", "subtype": subtype});
    if let (Some(event), Value::Object(more)) = (event.as_object_mut(), more) {
        event.extend(more);
    }
    event.to_string()
}

/// Do `work` to its end, also when nobody waits for it any more: a page that is loaded again drops its request.
async fn to_the_end<T: Send + 'static>(
    work: impl Future<Output = Result<T, &'static str>> + Send + 'static,
) -> Result<T, &'static str> {
    let done = tokio::spawn(work).await;
    done.unwrap_or(Err("Could not restart the agent session."))
}

/// The answer to an input that does not go to the agent.
const REJECTED: attach::Refused = (
    "input_rejected",
    "Input is unsupported or exceeds the session limit. Stop the turn or close the session, then inspect the project.",
);

/// What makes an agent read again what it was told of the other conversations when it started.
const REREAD_LINE: &str = "{\"type\":\"reread_memory\"}\n";

/// Whether the person looked at another chat since the agent of this one was done, and sends it `line` now.
fn came_back(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|message| message["came_back"] == true)
}

/// One open chat: its conversation, its settings and its agent.
pub(crate) struct Chat {
    /// What a page calls it. No other chat gets the same one.
    pub(crate) id: String,
    inner: Mutex<LiveChildState>,
    /// Held by whoever writes to the agent, or starts it or stops it.
    input_lock: Mutex<()>,
}

impl Chat {
    fn new(state: LiveChildState) -> Arc<Self> {
        Arc::new(Self {
            id: format!("chat-{}", recode_core::RunId::new()),
            inner: Mutex::new(state),
            input_lock: Mutex::new(()),
        })
    }

    /// An empty chat with the settings of this one.
    async fn like_this(&self) -> Arc<Self> {
        let this = self.inner.lock().await;
        Self::new(LiveChildState {
            provider: this.provider.clone(),
            model: this.model.clone(),
            subagent_provider: this.subagent_provider.clone(),
            subagent_model: this.subagent_model.clone(),
            orch_env: this.orch_env.clone(),
            orchestrator: this.orchestrator.clone(),
            choices: this.choices.clone(),
            gate_mode: this.gate_mode.clone(),
            ultraspeed: this.ultraspeed,
            no_push: this.no_push,
            unplugged: this.unplugged,
            ..LiveChildState::default()
        })
    }

    fn spawn_child_locked(
        self: &Arc<Self>,
        guard: &mut LiveChildState,
        shared: &Arc<Shared>,
        resume_take_id: Option<&str>,
    ) -> Result<(), &'static str> {
        if guard.closed {
            return Err(attach::NOT_OPEN.1);
        }
        let mut args = build_live_args_with_flags(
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
        guard.choices.add_to(&mut args);
        let project = shared.current_project();
        if shared.wide_at(&project).is_some() {
            guard.keep_to_owner();
        }
        let (mut cmd, _held) = shared.agent_in(&project).map_err(|_| {
            "Could not start Recode: the project is gone, or a link took its place. Open it again."
        })?;
        guard.output = tool_stream_api::folder_of(shared, &self.id);
        guard.forget_output();
        let output = guard.output.as_deref().and_then(Path::to_str);
        env_or_remove(&mut cmd, tool_stream_api::FOLDER_ENV, output);
        cmd.args(&args)
            .env("RECODE_SWARM_API_URL", &shared.origin)
            .env("RECODE_SWARM_API_TOKEN", &shared.token)
            .env(crate::chat_visuals_assets::AGENT_ENV, "1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let (Some(sub_p), Some(sub_m)) = (&guard.subagent_provider, &guard.subagent_model) {
            cmd.env("RECODE_SUBAGENT_PROVIDER", sub_p)
                .env("RECODE_SUBAGENT_MODEL", sub_m)
                .env("RECODE_FAST_MODEL", sub_m);
            let same_model = guard.provider.as_deref() == Some(sub_p.as_str())
                && guard.model.as_deref() == Some(sub_m.as_str());
            if !same_model && choices::review_wanted() {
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
            let retries = orch_env.verify_max_retries.map(|r| r.to_string());
            env_or_remove(
                &mut cmd,
                "RECODE_VERIFY_CMD",
                orch_env.verify_command.as_deref(),
            );
            env_or_remove(&mut cmd, "RECODE_VERIFY_MAX_RETRIES", retries.as_deref());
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
            let cli = orch_env.external_cli_worker.as_deref();
            env_or_remove(&mut cmd, "RECODE_EXTERNAL_CLI_WORKER", cli);
        }
        let mut child = Program::start(&mut cmd, std::process::Stdio::piped())
            .map_err(|_| "Could not start Recode. Check the launching terminal.")?;
        let Some(stdin) = child.take_stdin() else {
            return Err("Could not open the agent session.");
        };
        let Some(stdout) = child.take_stdout() else {
            return Err("Could not open the agent session.");
        };
        let stderr = child.take_stderr().map(stop_reason::relay);
        guard.generation = guard.generation.saturating_add(1);
        let epoch = guard.generation;
        guard.stdin = Some(stdin);
        guard.child = Some(child);
        guard.end_turn();
        guard.first_sent = false;
        (guard.sent_bytes, guard.sent_lines) = (0, 0);
        guard.heard = 0;
        guard.child_ended = false;

        let reader = live_reader_loop(self.clone(), shared.clone(), stdout, stderr, epoch);
        guard.reader_task = Some(tokio::spawn(reader));
        Ok(())
    }

    async fn stop_current_child(&self) {
        let (stdin, child, reader, first_sent, sent_bytes) = {
            let mut guard = self.inner.lock().await;
            guard.leaving = Some(guard.generation);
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
                child.stop().await;
            }
        }
        if let Some(mut reader) = reader {
            // It ends by itself with the agent's output, unless a program that is left over still holds that.
            let _ = tokio::time::timeout(std::time::Duration::from_millis(250), &mut reader).await;
            reader.abort();
        }
        let mut guard = self.inner.lock().await;
        guard.leaving = None;
        guard.forget_output();
    }

    /// Its agent ends, its pages are let go of, and nobody can come back to it.
    async fn close(&self) {
        {
            let mut guard = self.inner.lock().await;
            guard.closed = true;
            guard.bus = bus::SessionBus::default();
        }
        self.stop_current_child().await;
    }

    /// Close it if its agent has nothing to do and no page has it open.
    async fn close_if_unused(&self) -> bool {
        let Ok(_io) = self.input_lock.try_lock() else {
            return false;
        };
        {
            let mut guard = self.inner.lock().await;
            if guard.active_turn || guard.bus.subscriber_count() > 0 {
                return false;
            }
            guard.closed = true;
        }
        self.stop_current_child().await;
        true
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

    /// Start the agent again after `change`. A turn that is under way ends, and the pages are told that.
    async fn restart_with(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        change: impl FnOnce(&mut LiveChildState) + Send + 'static,
    ) -> Result<Option<String>, &'static str> {
        let (chat, shared) = (self.clone(), shared.clone());
        to_the_end(async move {
            let _io = chat.input_lock.lock().await;
            let was_at_work = chat.open_conversation().await.1;
            chat.stop_current_child().await;
            let mut guard = chat.inner.lock().await;
            change(&mut guard);
            if was_at_work {
                guard.end_turn();
                guard.record(event("restarted", json!({}))).await;
            }
            let resume_id = guard.active_take_id.clone();
            chat.spawn_child_locked(&mut guard, &shared, resume_id.as_deref())?;
            Ok(resume_id)
        })
        .await
    }

    pub(crate) async fn switch_model(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        provider: String,
        model: String,
    ) -> Result<Option<String>, &'static str> {
        let change = |guard: &mut LiveChildState| {
            guard.provider = Some(provider);
            guard.model = Some(model);
        };
        self.restart_with(shared, change).await
    }

    pub(crate) async fn switch_orchestrator_models(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        provider: Option<String>,
        model: Option<String>,
        sub_provider: Option<String>,
        sub_model: Option<String>,
    ) -> Result<Option<String>, &'static str> {
        let change = |guard: &mut LiveChildState| {
            guard.provider = provider.or(guard.provider.take());
            guard.model = model.or(guard.model.take());
            guard.subagent_provider = sub_provider;
            guard.subagent_model = sub_model;
        };
        self.restart_with(shared, change).await
    }

    async fn update_orchestrator_config(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        env: RuntimeOrchEnv,
    ) {
        let should_respawn = {
            let mut guard = self.inner.lock().await;
            guard.orch_env = Some(env);
            !guard.active_turn && guard.child.is_some()
        };
        if should_respawn {
            let _ = self.restart_with(shared, |_| {}).await;
        }
    }

    /// Whether its agent has nothing to do, and could be cut off in its next turn for what it was sent or has said. Those
    /// limits are for one run of the program: another one goes on with the saved conversation.
    async fn is_spent(&self, next: usize) -> bool {
        let guard = self.inner.lock().await;
        let is_near =
            guard.heard > bus::MAX_EVENTS / 2 || !fits_input_budget(guard.sent_bytes, next, false);
        is_near && !guard.active_turn && guard.child.is_some() && guard.active_take_id.is_some()
    }

    /// Hand `line` to the agent. It came on the page's connection `from`.
    async fn handle_ws_input(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        from: Option<u64>,
        line: &str,
    ) -> Result<(), (&'static str, &'static str)> {
        let _io = self.input_lock.lock().await;
        if let Some(from) = from
            && self.inner.lock().await.bus.is_refused(from)
        {
            return Err(attach::REPLACED);
        }
        let _files = shared.files_gate.message(line).await?;
        let size = line.len().saturating_add(1);
        let message = recode_line::parse_in_line(line, 1).ok().flatten();
        let is_stop = matches!(message, Some(recode_line::InMessage::StopTurn));
        let is_cut = is_stop || matches!(message, Some(recode_line::InMessage::Cut));
        let is_message = matches!(message, Some(recode_line::InMessage::User { .. }));
        let (has_begun, is_stopping) = {
            let guard = self.inner.lock().await;
            let is_there = guard.child.is_some() && !guard.child_ended;
            (guard.first_sent && is_there, guard.is_stopping)
        };
        if size > MAX_INPUT_LINE || !valid_input(line, has_begun) {
            return Err(REJECTED);
        }
        if is_stop && is_stopping {
            // It was meant for the same turn. The agent would drop what it was sent after the first one.
            return Ok(());
        }
        if is_message && self.is_spent(size + REREAD_LINE.len()).await {
            self.stop_current_child().await;
        }
        let (mut stdin, mut epoch, respawning_needed, first_sent, mut sent_bytes, is_at_work) = {
            let mut guard = self.inner.lock().await;
            (
                guard.stdin.take(),
                guard.generation,
                guard.child.is_none() || guard.child_ended,
                guard.first_sent,
                guard.sent_bytes,
                guard.active_turn,
            )
        };
        if respawning_needed {
            drop(stdin);
            let mut guard = self.inner.lock().await;
            let resume_id = guard.active_take_id.clone();
            let resume_id = resume_id.as_deref();
            if self
                .spawn_child_locked(&mut guard, shared, resume_id)
                .is_err()
            {
                return Err(("error", "Could not restart the agent session."));
            }
            // The folder that is open by now can be one that a guest has no business in.
            if from.is_some_and(|from| guard.bus.is_refused(from)) {
                return Err(attach::REPLACED);
            }
            epoch = guard.generation;
            stdin = guard.stdin.take();
            sent_bytes = 0;
        }
        let Some(mut stdin) = stdin else {
            return Err(("error", "The agent session is closed."));
        };

        // One that was just started reads it anyway, and one at work has the same prompt until it is done.
        let rereads =
            is_message && first_sent && !respawning_needed && !is_at_work && came_back(line);
        let before = if rereads { REREAD_LINE } else { "" };
        let written = before.len() + size;
        if !fits_input_budget(sent_bytes, written, is_cut) {
            let mut guard = self.inner.lock().await;
            if guard.generation == epoch {
                guard.stdin = Some(stdin);
            }
            return Err(REJECTED);
        }

        {
            // Before the agent can answer, so that the pages get it before what the agent makes of it.
            let mut guard = self.inner.lock().await;
            guard.sent_lines += if rereads { 2 } else { 1 };
            if is_message {
                guard.active_turn = true;
                guard.told.clear();
                let input_line = guard.sent_lines;
                guard.unread.push_back(input_line);
                if let Some(sent) = attach::sent_event(line, input_line) {
                    guard.handed.add(&sent);
                    guard.record(sent).await;
                }
            } else if is_stop && guard.active_turn {
                // Its place among the messages says which of them came before it: those that wait are not run.
                guard.is_stopping = true;
                guard.handed.stop();
                guard.record(event("stopping", json!({}))).await;
            }
        }
        let input = format!("{before}{line}");
        if !write_input(&mut stdin, input.as_bytes(), INPUT_TIMEOUT).await {
            let mut guard = self.inner.lock().await;
            if guard.generation == epoch {
                guard.child_ended = true;
                guard.active_turn = false;
            }
            return Err((
                "error",
                "The agent's input outcome is unknown; inspect the project before retrying.",
            ));
        }

        let mut guard = self.inner.lock().await;
        if guard.generation == epoch {
            guard.sent_bytes += written;
            guard.first_sent = true;
            guard.stdin = Some(stdin);
        }
        Ok(())
    }
}

async fn live_reader_loop(
    chat: Arc<Chat>,
    shared: Arc<Shared>,
    stdout: tokio::process::ChildStdout,
    mut stderr: Option<JoinHandle<Option<String>>>,
    generation: u64,
) {
    let mut output = FramedRead::new(stdout, LinesCodec::new_with_max_length(MAX_OUTPUT_LINE));
    let mut check = StreamCheck::new();
    let mut calls = changed::Calls::in_project(shared.current_project());

    loop {
        let next = output.next().await;
        match next {
            Some(Ok(line)) if check.accept(&line) => {
                let Ok(parsed) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                {
                    let mut guard = chat.inner.lock().await;
                    // The conversation goes on with another agent, so the end of this one is not the end of the session.
                    let is_leaving =
                        guard.leaving == Some(generation) && parsed["type"] != "result";
                    if guard.generation != generation && !is_leaving {
                        return;
                    }
                    guard.take_line(line, &parsed).await;
                }
                if let Some(chats) = shared.live_manager.as_ref()
                    && let Some(changed) = calls.changed_by(&parsed)
                {
                    chats.tell_the_others(&chat, changed).await;
                }
            }
            Some(_) => {
                let mut guard = chat.inner.lock().await;
                if guard.generation != generation {
                    return;
                }
                guard.child_ended = true;
                guard.end_turn();
                let message = "The agent returned an invalid or oversized event; inspect the project before retrying.";
                guard
                    .record(event("error", json!({"message": message})))
                    .await;
                break;
            }
            None => {
                let end = if check.result {
                    let message =
                        "Session ended. Send a message or resume a saved session to continue.";
                    event("closed", json!({"message": message}))
                } else {
                    let message = stop_reason::ended_without_result(stderr.take()).await;
                    event("error", json!({"message": message}))
                };
                let mut guard = chat.inner.lock().await;
                if guard.generation != generation {
                    return;
                }
                guard.child_ended = true;
                guard.end_turn();
                guard.stdin = None;
                guard.child = None;
                // What is sent after this is for the next agent, and what was sent before was not run.
                guard.record(end).await;
                break;
            }
        }
    }
}

impl LiveChildState {
    /// Keep what a page needs that opens later, and pass `line` on. `parsed` is what it says.
    async fn take_line(&mut self, line: String, parsed: &Value) {
        self.heard += 1;
        let kind = parsed.get("type").and_then(Value::as_str).unwrap_or("");
        let subtype = parsed.get("subtype").and_then(Value::as_str).unwrap_or("");
        let parent_is_null = parsed.get("parent_tool_use_id").is_none_or(Value::is_null);
        if kind == "system" && subtype == "init" {
            if let Some(sid) = parsed.get("session_id").and_then(Value::as_str) {
                self.active_take_id = Some(sid.to_string());
            }
            // It says nothing before it has read its first message.
            self.unread.pop_front();
            return self.tell_pages(&line).await;
        }
        if kind == "stream_event" {
            let event = &parsed["event"];
            let delta = &event["delta"];
            match (event["type"].as_str(), delta["type"].as_str()) {
                _ if !parent_is_null => {}
                // It begins, or it starts over.
                (Some("message_start"), _) => {
                    self.stream_thinking.clear();
                    self.stream_text.clear();
                }
                (Some("content_block_delta"), Some("thinking_delta")) => self
                    .stream_thinking
                    .push_str(delta["thinking"].as_str().unwrap_or("")),
                (Some("content_block_delta"), Some("text_delta")) => self
                    .stream_text
                    .push_str(delta["text"].as_str().unwrap_or("")),
                _ => {}
            }
            return self.tell_pages(&line).await;
        }
        self.handed.hear(parsed);
        match (kind, subtype) {
            ("assistant", _) => {
                self.stream_thinking.clear();
                self.stream_text.clear();
            }
            ("user", _) => self.active_turn = true,
            ("system", "ask") => self.asked = Some(line.clone()),
            ("system", "ask_closed") => self.asked = None,
            ("system", "pending") => {
                let count = parsed["count"].as_u64().unwrap_or(0);
                if count > self.waits.unwrap_or(0) {
                    self.unread.pop_front();
                }
                self.waits = Some(count);
                self.active_turn |= count > 0;
            }
            ("system", "input_error") => self.unread.retain(|line| parsed["line"] != *line),
            ("system", "turn_finished") if self.goes_on() => self.is_stopping = false,
            // It was, until this message is there.
            ("system", "idle") if self.goes_on() => return,
            ("system", "idle" | "turn_finished" | "turn_failed") | ("result", _) => self.end_turn(),
            _ => {}
        }
        if kind == "result" {
            self.tell_pages(&line).await;
        } else {
            self.record(line).await;
        }
    }
}

pub(crate) async fn handle_socket_with_identity(
    socket: WebSocket,
    state: Arc<Shared>,
    ident: crate::rbac::ShareIdentity,
    wanted: attach::Wanted,
) {
    if state.live_manager.is_some() {
        attach::run_live_session(socket, state, ident, wanted).await;
    } else {
        let _claim_guard = ClientClaimGuard(state.clone());
        let _ended = SessionEnded(state.clone());
        bus::run_single_session(socket, state).await;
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
#[path = "session_unplugged_tests.rs"]
mod unplugged_switch_tests;
