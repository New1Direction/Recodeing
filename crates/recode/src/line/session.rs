//! The turns of a session: one for each message, with what arrives in between and meanwhile.

use super::emitter::Emitter;
use super::input::parse_command;
use super::live::{
    PendingQuestion, QuestionRequest, close_question, handle_live, offer_question,
    parse_handoff_command,
};
use super::meter::Meter;
use super::reports::Reports;
use crate::live_input::{LiveEvent, LiveInput};
use crate::permissions::UnaskedRefusals;
use recode_agent::{Agent, AgentError, ApprovalRequest, ChoiceRequest};
use recode_core::{
    AgentCommand, AgentEvent, Answer, Block, CancellationToken, Delivery, Gain, NoticeLevel, RunId,
    StopReason,
};
use recode_tape::redact::redact_string;
use std::cell::RefCell;
use std::collections::VecDeque;
use tokio::sync::mpsc;

/// What holds for all turns.
pub(super) struct Session<'a> {
    pub(super) emitter: RefCell<Emitter>,
    /// The messages that wait for their turn.
    pub(super) waiting: RefCell<VecDeque<(Vec<Block>, Delivery)>>,
    pub(super) cancel: CancellationToken,
    pub(super) meter: Meter<'a>,
    pub(super) unasked: Option<&'a UnaskedRefusals>,
    pub(super) model: Option<&'a str>,
    /// The project folder, redacted.
    pub(super) cwd: String,
    /// Whether messages can arrive while it runs.
    pub(super) is_live: bool,
}

/// What arrives beside the turns, and what it has asked for.
pub(super) struct Live {
    /// `None` once it is closed, or if there never was one.
    input: Option<LiveInput>,
    question: Option<PendingQuestion>,
    questions_asked: u64,
    shutdown_after_turn: bool,
    is_idle: bool,
    pause: tokio::sync::watch::Sender<bool>,
    /// Ends the turn that runs, and not the session.
    stop: Option<CancellationToken>,
}

/// The questions of the model and of the gate, on their way from the turn.
struct Asks {
    choices: (mpsc::Sender<ChoiceRequest>, mpsc::Receiver<ChoiceRequest>),
    approvals: (
        mpsc::Sender<ApprovalRequest>,
        mpsc::Receiver<ApprovalRequest>,
    ),
}

impl Live {
    pub(super) fn new(input: Option<LiveInput>) -> Live {
        let (pause, _) = tokio::sync::watch::channel(false);
        Live {
            input,
            question: None,
            questions_asked: 0,
            shutdown_after_turn: false,
            is_idle: false,
            pause,
            stop: None,
        }
    }

    /// The next thing that arrives. Never ready when nothing can.
    async fn next(&mut self) -> Option<LiveEvent> {
        match &mut self.input {
            Some(input) => input.next().await,
            None => std::future::pending().await,
        }
    }
}

/// Whether what arrived is `command`.
fn asks_for(event: Option<&LiveEvent>, command: AgentCommand) -> bool {
    let Some(LiveEvent::Line { number, bytes }) = event else {
        return false;
    };
    parse_command(bytes, *number).is_ok_and(|asked| asked == Some(command))
}

