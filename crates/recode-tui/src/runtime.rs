//! Interactive event loop tying crossterm terminal I/O to `Agent`.

use crate::TuiConfig;
use crate::bridge::{BridgeEnvelope, BridgeRequest, BridgeResponse, BridgeServer};
use crate::headless::{
    SnapshotChecklist, SnapshotChecklistItem, apply_tui_action, build_snapshot, cell_in_snapshot,
    find_in_snapshot,
};
use crate::render::draw;
use crate::sanitize::redact_and_sanitize;
use crate::state::{AppState, SandboxCommand, StatusInfo, UiAction, display_path};
use crossterm::cursor::{Hide, Show};
use crossterm::event::{Event, EventStream};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use futures_util::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use recode_agent::{Agent, ApprovalRequest, ChoiceRequest, TurnObservation, Update};
use recode_core::checklist::Checklist;
use recode_core::paths::Dirs;
use recode_core::sandbox::SandboxPreset;
use recode_core::{Answer, CancellationToken, ToolCall, ToolOutput, Usage};
use recode_tools::sandbox::SandboxHandle;
use std::io::{self, Stdout};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;

pub use crate::error::TuiError;

enum AgentMsg {
    TextDelta(String),
    ThinkingDelta(String),
    AssistantMessage(recode_core::Message),
    ToolStarted(ToolCall),
    ToolFinished(ToolCall, ToolOutput, u64),
    ModelCompleted(Usage, Option<u64>),
    Bounced(Option<u64>, Option<u64>),
    Notice(String),
    Meter(String),
    /// A background helper's report: its id, the tool that started it, and its output.
    HelperReport(String, String, ToolOutput),
}

enum ActiveQuestion {
    Approval(ApprovalRequest),
    Choice(ChoiceRequest),
}

impl ActiveQuestion {
    fn question(&self) -> &recode_core::Question {
        match self {
            Self::Approval(req) => &req.question,
            Self::Choice(req) => &req.question,
        }
    }

    fn answer(self, answer: Answer) {
        match self {
            Self::Approval(req) => {
                let _ = req.answer(answer);
            }
            Self::Choice(req) => {
                let _ = req.answer(answer);
            }
        }
    }
}

pub(crate) struct TerminalGuard {
    pub(crate) terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    pub(crate) fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen, Hide) {
            let _ = disable_raw_mode();
            return Err(err);
        }
        let backend = CrosstermBackend::new(stdout);
        match Terminal::new(backend) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(err) => {
                let mut out = io::stdout();
                let _ = execute!(out, Show, LeaveAlternateScreen);
                let _ = disable_raw_mode();
                Err(err)
            }
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(self.terminal.backend_mut(), Show, LeaveAlternateScreen);
        let _ = disable_raw_mode();
    }
}

fn apply_agent_msg(state: &mut AppState, msg: AgentMsg) {
    match msg {
        AgentMsg::TextDelta(delta) => state.on_text_delta(&delta),
        AgentMsg::ThinkingDelta(delta) => state.on_thinking_delta(&delta),
        AgentMsg::AssistantMessage(message) => state.on_assistant_message(&message),
        AgentMsg::ToolStarted(call) => state.on_tool_started(&call),
        AgentMsg::ToolFinished(call, output, duration_ms) => {
            let sync_path = if call.name == "checklist_update" && !output.is_error {
                state
                    .checklist
                    .as_ref()
                    .and_then(|cl| cl.source_path.clone())
            } else {
                None
            };
            state.on_tool_finished(&call, &output, duration_ms);
            if let Some(path) = sync_path
                && let Ok(reloaded) = Checklist::load(&path)
            {
                state.sync_checklist(reloaded);
            }
        }
        AgentMsg::ModelCompleted(usage, window) => state.on_model_completed(usage, window),
        AgentMsg::Bounced(before, after) => state.on_bounced(before, after),
        AgentMsg::Notice(text) => state.push_notice(&text, false),
        AgentMsg::Meter(line) => state.push_meter(&line),
        AgentMsg::HelperReport(id, tool, output) => state.on_helper_report(&id, &tool, &output),
    }
}

