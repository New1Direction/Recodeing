//! One ACP session: a Recodeing agent and the turns the client asks it to run.

use crate::commands;
use crate::mapping::{self, ToolCalls};
use crate::permission;
use crate::prompt::{PromptError, prompt_text};
use agent_client_protocol::v1::schema::{
    ContentBlock, PromptResponse, RequestPermissionRequest, SessionId, SessionNotification,
    SessionUpdate, StopReason, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Client, Error, ErrorCode};
use recode_agent::{Agent, ApprovalRequest, ChoiceRequest, TurnObservation, Update};
use recode_core::CancellationToken;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

/// A JSON-RPC error that carries Recodeing's error code in its data.
pub(crate) fn rpc_error(kind: ErrorCode, code: &str, message: impl Into<String>) -> Error {
    Error::new(kind, message).data(json!({ "code": code }))
}

/// One prompt waiting for the session's agent.
pub(crate) struct PromptJob {
    pub blocks: Vec<ContentBlock>,
    pub responder: Responder<PromptResponse>,
    pub cancel: CancellationToken,
}

/// The cancel token of the turn a session is running, shared by the connection's handlers and
/// the session's worker.
#[derive(Default)]
pub(crate) struct Running(Mutex<Option<CancellationToken>>);

impl Running {
    fn finish(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// What the connection's handlers hold for a session: where prompts go, and the running
/// turn's cancel token. The worker holds no sender, so dropping the handle ends it.
pub(crate) struct SessionHandle {
    jobs: mpsc::UnboundedSender<PromptJob>,
    running: Arc<Running>,
}

impl SessionHandle {
    pub(crate) fn new(jobs: mpsc::UnboundedSender<PromptJob>, running: Arc<Running>) -> Self {
        Self { jobs, running }
    }

    /// Queue a prompt. A session runs one prompt at a time; a second one while a turn runs is
    /// refused rather than queued, because the protocol has no way to show it waiting.
    pub(crate) fn submit(
        &self,
        blocks: Vec<ContentBlock>,
        responder: Responder<PromptResponse>,
    ) -> Result<(), Error> {
        let mut running = self
            .running
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if running.is_some() {
            return responder.respond_with_error(rpc_error(
                ErrorCode::INVALID_REQUEST,
                "prompt_running",
                "a prompt is already running in this session; wait for it or cancel it",
            ));
        }
        let cancel = CancellationToken::new();
        *running = Some(cancel.clone());
        let job = PromptJob {
            blocks,
            responder,
            cancel,
        };
        if let Err(mpsc::error::SendError(job)) = self.jobs.send(job) {
            *running = None;
            return job.responder.respond_with_error(rpc_error(
                ErrorCode::INTERNAL_ERROR,
                "session_closed",
                "this session has stopped; start a new session",
            ));
        }
        Ok(())
    }

    pub(crate) fn is_running(&self) -> bool {
        let running = self.running.0.lock();
        running.unwrap_or_else(PoisonError::into_inner).is_some()
    }

    /// Cancel the running turn, if there is one.
    pub(crate) fn cancel(&self) {
        if let Some(cancel) = &*self
            .running
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            cancel.cancel();
        }
    }
}

/// A session that takes prompts.
pub(crate) struct Session {
    pub agent: Agent,
    pub root: PathBuf,
    pub id: SessionId,
    pub connection: ConnectionTo<Client>,
    /// Kept across turns: a `patch` previewed in one turn may be applied in the next.
    pub calls: ToolCalls,
}

/// Run the session's prompts, one at a time, until the connection drops its handle.
pub(crate) async fn run(
    session: Session,
    running: Arc<Running>,
    mut jobs: mpsc::UnboundedReceiver<PromptJob>,
) {
    let Session {
        mut agent,
        root,
        id,
        connection,
        calls,
    } = session;
    let calls = Arc::new(Mutex::new(calls));
    while let Some(job) = jobs.recv().await {
        let PromptJob {
            blocks,
            responder,
            cancel,
        } = job;
        let place = Place {
            root: &root,
            id: &id,
            connection: &connection,
            calls: &calls,
        };
        let outcome = match commands::asked(&blocks) {
            Some(command) => {
                let answer = commands::run(agent.recovery(), command).await;
                // When nobody is listening any more, the response below says so.
                let _ = connection.send_notification(SessionNotification::new(id.clone(), answer));
                // All of the files moved or none did, and the answer says which.
                Ok(if cancel.is_cancelled() {
                    StopReason::Cancelled
                } else {
                    StopReason::EndTurn
                })
            }
            None => turn(&mut agent, place, &blocks, cancel).await,
        };
        running.finish();
        let sent = match outcome {
            Ok(stop) => responder.respond(PromptResponse::new(stop)),
            Err(error) => responder.respond_with_error(error),
        };
        if sent.is_err() {
            eprintln!("[acp: the answer to a prompt could not be sent; the connection is closing]");
        }
    }
}

/// Where a turn's updates go and what the session knows about its tool calls.
#[derive(Clone, Copy)]
struct Place<'a> {
    root: &'a Path,
    id: &'a SessionId,
    connection: &'a ConnectionTo<Client>,
    calls: &'a Arc<Mutex<ToolCalls>>,
}

