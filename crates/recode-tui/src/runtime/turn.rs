//! What happens while the agent works: a turn, or a handoff to a new conversation.

use super::messages::AgentMsg;
use super::{Ui, current_size, recv_bridge, refresh_riffs};
use crate::runtime::helpers::handle_bridge_envelope;
use crate::state::UiAction;
use crossterm::event::Event;
use recode_agent::{Agent, AgentError, ApprovalRequest, ChoiceRequest};
use recode_core::{Answer, CancellationToken, Question};
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;

const SPINNER_STEP: Duration = Duration::from_millis(100);

enum ActiveQuestion {
    Approval(ApprovalRequest),
    Choice(ChoiceRequest),
}

impl ActiveQuestion {
    fn question(&self) -> &Question {
        match self {
            Self::Approval(request) => &request.question,
            Self::Choice(request) => &request.question,
        }
    }

    fn answer(self, answer: Answer) {
        // Nobody waits for it any more if the turn has ended meanwhile.
        let _ = match self {
            Self::Approval(request) => request.answer(answer),
            Self::Choice(request) => request.answer(answer),
        };
    }
}

/// The turn that runs, as the person can change it.
#[derive(Default)]
struct Turn {
    cancel: CancellationToken,
    question: Option<ActiveQuestion>,
    /// Messages typed while the turn runs, taken by the agent after a step.
    steering: Arc<Mutex<VecDeque<String>>>,
}

impl Turn {
    fn ask(&mut self, ui: &mut Ui, question: ActiveQuestion) -> io::Result<()> {
        if self.question.is_some() {
            question.answer(Answer::Unavailable);
            return Ok(());
        }
        ui.state.open_modal(question.question().clone());
        self.question = Some(question);
        ui.draw()
    }

    fn answer(&mut self, answer: Answer) {
        if let Some(question) = self.question.take() {
            question.answer(answer);
        }
    }

    fn stop(&mut self) {
        self.cancel.cancel();
        self.answer(Answer::Unavailable);
    }

    /// What the person did. Everything else has to wait for the end of the turn.
    fn act(&mut self, ui: &mut Ui, action: UiAction) {
        match action {
            UiAction::Side(input) => {
                if let Some(answer) = ui.side.command(&mut ui.state, &input) {
                    if let Ok(mut queue) = self.steering.lock() {
                        queue.push_back(answer);
                        ui.state
                            .push_notice("Side answer queued for the main conversation.", false);
                    } else {
                        ui.state
                            .push_notice("Side answer could not be queued.", true);
                    }
                }
            }
            UiAction::CancelTurn => self.stop(),
            UiAction::AnswerModal(answer) => self.answer(answer),
            UiAction::Quit => {
                self.stop();
                ui.state.should_quit = true;
            }
            _ => {}
        }
    }

    fn typed(&mut self, ui: &mut Ui, event: Option<Event>) -> io::Result<()> {
        match event {
            Some(Event::Key(key)) => {
                let action = ui.state.handle_key(key);
                self.act(ui, action);
                let typed = ui.state.take_steering();
                if !typed.is_empty()
                    && let Ok(mut queue) = self.steering.lock()
                {
                    queue.extend(typed);
                }
            }
            None => {
                self.act(ui, UiAction::Quit);
                return Ok(());
            }
            Some(event) => return ui.pasted_or_resized(event),
        }
        ui.draw()
    }
}

/// Sends `prompt` and shows the turn. Gives what was asked for while it ran.
pub(super) async fn submit(
    agent: &mut Agent,
    ui: &mut Ui,
    prompt: &str,
) -> io::Result<Option<UiAction>> {
    ui.state.begin_turn();
    ui.draw()?;
    let mut turn = Turn::default();
    ui.capture_side_start(agent, prompt).await;
    let (sender, mut messages) = mpsc::unbounded_channel::<AgentMsg>();
    let done = run_turn(agent, ui, prompt, &mut turn, sender, &mut messages).await?;
    ui.show_messages(None, &mut messages)?;
    if turn.question.is_some() {
        ui.state.modal = None;
        turn.answer(Answer::Unavailable);
    }
    if let Err(error) = done {
        if turn.cancel.is_cancelled() && agent.recover_cancelled_turn() {
            ui.state.push_notice("Turn cancelled.", false);
        } else {
            ui.state.push_notice(&error.to_string(), true);
        }
    }
    refresh_riffs(agent, &mut ui.state).await;
    let undelivered: Vec<String> = turn
        .steering
        .lock()
        .map(|mut queue| queue.drain(..).collect())
        .unwrap_or_default();
    ui.state.return_steering(undelivered);
    let queued = ui.state.finish_turn();
    ui.draw()?;
    Ok(queued)
}