async fn recv_bridge(rx: &mut Option<mpsc::Receiver<BridgeEnvelope>>) -> Option<BridgeEnvelope> {
    match rx.as_mut() {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

fn current_size(guard: &TerminalGuard) -> (u16, u16) {
    match guard.terminal.size() {
        Ok(sz) => (sz.width.max(20), sz.height.max(6)),
        Err(_) => (120, 36),
    }
}

fn resolve_checklist_path(workspace_root: &std::path::Path, path: &std::path::Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace_root.join(path)
    }
}

fn handle_bridge_envelope(
    env: BridgeEnvelope,
    state: &mut AppState,
    guard: &TerminalGuard,
) -> UiAction {
    let (w, h) = current_size(guard);
    match env.request {
        BridgeRequest::Snapshot => {
            let snap = build_snapshot(state, w, h);
            let _ = env.reply.send(BridgeResponse::ok(&snap));
            UiAction::None
        }
        BridgeRequest::Find { text } => {
            let hits = find_in_snapshot(state, w, h, &text);
            let _ = env.reply.send(BridgeResponse::ok(&hits));
            UiAction::None
        }
        BridgeRequest::Cell { x, y } => {
            let cell = cell_in_snapshot(state, w, h, x, y);
            let _ = env.reply.send(BridgeResponse::ok(&cell));
            UiAction::None
        }
        BridgeRequest::ChecklistRead => {
            let Some(cl) = &state.checklist else {
                let _ = env.reply.send(BridgeResponse::err(
                    "no checklist is loaded in this TUI session",
                ));
                return UiAction::None;
            };
            let snap_cl = SnapshotChecklist {
                title: cl.title.clone(),
                path: cl.source_path.as_ref().map(|p| p.display().to_string()),
                summary: cl.summary(),
                items: cl
                    .items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| SnapshotChecklistItem {
                        id: item.id.clone(),
                        section: item.section.clone(),
                        title: item.title.clone(),
                        status: item.status,
                        evidence: item.evidence.clone(),
                        selected: i == state.checklist_selected,
                    })
                    .collect(),
            };
            let _ = env.reply.send(BridgeResponse::ok(&snap_cl));
            UiAction::None
        }
        BridgeRequest::ChecklistUpdate {
            id,
            status,
            evidence,
        } => {
            let clean_ev = evidence
                .as_deref()
                .map(redact_and_sanitize)
                .filter(|s| !s.is_empty());
            let Some(cl) = &mut state.checklist else {
                let _ = env.reply.send(BridgeResponse::err(
                    "no checklist is loaded in this TUI session",
                ));
                return UiAction::None;
            };
            match cl.set_status(&id, status, clean_ev) {
                Ok(item) => {
                    if let Some(pos) = cl.items.iter().position(|it| it.id == item.id) {
                        state.checklist_selected = pos;
                    }
                    state.show_checklist = true;
                    if let Err(err) = cl.save() {
                        let _ = env.reply.send(BridgeResponse::err(format!(
                            "failed to save checklist: {err}"
                        )));
                        return UiAction::None;
                    }
                    let payload = serde_json::json!({
                        "item": item,
                        "summary": cl.summary(),
                    });
                    let _ = env.reply.send(BridgeResponse::ok(&payload));
                }
                Err(err) => {
                    let _ = env.reply.send(BridgeResponse::err(err));
                }
            }
            UiAction::None
        }
        BridgeRequest::Act { steps } => {
            let mut actions = Vec::new();
            let mut last_ui_action = UiAction::None;
            for step in steps {
                match apply_tui_action(state, w, h, step) {
                    Ok((mut notes, ui_act)) => {
                        actions.append(&mut notes);
                        if matches!(ui_act, UiAction::SaveChecklist)
                            && let Some(cl) = &state.checklist
                            && cl.source_path.is_some()
                            && let Err(err) = cl.save()
                        {
                            let _ = env.reply.send(BridgeResponse::err(format!(
                                "failed to save checklist: {err}"
                            )));
                            return UiAction::None;
                        }
                        if !matches!(ui_act, UiAction::None | UiAction::SaveChecklist) {
                            last_ui_action = ui_act;
                        }
                    }
                    Err(err) => {
                        let _ = env.reply.send(BridgeResponse::err(err));
                        return UiAction::None;
                    }
                }
            }
            let result = crate::headless::TuiActResult {
                actions,
                snapshot: build_snapshot(state, w, h),
            };
            let _ = env.reply.send(BridgeResponse::ok(&result));
            last_ui_action
        }
    }
}