async fn turn(
    agent: &mut Agent,
    place: Place<'_>,
    blocks: &[ContentBlock],
    cancel: CancellationToken,
) -> Result<StopReason, Error> {
    let Place {
        root,
        id,
        connection,
        calls,
    } = place;
    let text = prompt_text(blocks, root).map_err(|error| {
        let code = match error {
            PromptError::Empty => "prompt_empty",
            PromptError::Unsupported(_) => "prompt_unsupported",
        };
        rpc_error(ErrorCode::INVALID_PARAMS, code, error.to_string())
    })?;
    let notify = {
        let connection = connection.clone();
        let id = id.clone();
        let cancel = cancel.clone();
        move |update| {
            let notification = SessionNotification::new(id.clone(), update);
            if connection.send_notification(notification).is_err() {
                // Nobody is listening any more; stop the turn rather than run unseen.
                cancel.cancel();
            }
        }
    };
    // The choice tool is off in ACP sessions; the receiver is dropped so a stray request is
    // answered as unavailable at once.
    let (choices, _) = mpsc::channel::<ChoiceRequest>(1);
    let (approvals, mut approval_requests) = mpsc::channel::<ApprovalRequest>(1);
    let mut permissions = JoinSet::new();
    let active_exec_call: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let mut last_stream_seq = 0u64;
    let stream_file = resolve_acp_live_stream_file(root);
    let mut progress_tick = tokio::time::interval(std::time::Duration::from_millis(260));
    progress_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let result = {
        let observe = {
            let calls = calls.clone();
            let notify = notify.clone();
            let active_exec = active_exec_call.clone();
            move |observation: TurnObservation<'_>| {
                match &observation {
                    TurnObservation::ToolStarted { call, .. } if call.name == "execute_command" => {
                        *active_exec.lock().unwrap_or_else(PoisonError::into_inner) =
                            Some(call.id.clone());
                    }
                    TurnObservation::ToolFinished { .. } => {
                        *active_exec.lock().unwrap_or_else(PoisonError::into_inner) = None;
                    }
                    _ => {}
                }
                let updates = calls
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .updates(&observation, root);
                updates.into_iter().for_each(&notify);
            }
        };
        let running = agent.turn_observed_with_interactions(
            &text,
            report_notice,
            observe,
            choices,
            Some(approvals),
            cancel.clone(),
        );
        tokio::pin!(running);
        loop {
            tokio::select! {
                result = &mut running => break result,
                Some(request) = approval_requests.recv() => {
                    ask_permission(request, id, connection, calls, &notify, &mut permissions);
                }
                _ = progress_tick.tick() => {
                    let cur_id = active_exec_call.lock().unwrap_or_else(PoisonError::into_inner).clone();
                    if let (Some(call_id), Some(sf)) = (cur_id, stream_file.as_deref())
                        && let Some(tail) = read_live_stream_tail(sf, &mut last_stream_seq)
                    {
                        let fields = ToolCallUpdateFields::new()
                            .status(ToolCallStatus::InProgress)
                            .content(vec![tail.into()]);
                        notify(SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(call_id, fields)));
                    }
                }
            }
        }
    };
    // A permission request still open belongs to a turn that is over; its answer can no longer
    // allow anything.
    permissions.abort_all();
    let cancelled = cancel.is_cancelled();
    if cancelled {
        agent.recover_cancelled_turn();
    }
    mapping::stop_reason(&result, cancelled, agent.model_stop())
        .map_err(|failure| rpc_error(ErrorCode::INTERNAL_ERROR, failure.code, failure.message))
}

