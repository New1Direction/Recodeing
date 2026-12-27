//! The person's hooks at the points of a turn that the gate does not see by itself.
//!
//! The gate runs `PreToolUse` hooks when it judges a call. This runs the others where the turn gets
//! there, and passes on what any hook has to say: to the model what it adds or objects to, and to
//! the person what went wrong with it. What a hook prints is redacted like everything else.
//!
//! # Limits
//!
//! - The hooks are those of the main agent and of its research helpers, which share its gate. Other
//!   helpers and swarm workers have gates without hooks.
//! - `UserPromptSubmit` and `Stop` are about the person's own turn, so helpers do not have them.
//! - `Stop` hooks run when the agent ends its turn, not when the turn is cancelled, fails, reaches a
//!   limit, or ends because the person closed a question.

use crate::check_run::cancelled;
use crate::*;
use recode_gate::{GateOutcome, HookOutcome, HookScene};

/// How often `Stop` hooks can send the agent back to work in one turn.
const MAX_STOP_BLOCKS: u32 = 5;

/// What is kept of a call between the gate's word and its result.
#[derive(Default)]
pub(crate) struct CallNotes {
    /// The gate let it through, so it ran.
    ran: bool,
    /// What `PreToolUse` hooks added for the model.
    context: Vec<String>,
    /// What went wrong with them, for the person.
    warnings: Vec<String>,
}