/// Apply buffered transcript updates before status-bar token updates so Row 0 changes do not
/// interleave mid-token in differential ANSI renders.
fn drain_and_draw_agent_msgs(
    state: &mut AppState,
    guard: &mut TerminalGuard,
    first: Option<AgentMsg>,
    msg_rx: &mut mpsc::UnboundedReceiver<AgentMsg>,
) -> io::Result<()> {
    let mut deferred_status = Vec::new();
    let mut drew_content = false;
    for msg in first
        .into_iter()
        .chain(std::iter::from_fn(|| msg_rx.try_recv().ok()))
    {
        if matches!(msg, AgentMsg::ModelCompleted(_, _)) {
            deferred_status.push(msg);
        } else {
            apply_agent_msg(state, msg);
            drew_content = true;
        }
    }
    if drew_content {
        guard.terminal.draw(|frame| draw(frame, state))?;
    }
    if !deferred_status.is_empty() {
        for msg in deferred_status {
            apply_agent_msg(state, msg);
        }
        guard.terminal.draw(|frame| draw(frame, state))?;
    }
    Ok(())
}

pub async fn run(agent: &mut Agent, mut config: TuiConfig) -> Result<(), TuiError> {
    let mut guard = TerminalGuard::enter()?;
    let take_id = agent.current_take_id().as_str().to_owned();
    let workspace_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut state = AppState::with_themes(
        StatusInfo {
            model: config.model.clone(),
            provider: config.provider.clone(),
            mode: "smart".into(),
            gate_mode: config.gate_mode.clone(),
            take_id,
            context_used: None,
            context_window: None,
            total_input_tokens: 0,
            total_output_tokens: 0,
            running: false,
            show_thinking: config.show_thinking,
            spinner_tick: 0,
            project: Some(display_path(&workspace_root, home.as_deref())),
            booth: config.booth.clone(),
            network: config.network.clone(),
            unplugged: config.unplugged,
        },
        config.startup_notices.clone(),
        config.theme.clone(),
        config.available_themes.clone(),
    );

    state.set_workspace_files(collect_workspace_files(&workspace_root, 200));
    refresh_riffs(agent, &mut state).await;

    if let Some(ref cl_path) = config.checklist_path {
        let resolved = resolve_checklist_path(&workspace_root, cl_path);
        match Checklist::load(&resolved) {
            Ok(cl) => {
                let count = cl.items.len();
                agent.set_checklist_path(Some(resolved.clone()));
                state.set_checklist(Some(cl));
                state.push_notice(
                    &format!(
                        "Loaded QA checklist: {} ({count} items · Ctrl-B or Tab to focus)",
                        resolved.display()
                    ),
                    false,
                );
            }
            Err(err) => {
                state.push_notice(
                    &format!("Could not load checklist {}: {err}", resolved.display()),
                    true,
                );
            }
        }
    }

    let (_bridge_server, mut bridge_rx) = if let Some(ref sock_path) = config.mcp_socket {
        match BridgeServer::bind(sock_path.clone()) {
            Ok((srv, rx)) => {
                state.push_notice(
                    &format!(
                        "MCP TUI bridge listening at {} — attach with: recode mcp serve --attach {}",
                        sock_path.display(),
                        sock_path.display()
                    ),
                    false,
                );
                (Some(srv), Some(rx))
            }
            Err(err) => {
                state.push_notice(&format!("Could not start MCP TUI bridge: {err}"), true);
                (None, None)
            }
        }
    } else {
        (None, None)
    };

    guard.terminal.draw(|frame| draw(frame, &state))?;

    let mut term_events = EventStream::new();
    let mut next_action = UiAction::None;
    let mut active_sandbox: Option<Arc<SandboxHandle>> = None;
    let mut active_sandbox_preset: Option<SandboxPreset> = None;

    while !state.should_quit {
        let action = if !matches!(next_action, UiAction::None) {
            std::mem::replace(&mut next_action, UiAction::None)
        } else {
            tokio::select! {
                Some(env) = recv_bridge(&mut bridge_rx) => {
                    let act = handle_bridge_envelope(env, &mut state, &guard);
                    guard.terminal.draw(|frame| draw(frame, &state))?;
                    act
                }
                maybe_ev = term_events.next() => {
                    match maybe_ev {
                        Some(Ok(Event::Key(key))) => state.handle_key(key),
                        Some(Ok(Event::Resize(_, _))) => {
                            guard.terminal.autoresize()?;
                            UiAction::None
                        }
                        Some(Ok(_)) => UiAction::None,
                        Some(Err(_)) | None => UiAction::Quit,
                    }
                }
            }
        };

        match action {
            UiAction::Quit => break,
            UiAction::None | UiAction::CancelTurn | UiAction::AnswerModal(_) => {
                guard.terminal.draw(|frame| draw(frame, &state))?;
            }
            UiAction::LoadChecklist(path) => {
                let resolved = resolve_checklist_path(&workspace_root, &path);
                match Checklist::load(&resolved) {
                    Ok(cl) => {
                        let count = cl.items.len();
                        agent.set_checklist_path(Some(resolved.clone()));
                        state.set_checklist(Some(cl));
                        state.push_notice(
                            &format!(
                                "Loaded QA checklist {} ({count} items).",
                                resolved.display()
                            ),
                            false,
                        );
                    }
                    Err(err) => {
                        state.push_notice(
                            &format!("Cannot load checklist {}: {err}", resolved.display()),
                            true,
                        );
                    }
                }
                guard.terminal.draw(|frame| draw(frame, &state))?;
            }
            UiAction::SaveChecklist => {
                if let Some(cl) = &state.checklist
                    && cl.source_path.is_some()
                    && let Err(err) = cl.save()
                {
                    state.push_notice(&format!("Failed saving checklist: {err}"), true);
                }
                guard.terminal.draw(|frame| draw(frame, &state))?;
            }
            UiAction::InlineShell(cmd) => {
                let (output, ok) = run_inline_shell(&workspace_root, &cmd).await;
                state.push_shell_output(&cmd, &output, ok);
                guard.terminal.draw(|frame| draw(frame, &state))?;
            }
            UiAction::Rewind => {
                let msg = show_rewind_commits(&workspace_root).await;
                state.push_notice(&msg, false);
                guard.terminal.draw(|frame| draw(frame, &state))?;
            }
            UiAction::Sandbox(sb_cmd) => {
                handle_sandbox_action(
                    &mut state,
                    &mut guard,
                    &mut active_sandbox,
                    &mut active_sandbox_preset,
                    sb_cmd,
                )
                .await?;
            }
            UiAction::Mcp(args) => {
                match agent.mcp_command(&args).await {
                    Ok(text) => state.push_notice(&text, false),
                    Err(err) => state.push_notice(&err.to_string(), true),
                }
                guard.terminal.draw(|frame| draw(frame, &state))?;
            }
            UiAction::Handoff(goal) => {
                state.begin_turn();
                guard.terminal.draw(|frame| draw(frame, &state))?;
                let cancel = CancellationToken::new();
                let outcome = {
                    let fut = agent.handoff(goal.as_deref(), &cancel);
                    tokio::pin!(fut);
                    loop {
                        tokio::select! {
                            res = &mut fut => break res,
                            maybe_ev = term_events.next() => {
                                match maybe_ev {
                                    Some(Ok(Event::Key(key))) => {
                                        match state.handle_key(key) {
                                            UiAction::CancelTurn => cancel.cancel(),
                                            UiAction::Quit => {
                                                cancel.cancel();
                                                break Err(recode_agent::AgentError::Stop("cancelled".into()));
                                            }
                                            _ => {}
                                        }
                                        guard.terminal.draw(|frame| draw(frame, &state))?;
                                    }
                                    Some(Ok(Event::Resize(_, _))) => {
                                        guard.terminal.autoresize()?;
                                        guard.terminal.draw(|frame| draw(frame, &state))?;
                                    }
                                    Some(Err(_)) | None => {
                                        cancel.cancel();
                                        state.should_quit = true;
                                        break Err(recode_agent::AgentError::Stop("input closed".into()));
                                    }
                                    Some(Ok(_)) => {}
                                }
                            }
                        }
                    }
                };
                match outcome {
                    Ok(res) => {
                        state.status.take_id = agent.current_take_id().as_str().to_owned();
                        if let Some(take) = res.take {
                            state.push_notice(
                                &format!("Handed off to new conversation: {}", take.id),
                                false,
                            );
                        } else {
                            state.push_notice(
                                &format!(
                                    "Handed off to fresh conversation: {}",
                                    state.status.take_id
                                ),
                                false,
                            );
                        }
                    }
                    Err(err) => {
                        state.push_notice(&format!("Handoff error: {err}"), true);
                    }
                }
                if let Some(queued) = state.finish_turn() {
                    next_action = queued;
                }
                guard.terminal.draw(|frame| draw(frame, &state))?;
            }
            UiAction::SubmitPrompt(prompt) => {
                let effective_prompt = if let Some(ctx) = config.initial_context.take() {
                    format!("{prompt}\n\n{ctx}")
                } else {
                    prompt
                };
                state.begin_turn();
                guard.terminal.draw(|frame| draw(frame, &state))?;

                let cancel = CancellationToken::new();
                let (msg_tx, mut msg_rx) = mpsc::unbounded_channel::<AgentMsg>();
                let (choice_tx, mut choice_rx) = mpsc::channel::<ChoiceRequest>(1);
                let (approval_tx, mut approval_rx) = mpsc::channel::<ApprovalRequest>(1);
                let mut active_question: Option<ActiveQuestion> = None;
                // Messages typed while the turn runs, taken by the agent after a step.
                let steering: Arc<std::sync::Mutex<std::collections::VecDeque<String>>> =
                    Arc::default();

                let turn_result = {
                    let msg_tx_update = msg_tx.clone();
                    let msg_tx_obs = msg_tx.clone();
                    let steering_for_turn = Arc::clone(&steering);
                    let fut = agent.turn_observed_with_steering(
                        &effective_prompt,
                        (
                            move |update| match update {
                                Update::Notice(text) => {
                                    let _ = msg_tx_update.send(AgentMsg::Notice(text.to_owned()));
                                }
                                Update::Meter(line) => {
                                    let _ = msg_tx_update.send(AgentMsg::Meter(line.to_owned()));
                                }
                                Update::HelperReport { id, tool, output } => {
                                    let _ = msg_tx_update.send(AgentMsg::HelperReport(
                                        id.to_owned(),
                                        tool.to_owned(),
                                        output.clone(),
                                    ));
                                }
                                _ => {}
                            },
                            move |obs| match obs {
                            TurnObservation::TextDelta(d) => {
                                let _ = msg_tx_obs.send(AgentMsg::TextDelta(d.to_owned()));
                            }
                            TurnObservation::ThinkingDelta(d) => {
                                let _ = msg_tx_obs.send(AgentMsg::ThinkingDelta(d.to_owned()));
                            }
                            TurnObservation::AssistantMessage(m) => {
                                let _ = msg_tx_obs.send(AgentMsg::AssistantMessage(m.clone()));
                            }
                            TurnObservation::ToolStarted { call, .. } => {
                                let _ = msg_tx_obs.send(AgentMsg::ToolStarted(call.clone()));
                            }
                            TurnObservation::ToolFinished {
                                call,
                                output,
                                duration_ms,
                            } => {
                                let _ = msg_tx_obs.send(AgentMsg::ToolFinished(
                                    call.clone(),
                                    output.clone(),
                                    duration_ms,
                                ));
                            }
                            TurnObservation::ModelCompleted {
                                usage,
                                context_window,
                                ..
                            } => {
                                let _ = msg_tx_obs
                                    .send(AgentMsg::ModelCompleted(usage, context_window));
                            }
                            TurnObservation::Bounced {
                                before_tokens,
                                after_tokens,
                            } => {
                                let _ =
                                    msg_tx_obs.send(AgentMsg::Bounced(before_tokens, after_tokens));
                            }
                            TurnObservation::UserMessage(_)
                            // Shown when it was typed.
                            | TurnObservation::SteeringMessage(_)
                            // Shown from Update::HelperReport.
                            | TurnObservation::HelperReport(_)
                            | TurnObservation::RequestStarted { .. }
                            | TurnObservation::ToolCallDraft { .. } => {}
                        },
                            |_| {},
                        ),
                        (choice_tx, Some(approval_tx)),
                        move || {
                            steering_for_turn
                                .lock()
                                .ok()
                                .and_then(|mut queue| queue.pop_front())
                        },
                        cancel.clone(),
                    );
                    tokio::pin!(fut);
                    let mut spinner_tick =
                        tokio::time::interval(std::time::Duration::from_millis(100));
                    spinner_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

                    loop {
                        tokio::select! {
                            biased;
                            Some(msg) = msg_rx.recv() => {
                                drain_and_draw_agent_msgs(&mut state, &mut guard, Some(msg), &mut msg_rx)?;
                            }
                            _ = spinner_tick.tick(), if state.status.running => {
                                state.tick_spinner();
                                guard.terminal.draw(|frame| draw(frame, &state))?;
                            }
                            Some(req) = approval_rx.recv() => {
                                if active_question.is_none() {
                                    state.open_modal(req.question.clone());
                                    active_question = Some(ActiveQuestion::Approval(req));
                                    guard.terminal.draw(|frame| draw(frame, &state))?;
                                } else {
                                    let _ = req.answer(Answer::Unavailable);
                                }
                            }
                            Some(req) = choice_rx.recv() => {
                                if active_question.is_none() {
                                    state.open_modal(req.question.clone());
                                    active_question = Some(ActiveQuestion::Choice(req));
                                    guard.terminal.draw(|frame| draw(frame, &state))?;
                                } else {
                                    let _ = req.answer(Answer::Unavailable);
                                }
                            }
                            Some(env) = recv_bridge(&mut bridge_rx) => {
                                let act = handle_bridge_envelope(env, &mut state, &guard);
                                match act {
                                    UiAction::CancelTurn => {
                                        cancel.cancel();
                                        if let Some(q) = active_question.take() {
                                            q.answer(Answer::Unavailable);
                                        }
                                    }
                                    UiAction::AnswerModal(ans) => {
                                        if let Some(q) = active_question.take() {
                                            let _ = q.question();
                                            q.answer(ans);
                                        }
                                    }
                                    UiAction::Quit => {
                                        cancel.cancel();
                                        state.should_quit = true;
                                        if let Some(q) = active_question.take() {
                                            q.answer(Answer::Unavailable);
                                        }
                                    }
                                    _ => {}
                                }
                                guard.terminal.draw(|frame| draw(frame, &state))?;
                            }
                            maybe_ev = term_events.next() => {
                                match maybe_ev {
                                    Some(Ok(Event::Key(key))) => {
                                        match state.handle_key(key) {
                                            UiAction::CancelTurn => {
                                                cancel.cancel();
                                                if let Some(q) = active_question.take() {
                                                    q.answer(Answer::Unavailable);
                                                }
                                            }
                                            UiAction::AnswerModal(ans) => {
                                                if let Some(q) = active_question.take() {
                                                    let _ = q.question();
                                                    q.answer(ans);
                                                }
                                            }
                                            UiAction::Quit => {
                                                cancel.cancel();
                                                if let Some(q) = active_question.take() {
                                                    q.answer(Answer::Unavailable);
                                                }
                                            }
                                            _ => {}
                                        }
                                        let typed = state.take_steering();
                                        if !typed.is_empty()
                                            && let Ok(mut queue) = steering.lock()
                                        {
                                            queue.extend(typed);
                                        }
                                        guard.terminal.draw(|frame| draw(frame, &state))?;
                                    }
                                    Some(Ok(Event::Resize(_, _))) => {
                                        guard.terminal.autoresize()?;
                                        guard.terminal.draw(|frame| draw(frame, &state))?;
                                    }
                                    Some(Err(_)) | None => {
                                        cancel.cancel();
                                        state.should_quit = true;
                                        if let Some(q) = active_question.take() {
                                            q.answer(Answer::Unavailable);
                                        }
                                    }
                                    Some(Ok(_)) => {}
                                }
                            }
                            res = &mut fut => break res,
                        }
                    }
                };

                drain_and_draw_agent_msgs(&mut state, &mut guard, None, &mut msg_rx)?;
                if let Some(q) = active_question.take() {
                    state.modal = None;
                    q.answer(Answer::Unavailable);
                }
                if let Err(err) = turn_result {
                    if cancel.is_cancelled() && agent.recover_cancelled_turn() {
                        state.push_notice("Turn cancelled.", false);
                    } else {
                        state.push_notice(&err.to_string(), true);
                    }
                }
                refresh_riffs(agent, &mut state).await;
                let undelivered: Vec<String> = steering
                    .lock()
                    .map(|mut queue| queue.drain(..).collect())
                    .unwrap_or_default();
                state.return_steering(undelivered);
                if let Some(queued) = state.finish_turn() {
                    next_action = queued;
                }
                guard.terminal.draw(|frame| draw(frame, &state))?;
            }
        }
    }

    if let Some(sb) = active_sandbox.take() {
        let _ = tokio::task::spawn_blocking(move || sb.stop()).await;
    }

    Ok(())
}