impl Session<'_> {
    fn say(&self, event: AgentEvent) {
        self.emitter.borrow_mut().event(event);
    }

    fn say_waiting(&self) {
        let count = u32::try_from(self.waiting.borrow().len()).unwrap_or(u32::MAX);
        self.say(AgentEvent::Pending { count });
    }

    /// Runs a turn for each message until there is none left or something ends the session. Gives the last run, and how
    /// it ended.
    pub(super) async fn turns(
        &self,
        agent: &mut Agent,
        live: &mut Live,
    ) -> (RunId, Result<(), AgentError>) {
        agent.set_pause_receiver(live.pause.subscribe());
        agent.goes_on_after_a_stop(self.cancel.clone());
        let mut asks = Asks {
            choices: mpsc::channel(1),
            approvals: mpsc::channel(1),
        };
        let mut run = RunId::new();
        while !self.cancel.is_cancelled() {
            let next = self.waiting.borrow_mut().pop_front();
            let Some((prompt, delivery)) = next else {
                if live.input.is_none() {
                    break;
                }
                self.wait_for_input(agent, live).await;
                continue;
            };
            live.is_idle = false;
            if self.is_live {
                self.say_waiting();
                if let Some(goal) = parse_handoff_command(&prompt) {
                    self.hand_off(agent, goal.as_deref()).await;
                    if live.shutdown_after_turn {
                        break;
                    }
                    continue;
                }
            }
            run = RunId::new();
            live.pause.send_replace(false);
            self.say(AgentEvent::TurnStarted { run: run.clone() });
            let done = self
                .turn(agent, (prompt, delivery), &run, live, &mut asks)
                .await;
            live.pause.send_replace(false);
            if done.is_err() || self.cancel.is_cancelled() {
                self.drop_waiting();
                return (run, done);
            }
            self.say(AgentEvent::TurnFinished {
                run: run.clone(),
                stop: if agent.was_stopped() {
                    StopReason::Cancelled
                } else {
                    StopReason::EndTurn
                },
            });
            if live.shutdown_after_turn {
                break;
            }
        }
        (run, Ok(()))
    }

    async fn wait_for_input(&self, agent: &mut Agent, live: &mut Live) {
        if !live.is_idle {
            self.say(AgentEvent::Idle);
            live.is_idle = true;
        }
        tokio::select! {
            event = live.next() => {
                if asks_for(event.as_ref(), AgentCommand::RereadMemory) {
                    return agent.reread_memory();
                }
                self.arrived(event, live, false)
            }
            _ = self.cancel.cancelled() => {}
        }
    }

    fn arrived(&self, event: Option<LiveEvent>, live: &mut Live, is_running: bool) {
        if asks_for(event.as_ref(), AgentCommand::StopTurn) {
            return self.stop_turn(live);
        }
        let stays_open = handle_live(
            event,
            &mut self.emitter.borrow_mut(),
            (&self.cancel, &live.pause),
            &mut self.waiting.borrow_mut(),
            &mut live.question,
            is_running,
            &mut live.shutdown_after_turn,
        );
        if !stays_open {
            live.input = None;
        }
    }

    /// The person stops the turn that runs and stays. What waits is not run; what they write next is.
    fn stop_turn(&self, live: &Live) {
        let Some(stop) = &live.stop else {
            return self.say(AgentEvent::Notice {
                level: NoticeLevel::Info,
                text: "No turn is running, so nothing was stopped.".into(),
            });
        };
        self.drop_waiting();
        stop.cancel();
    }

    async fn hand_off(&self, agent: &mut Agent, goal: Option<&str>) {
        let outcome = match agent.handoff(goal, &self.cancel).await {
            Ok(outcome) => outcome,
            Err(error) => {
                let safe = redact_string(&error.to_string()).0;
                return self.say(AgentEvent::Notice {
                    level: NoticeLevel::Error,
                    text: format!("Handoff failed: {safe}"),
                });
            }
        };
        let redacted = |text: &str| redact_string(text).0;
        let (take, gain, model, title) = match outcome.take {
            Some(take) => (
                take.id,
                take.gain,
                redacted(&take.model.to_string()),
                take.title.as_deref().map(redacted),
            ),
            None => (
                agent.current_take_id(),
                Gain::Hot,
                self.model.map(redacted).unwrap_or_default(),
                None,
            ),
        };
        self.say(AgentEvent::TakeOpened {
            take,
            gain,
            model,
            cwd: self.cwd.clone(),
            title,
            resumed: false,
        });
    }

    /// One turn, with the questions it asks and what arrives meanwhile.
    async fn turn(
        &self,
        agent: &mut Agent,
        (prompt, delivery): (Vec<Block>, Delivery),
        run: &RunId,
        live: &mut Live,
        asks: &mut Asks,
    ) -> Result<(), AgentError> {
        let reports = Reports {
            emitter: &self.emitter,
            meter: &self.meter,
            unasked: self.unasked,
            run,
            delivery,
        };
        let stop = self.cancel.child_token();
        live.stop = Some(stop.clone());
        let turn = agent.turn_blocks_observed_with_steering(
            prompt,
            (
                |update| reports.update(update),
                |observation| reports.observe(observation),
                |progress| reports.progress(progress),
            ),
            (
                asks.choices.0.clone(),
                self.is_live.then(|| asks.approvals.0.clone()),
            ),
            || self.next_punch_in(),
            stop.clone(),
        );
        tokio::pin!(turn);
        let mut is_cancelled = false;
        let done = loop {
            tokio::select! {
                done = &mut turn => break done,
                Some(request) = asks.choices.1.recv() => {
                    self.ask(QuestionRequest::Choice(request), run, live);
                }
                Some(request) = asks.approvals.1.recv() => {
                    self.ask(QuestionRequest::Approval(request), run, live);
                }
                event = live.next() => self.arrived(event, live, true),
                _ = stop.cancelled(), if !is_cancelled => {
                    is_cancelled = true;
                    self.close_question(live);
                }
            }
        };
        self.close_question(live);
        live.stop = None;
        done
    }

    fn ask(&self, request: QuestionRequest, run: &RunId, live: &mut Live) {
        offer_question(
            &mut self.emitter.borrow_mut(),
            &mut live.question,
            request,
            run,
            &mut live.questions_asked,
            live.input.is_some(),
            &self.cancel,
        );
    }

    fn close_question(&self, live: &mut Live) {
        let mut emitter = self.emitter.borrow_mut();
        close_question(&mut emitter, &mut live.question, Answer::Unavailable);
    }

    /// Takes the first message that is for the turn that runs.
    fn next_punch_in(&self) -> Option<Vec<Block>> {
        let mut waiting = self.waiting.borrow_mut();
        let index = waiting
            .iter()
            .position(|(_, delivery)| *delivery == Delivery::PunchIn)?;
        let (blocks, _) = waiting.remove(index)?;
        drop(waiting);
        self.say_waiting();
        Some(blocks)
    }

    fn drop_waiting(&self) {
        let discarded = self.waiting.borrow().len();
        if !self.is_live || discarded == 0 {
            return;
        }
        self.waiting.borrow_mut().clear();
        self.say_waiting();
        self.say(AgentEvent::Notice {
            level: NoticeLevel::Warn,
            text: format!("{discarded} queued messages were not run after the turn stopped"),
        });
    }
}