async fn run_turn(
    agent: &mut Agent,
    ui: &mut Ui,
    prompt: &str,
    turn: &mut Turn,
    sender: mpsc::UnboundedSender<AgentMsg>,
    messages: &mut mpsc::UnboundedReceiver<AgentMsg>,
) -> io::Result<Result<(), AgentError>> {
    let (choice_sender, mut choices) = mpsc::channel::<ChoiceRequest>(1);
    let (approval_sender, mut approvals) = mpsc::channel::<ApprovalRequest>(1);
    // The screen takes them for as long as the turn runs.
    let tell = |message: Option<AgentMsg>| {
        if let Some(message) = message {
            let _ = sender.send(message);
        }
    };
    let steering = Arc::clone(&turn.steering);
    let work = agent.turn_observed_with_steering(
        prompt,
        (
            |update| tell(AgentMsg::of_update(update)),
            |observation| tell(AgentMsg::of_observation(observation)),
            |_| {},
        ),
        (choice_sender, Some(approval_sender)),
        move || {
            let mut queue = steering.lock().ok()?;
            queue.pop_front()
        },
        turn.cancel.clone(),
    );
    tokio::pin!(work);
    let mut spinner = tokio::time::interval(SPINNER_STEP);
    spinner.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            () = ui.side.finish(&mut ui.state), if ui.side.running() => ui.draw()?,
            Some(message) = messages.recv() => ui.show_messages(Some(message), messages)?,
            _ = spinner.tick(), if ui.state.status.running => {
                ui.state.tick_spinner();
                ui.draw()?;
            }
            Some(request) = approvals.recv() => turn.ask(ui, ActiveQuestion::Approval(request))?,
            Some(request) = choices.recv() => turn.ask(ui, ActiveQuestion::Choice(request))?,
            Some(envelope) = recv_bridge(&mut ui.bridge) => {
                let size = current_size(&ui.guard);
                let action = handle_bridge_envelope(envelope, &mut ui.state, size);
                turn.act(ui, action);
                ui.draw()?;
            }
            event = ui.input.next() => turn.typed(ui, event)?,
            done = &mut work => return Ok(done),
        }
    }
}

/// Goes on in a new conversation. Gives what was asked for meanwhile.
pub(super) async fn hand_off(
    agent: &mut Agent,
    ui: &mut Ui,
    goal: Option<&str>,
) -> io::Result<Option<UiAction>> {
    ui.state.begin_turn();
    ui.draw()?;
    let done = run_handoff(agent, ui, goal).await?;
    match done {
        Ok(outcome) => {
            ui.state.status.take_id = agent.current_take_id().as_str().to_owned();
            let said = match outcome.take {
                Some(take) => format!("Handed off to new conversation: {}", take.id),
                None => format!(
                    "Handed off to fresh conversation: {}",
                    ui.state.status.take_id
                ),
            };
            ui.state.push_notice(&said, false);
        }
        Err(error) => {
            let said = format!("Handoff error: {error}");
            ui.state.push_notice(&said, true);
        }
    }
    let queued = ui.state.finish_turn();
    ui.draw()?;
    Ok(queued)
}

async fn run_handoff(
    agent: &mut Agent,
    ui: &mut Ui,
    goal: Option<&str>,
) -> io::Result<Result<recode_agent::HandoffOutcome, AgentError>> {
    let cancel = CancellationToken::new();
    let stopped = |why: &str| Ok(Err(AgentError::Stop(why.into())));
    let work = agent.handoff(goal, &cancel);
    tokio::pin!(work);
    loop {
        tokio::select! {
            done = &mut work => return Ok(done),
            event = ui.input.next() => match event {
                Some(Event::Key(key)) => {
                    match ui.state.handle_key(key) {
                        UiAction::CancelTurn => cancel.cancel(),
                        UiAction::Quit => {
                            cancel.cancel();
                            return stopped("cancelled");
                        }
                        _ => {}
                    }
                    ui.draw()?;
                }
                Some(event) => ui.pasted_or_resized(event)?,
                None => {
                    cancel.cancel();
                    ui.state.should_quit = true;
                    return stopped("input closed");
                }
            }
        }
    }
}