/// Asks the agent which riffs can be run by name, for /help, Tab and telling a riff from a typo.
async fn refresh_riffs(agent: &Agent, state: &mut AppState) {
    match agent.runnable_riffs().await {
        Ok(riffs) => state.set_riffs(
            riffs
                .into_iter()
                .map(|riff| (riff.name, riff.description, riff.from_project))
                .collect(),
        ),
        Err(err) => state.push_notice(&format!("Cannot list riffs: {err}"), true),
    }
}

async fn handle_sandbox_action(
    state: &mut AppState,
    guard: &mut TerminalGuard,
    active_sandbox: &mut Option<Arc<SandboxHandle>>,
    active_preset: &mut Option<SandboxPreset>,
    cmd: SandboxCommand,
) -> io::Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match cmd {
        SandboxCommand::Status => {
            if let Some(sb) = active_sandbox.as_ref().filter(|s| s.info().running) {
                let info = sb.info();
                state.push_notice(
                    &format!(
                        "Sandbox running: {} ({:?}, net={}, {} project files copied to /work). Use /sb <cmd> or /sandbox stop.",
                        info.preset_name, info.distro, info.network, info.staged_files
                    ),
                    false,
                );
            } else {
                let (_, hint) = recode_tools::sandbox::node_runtime_status();
                state.push_notice(
                    &format!(
                        "Sandbox is off. Start with `/sandbox start` (presets: quick, full, minimal) or `/sb <cmd>`. {hint}"
                    ),
                    false,
                );
            }
            guard.terminal.draw(|frame| draw(frame, state))?;
        }
        SandboxCommand::Stop => {
            if let Some(sb) = active_sandbox.take() {
                let _ = tokio::task::spawn_blocking(move || sb.stop()).await;
                state.push_notice("Sandbox stopped.", false);
            } else {
                state.push_notice("Sandbox is already off.", false);
            }
            *active_preset = None;
            guard.terminal.draw(|frame| draw(frame, state))?;
        }
        SandboxCommand::Start { preset, network } => {
            start_or_reset_sandbox(
                state,
                guard,
                active_sandbox,
                active_preset,
                &cwd,
                preset,
                Some(network),
            )
            .await?;
        }
        SandboxCommand::Reset => {
            let preset_id = active_preset.as_ref().map(|p| p.id.clone());
            let net = active_preset.as_ref().map(|p| p.network);
            start_or_reset_sandbox(
                state,
                guard,
                active_sandbox,
                active_preset,
                &cwd,
                preset_id,
                net,
            )
            .await?;
        }
        SandboxCommand::Run(line) => {
            if active_sandbox.as_ref().is_none_or(|s| !s.info().running) {
                let started = start_or_reset_sandbox(
                    state,
                    guard,
                    active_sandbox,
                    active_preset,
                    &cwd,
                    None,
                    Some(false),
                )
                .await?;
                if !started {
                    return Ok(());
                }
            }
            let Some(sb) = active_sandbox.clone() else {
                return Ok(());
            };
            state.push_notice(&format!("sandbox$ {line}"), false);
            guard.terminal.draw(|frame| draw(frame, state))?;
            let res =
                tokio::task::spawn_blocking(move || sb.exec(&line, Some("/work"), 60_000)).await;
            match res {
                Ok(Ok(out)) => {
                    if !out.stdout.trim().is_empty() {
                        state.push_notice(out.stdout.trim_end(), false);
                    }
                    if !out.stderr.trim().is_empty() {
                        state.push_notice(out.stderr.trim_end(), out.exit_code != 0);
                    }
                    if out.exit_code != 0 {
                        state.push_notice(&format!("Sandbox exit code: {}", out.exit_code), true);
                    }
                }
                Ok(Err(err)) => state.push_notice(&format!("Sandbox error: {err}"), true),
                Err(_) => state.push_notice("Sandbox task interrupted.", true),
            }
            guard.terminal.draw(|frame| draw(frame, state))?;
        }
    }
    Ok(())
}

