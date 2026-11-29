//! Interactive event loop tying crossterm terminal I/O to `Agent`.

use crate::TuiConfig;
use crate::render::draw;
use crate::state::{AppState, StatusInfo, UiAction};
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
use recode_core::{Answer, CancellationToken, ToolCall, ToolOutput, Usage};
use std::io::{self, Stdout};
use tokio::sync::mpsc;

#[derive(Debug, thiserror::Error)]
pub enum TuiError {
    #[error("terminal I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("agent failed: {0}")]
    Agent(#[from] recode_agent::AgentError),
}

enum AgentMsg {
    TextDelta(String),
    ThinkingDelta(String),
    AssistantMessage(recode_core::Message),
    ToolStarted(ToolCall),
    ToolFinished(ToolCall, ToolOutput, u64),
    ModelCompleted(Usage, Option<u64>),
    Bounced(Option<u64>, Option<u64>),
    Notice(String),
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

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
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
            state.on_tool_finished(&call, &output, duration_ms);
        }
        AgentMsg::ModelCompleted(usage, window) => state.on_model_completed(usage, window),
        AgentMsg::Bounced(before, after) => state.on_bounced(before, after),
        AgentMsg::Notice(text) => state.push_notice(&text, false),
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
    for msg in first.into_iter().chain(std::iter::from_fn(|| msg_rx.try_recv().ok())) {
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
    let mut state = AppState::with_themes(
        StatusInfo {
            model: config.model.clone(),
            provider: config.provider.clone(),
            gate_mode: config.gate_mode.clone(),
            take_id,
            context_used: None,
            context_window: None,
            total_input_tokens: 0,
            total_output_tokens: 0,
            running: false,
            show_thinking: config.show_thinking,
        },
        config.startup_notices.clone(),
        config.theme.clone(),
        config.available_themes.clone(),
    );

    guard.terminal.draw(|frame| draw(frame, &state))?;

    let mut term_events = EventStream::new();
    let mut next_action = UiAction::None;

    while !state.should_quit {
        let action = if !matches!(next_action, UiAction::None) {
            std::mem::replace(&mut next_action, UiAction::None)
        } else {
            tokio::select! {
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
            UiAction::Handoff(goal) => {
                state.status.running = true;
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
                state.status.running = true;
                guard.terminal.draw(|frame| draw(frame, &state))?;

                let cancel = CancellationToken::new();
                let (msg_tx, mut msg_rx) = mpsc::unbounded_channel::<AgentMsg>();
                let (choice_tx, mut choice_rx) = mpsc::channel::<ChoiceRequest>(1);
                let (approval_tx, mut approval_rx) = mpsc::channel::<ApprovalRequest>(1);
                let mut active_question: Option<ActiveQuestion> = None;

                let turn_result = {
                    let msg_tx_update = msg_tx.clone();
                    let msg_tx_obs = msg_tx.clone();
                    let fut = agent.turn_observed_with_interactions(
                        &effective_prompt,
                        move |update| {
                            if let Update::Notice(text) = update {
                                let _ = msg_tx_update.send(AgentMsg::Notice(text.to_owned()));
                            }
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
                                let _ = msg_tx_obs
                                    .send(AgentMsg::Bounced(before_tokens, after_tokens));
                            }
                            TurnObservation::UserMessage(_)
                            | TurnObservation::SteeringMessage(_)
                            | TurnObservation::RequestStarted { .. }
                            | TurnObservation::ToolCallDraft { .. } => {}
                        },
                        choice_tx,
                        Some(approval_tx),
                        cancel.clone(),
                    );
                    tokio::pin!(fut);

                    loop {
                        tokio::select! {
                            biased;
                            Some(msg) = msg_rx.recv() => {
                                drain_and_draw_agent_msgs(&mut state, &mut guard, Some(msg), &mut msg_rx)?;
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
                if let Some(queued) = state.finish_turn() {
                    next_action = queued;
                }
                guard.terminal.draw(|frame| draw(frame, &state))?;
            }
        }
    }

    Ok(())
}