impl Agent {
    fn hook_scene(&self) -> HookScene<'_> {
        HookScene {
            cwd: Some(&self.root),
            take: self.session.as_ref().map(|session| &session.take),
            ..HookScene::main()
        }
    }

    fn note_call(&self, id: &str, change: impl FnOnce(&mut CallNotes)) {
        if let Ok(mut notes) = self.call_notes.lock() {
            change(notes.entry(id.to_owned()).or_default());
        }
    }

    /// Ask the gate about a call and keep what its hooks said until the call has a result. When the turn is cancelled
    /// while they run, that stops them, and the call does not run.
    pub(super) async fn check_call(
        &self,
        request: GateRequest<'_>,
        cancel: Option<&CancellationToken>,
    ) -> Result<GateOutcome, AgentError> {
        let id = request.call.id.clone();
        let mut outcome = tokio::select! {
            biased;
            () = cancelled(cancel) => {
                let why = "the turn was interrupted before the tool ran";
                return Err(AgentError::Stop(why.into()));
            }
            outcome = self.gate.check(request) => outcome,
        };
        self.note_call(&id, |notes| {
            notes.ran = matches!(outcome.decision, Decision::Allow);
            notes.context.append(&mut outcome.context);
            notes.warnings.append(&mut outcome.warnings);
        });
        Ok(outcome)
    }

    /// Whether a call the gate asked about, or let through, runs after all.
    pub(crate) fn call_runs(&self, call: &ToolCall, runs: bool) {
        self.note_call(&call.id, |notes| notes.ran = runs);
    }

    /// Before a turn: forget the calls of a turn that was cut off.
    pub(crate) fn begin_hooks(&mut self) {
        self.stop_blocks = 0;
        if let Ok(notes) = self.call_notes.get_mut() {
            notes.clear();
        }
    }

    /// Run the `UserPromptSubmit` hooks for a message of the person. What they add comes back; if
    /// one objects the message must not be sent, and the error says why.
    pub(crate) async fn prompt_hooks(
        &self,
        blocks: &[Block],
        on_update: &mut impl FnMut(Update<'_>),
        cancel: &CancellationToken,
    ) -> Result<Option<Message>, AgentError> {
        if !matches!(self.profile, AgentProfile::Normal) {
            return Ok(None);
        }
        let texts: Vec<&str> = blocks.iter().filter_map(Block::as_text).collect();
        let prompt = clean_text(&texts.join("\n"))?;
        let scene = self.hook_scene();
        let Some(outcome) = unless(cancel, self.gate.user_prompt_submit(&prompt, &scene)).await
        else {
            return Err(AgentError::Stop(
                "the turn was cancelled before it started".into(),
            ));
        };
        warn(&outcome.warnings, on_update)?;
        if let Some(block) = outcome.block {
            return Err(AgentError::Hook(clean_text(&format!(
                "the hook `{}` objects: {}",
                block.command, block.reason
            ))?));
        }
        if outcome.context.is_empty() {
            return Ok(None);
        }
        let text = format!("[UserPromptSubmit hook]\n{}", outcome.context.join("\n"));
        Ok(Some(
            Message::user(clean_text(&text)?).with_kind(recode_core::MessageKind::Harness),
        ))
    }

    /// Run the `PostToolUse` hooks for a call that ran. Returns what they and the `PreToolUse` hooks
    /// have for the model, to go with the result.
    pub(crate) async fn after_tool_hooks(
        &self,
        call: &ToolCall,
        output: &ToolOutput,
        on_update: &mut impl FnMut(Update<'_>),
        cancel: &CancellationToken,
    ) -> Result<Option<Part>, AgentError> {
        let notes = self.call_notes.lock().ok();
        let notes = notes.and_then(|mut notes| notes.remove(&call.id));
        let CallNotes {
            ran,
            context,
            mut warnings,
        } = notes.unwrap_or_default();
        let mut said: Vec<String> = context
            .iter()
            .map(|text| format!("[PreToolUse hook]\n{text}"))
            .collect();
        if ran {
            let scene = self.hook_scene();
            let hooks = self.gate.post_tool_use(call, output, &scene);
            // Cancelled: the caller ends the turn, and the call has its result.
            let outcome: HookOutcome = unless(cancel, hooks).await.unwrap_or_default();
            warnings.extend(outcome.warnings);
            let added = outcome.context.iter();
            said.extend(added.map(|text| format!("[PostToolUse hook]\n{text}")));
            if let Some(block) = outcome.block {
                said.push(format!(
                    "[PostToolUse hook `{}` objects. The call has already run.]\n{}",
                    block.command, block.reason
                ));
            }
        }
        warn(&warnings, on_update)?;
        if said.is_empty() {
            return Ok(None);
        }
        Ok(Some(Part::text(clean_text(&said.join("\n"))?)))
    }

    /// Whether something keeps the agent from ending its turn here: the keep-rolling check, or else
    /// a `Stop` hook. The reason is then the last message of the conversation.
    pub(crate) async fn must_go_on(
        &mut self,
        rolling: &mut Option<super::finish::Rolling>,
        requests_left: bool,
        on_update: &mut impl FnMut(Update<'_>),
        cancel: &CancellationToken,
    ) -> Result<bool, AgentError> {
        if self
            .keep_rolling(rolling, requests_left, on_update, cancel)
            .await?
        {
            return Ok(true);
        }
        if !matches!(self.profile, AgentProfile::Normal) {
            return Ok(false);
        }
        let scene = self.hook_scene();
        let hooks = self.gate.stop(self.stop_blocks > 0, &scene);
        let Some(outcome) = unless(cancel, hooks).await else {
            // The reply is whole and saved. Cancelled now, the turn just ends.
            return Ok(false);
        };
        warn(&outcome.warnings, on_update)?;
        let Some(block) = outcome.block else {
            return Ok(false);
        };
        let command = clean_text(&block.command)?;
        if self.stop_blocks == MAX_STOP_BLOCKS {
            on_update(Update::Notice(&format!(
                "The Stop hook `{command}` has sent the agent back {MAX_STOP_BLOCKS} times in this turn. The turn ends although it still objects."
            )));
            return Ok(false);
        }
        if !requests_left {
            on_update(Update::Notice(&format!(
                "The Stop hook `{command}` objects, but the turn has reached its limit of model requests."
            )));
            return Ok(false);
        }
        self.stop_blocks += 1;
        on_update(Update::Notice(&format!(
            "The Stop hook `{command}` sent the agent back to work."
        )));
        let text = format!(
            "[Stop hook `{command}`] You are not done yet:\n{}",
            block.reason
        );
        let message =
            Message::user(clean_text(&text)?).with_kind(recode_core::MessageKind::Harness);
        self.append_message(&message).await?;
        self.messages.push(message);
        Ok(true)
    }
}

/// `work`, or `None` as soon as the turn is cancelled. Dropping a hook's run stops its program.
async fn unless<T>(cancel: &CancellationToken, work: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        done = work => Some(done),
    }
}

fn warn(warnings: &[String], on_update: &mut impl FnMut(Update<'_>)) -> Result<(), AgentError> {
    for warning in warnings {
        on_update(Update::Notice(&clean_text(warning)?));
    }
    Ok(())
}