async fn start_or_reset_sandbox(
    state: &mut AppState,
    guard: &mut TerminalGuard,
    active_sandbox: &mut Option<Arc<SandboxHandle>>,
    active_preset: &mut Option<SandboxPreset>,
    cwd: &std::path::Path,
    preset_id: Option<String>,
    network: Option<bool>,
) -> io::Result<bool> {
    if let Some(old) = active_sandbox.take() {
        let _ = tokio::task::spawn_blocking(move || old.stop()).await;
    }
    state.push_notice(
        "Starting Instant Sandbox (staging clean workspace copy)...",
        false,
    );
    guard.terminal.draw(|frame| draw(frame, state))?;

    let root = cwd.to_path_buf();
    let res = tokio::task::spawn_blocking(
        move || -> Result<(Arc<SandboxHandle>, SandboxPreset, Option<String>), String> {
            let (mut preset, held_back) = if let Ok(dirs) = Dirs::from_env() {
                // A project preset's network and setup commands apply only once trusted.
                let set = recode_mcp::trust::sandboxes(&dirs, &root);
                let held_back = set
                    .held_back(preset_id.as_deref())
                    .map(|held| held.notice.clone());
                (set.resolve(preset_id.as_deref()), held_back)
            } else {
                let preset = recode_core::sandbox::builtin_sandboxes()
                    .into_iter()
                    .find(|p| Some(p.id.as_str()) == preset_id.as_deref())
                    .unwrap_or_else(SandboxPreset::builtin_default);
                (preset, None)
            };
            if let Some(net) = network {
                preset.network = net;
            }
            let handle = SandboxHandle::start(&root, &preset)?;
            Ok((Arc::new(handle), preset, held_back))
        },
    )
    .await;

    match res {
        Ok(Ok((handle, preset, held_back))) => {
            let info = handle.info();
            *active_sandbox = Some(handle);
            *active_preset = Some(preset);
            if let Some(held_back) = held_back {
                state.push_notice(&held_back, true);
            }
            state.push_notice(
                &format!(
                    "Sandbox ready: {} ({}ms, {} files at /work). Run commands with `/sb <cmd>`.",
                    info.preset_name, info.boot_ms, info.staged_files
                ),
                false,
            );
            guard.terminal.draw(|frame| draw(frame, state))?;
            Ok(true)
        }
        Ok(Err(err)) => {
            state.push_notice(&format!("Sandbox unavailable: {err}"), true);
            guard.terminal.draw(|frame| draw(frame, state))?;
            Ok(false)
        }
        Err(_) => {
            state.push_notice("Sandbox startup interrupted.", true);
            guard.terminal.draw(|frame| draw(frame, state))?;
            Ok(false)
        }
    }
}