/// Notices have no ACP counterpart in slice 1. They go to stderr, which editors keep in their
/// agent logs, rather than being dropped.
fn report_notice(update: Update<'_>) {
    if let Update::Notice(text) = update {
        let flat: String = text.chars().filter(|ch| !ch.is_control()).collect();
        eprintln!("[acp notice] {flat}");
    }
}

fn resolve_acp_live_stream_file(root: &Path) -> Option<PathBuf> {
    let base = if let Some(custom) = std::env::var_os("RECODE_LIVE_STREAM_DIR") {
        PathBuf::from(custom)
    } else {
        recode_core::paths::Dirs::from_env()
            .ok()
            .map(|d| d.data.join("live-tool-stream"))?
    };
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in canonical.to_string_lossy().as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    Some(base.join(format!("{hash:016x}.json")))
}

fn read_live_stream_tail(path: &Path, last_seq: &mut u64) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let val: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if val.get("running").and_then(serde_json::Value::as_bool) != Some(true) {
        return None;
    }
    let lines = val.get("lines")?.as_array()?;
    let mut max_seq = *last_seq;
    let mut tail = Vec::new();
    for item in lines {
        let seq = item
            .get("seq")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        if seq > max_seq {
            max_seq = seq;
        }
        if let Some(t) = item.get("text").and_then(serde_json::Value::as_str) {
            tail.push(t);
        }
    }
    if max_seq <= *last_seq || tail.is_empty() {
        return None;
    }
    *last_seq = max_seq;
    let start = tail.len().saturating_sub(15);
    Some(tail[start..].join("\n"))
}

fn ask_permission(
    request: ApprovalRequest,
    id: &SessionId,
    connection: &ConnectionTo<Client>,
    calls: &Mutex<ToolCalls>,
    notify: &impl Fn(agent_client_protocol::v1::schema::SessionUpdate),
    permissions: &mut JoinSet<()>,
) {
    let announcement = calls
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .announce(&request.call_id, &request.tool);
    if let Some(update) = announcement {
        notify(update);
    }
    // The call keeps its own title; the gate's question and its reasons are the content the
    // person reads before answering.
    let question = match &request.question.detail {
        Some(detail) => format!("{}\n\n{detail}", request.question.title),
        None => request.question.title.clone(),
    };
    let fields = ToolCallUpdateFields::new()
        .status(ToolCallStatus::Pending)
        .content(vec![question.into()]);
    let permission = RequestPermissionRequest::new(
        id.clone(),
        ToolCallUpdate::new(request.call_id.clone(), fields),
        permission::permission_options(&request.question),
    );
    // Sent here, in order after the updates above; only the wait for the answer runs apart.
    let reply = connection.send_request(permission);
    permissions.spawn(async move {
        let answer = permission::permission_answer(reply.block_task().await);
        // An error means the turn stopped waiting; that call did not run.
        let _ = request.answer(answer);
    });
}