fn collect_workspace_files(root: &std::path::Path, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<_> = entries.flatten().collect();
        children.sort_by_key(|e| e.file_name());
        for entry in children {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if matches!(
                name_str.as_ref(),
                ".git" | "target" | "node_modules" | ".next" | "dist"
            ) {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                out.push(rel.to_string_lossy().replace('\\', "/"));
                if out.len() >= limit {
                    out.sort();
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

async fn run_inline_shell(root: &std::path::Path, cmd: &str) -> (String, bool) {
    let fut = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(root)
        .output();
    match tokio::time::timeout(std::time::Duration::from_secs(15), fut).await {
        Ok(Ok(output)) => {
            let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.trim().is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&stderr);
            }
            if combined.len() > 6000 {
                combined.truncate(6000);
                combined.push_str("\n...[truncated]");
            }
            (combined, output.status.success())
        }
        Ok(Err(err)) => (format!("failed to run `{cmd}`: {err}"), false),
        Err(_) => (format!("command timed out after 15s: `{cmd}`"), false),
    }
}

async fn show_rewind_commits(root: &std::path::Path) -> String {
    match tokio::process::Command::new("git")
        .args(["log", "-n", "5", "--oneline"])
        .current_dir(root)
        .output()
        .await
    {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if text.is_empty() {
                "No git commits found yet to rewind to.".to_owned()
            } else {
                format!(
                    "Recent commits (create a safe rewind branch with `!git checkout -b rewind-<sha> <sha>`):\n{text}"
                )
            }
        }
        _ => "Git history unavailable in this directory.".to_owned(),
    }
}
