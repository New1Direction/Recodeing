//! Opening a saved conversation again: whether it can go on, and what to do when its process died
//! in the middle of a turn. Every front end asks here.
//!
//! What the dead process was doing is in the store's journal: it wrote down each tool call before
//! running it and each result after. The history lacks the results, because those of one step are
//! saved together at its end. A provider refuses a history with an unanswered call, so each one
//! gets an answer here that says what is known of it, and no more than that.
//!
//! Nothing is run or sent again (AGENTS.md, rules 5 and 7). A call with an unknown outcome stays
//! open in the journal, which is how the journal says "unknown" (rule 6).
//!
//! # Limits
//!
//! - The output of a call that finished in the cut-off step is gone; the journal holds its hash.
//! - A command can outlive the process that started it. Nothing here looks for it or stops it;
//!   the answer says that it may still be running.

use crate::budget::BudgetError;
use crate::{AgentError, background};
use recode_core::{Block, Coded, Effect, Message, RunId, TakeId};
use recode_store::{
    ModelCallState, RunRecord, RunState, Store, StoreError, Take, ToolCallRecord, ToolOutcome,
};
use std::path::Path;

const MAX_NAMED_TOOLS: usize = 5;

/// Why a saved conversation cannot go on here.
#[derive(Debug, thiserror::Error)]
pub enum ReopenError {
    #[error("no saved conversation `{0}` was found; one started with --no-save is not kept")]
    Unknown(String),
    #[error("a saved conversation must resume in its original project")]
    OtherProject,
    #[error("this conversation is at work in another process; wait for it or stop it there")]
    AtWork,
    #[error(
        "this conversation has an interrupted tool call with an unknown outcome; start a new conversation"
    )]
    UnknownOutcome,
    #[error("the last turn did not finish safely; start a new conversation")]
    Unfinished,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl Coded for ReopenError {
    fn code(&self) -> &'static str {
        match self {
            Self::Unknown(_) => "unknown_session",
            Self::OtherProject => "session_other_project",
            Self::AtWork => "session_busy",
            Self::UnknownOutcome | Self::Unfinished => "session_unfinished",
            Self::Store(error) => error.code(),
        }
    }
}

impl From<ReopenError> for AgentError {
    fn from(error: ReopenError) -> Self {
        match error {
            ReopenError::Store(error) => Self::Store(error),
            refused => Self::Session(refused.to_string()),
        }
    }
}

/// Whether the conversation with exactly the ID `id` can go on in the project at `root`, a
/// canonical path. [`crate::Agent::attach_store`] checks the same again when it opens it; this
/// is for a front end that has to say which refusal it is.
pub fn check_reopen(store: &Store, root: &Path, id: &str) -> Result<TakeId, ReopenError> {
    let unknown = || ReopenError::Unknown(id.to_owned());
    let wanted = TakeId::parse(id).map_err(|_| unknown())?;
    store.recover()?;
    let take = store.find_take(&wanted)?.ok_or_else(unknown)?;
    check(store, &take, &root.to_string_lossy())?;
    Ok(take.id)
}

/// The runs of `take`, when it can go on. The store has been through `recover`, so a run that is
/// marked as running has a living process.
pub(crate) fn check(db: &Store, take: &Take, root: &str) -> Result<Vec<RunRecord>, ReopenError> {
    if take.project_root != root {
        return Err(ReopenError::OtherProject);
    }
    let runs = db.runs(&take.id)?;
    if runs.iter().any(|run| run.state == RunState::Running) {
        return Err(ReopenError::AtWork);
    }
    let died = |id: &RunId| {
        let mut dead = runs.iter().filter(|run| run.state == RunState::Interrupted);
        dead.any(|run| run.id == *id)
    };
    let open = db.open_tool_calls(Some(&take.id))?;
    if open.iter().any(|call| !died(&call.run)) {
        return Err(ReopenError::UnknownOutcome);
    }
    if runs.last().is_some_and(|run| !may_continue_after(run)) {
        return Err(ReopenError::Unfinished);
    }
    Ok(runs)
}

/// Whether a conversation can take another message after its last run: the run finished, was
/// refused because the conversation changed first, was stopped by a run limit before its next
/// request, or its process died ([`close`] then says what is not known). A turn that failed
/// while the program was watching is refused: it stopped for a reason a person has to look at.
fn may_continue_after(run: &RunRecord) -> bool {
    match run.state {
        RunState::Finished | RunState::Interrupted => true,
        RunState::Failed => run.error_code.as_deref().is_some_and(|code| {
            code == "history_changed"
                || BudgetError::stopped_before_sending(code)
                || crate::agent::ended_by_a_limit(code)
        }),
        RunState::Running => false,
    }
}

/// Answer what the interrupted run `run`, the last of `take`, left unanswered, and return what to
/// tell the person. Safe to repeat: what has an answer is left alone.
pub(crate) fn close(db: &Store, take: &TakeId, run: &RunRecord) -> Result<String, AgentError> {
    let calls = db.tool_calls(&run.id)?;
    let context = db.context(take)?;
    let last_seq = context.iter().map(|stored| stored.seq).max().unwrap_or(0);
    let messages: Vec<Message> = context.into_iter().map(|stored| stored.message).collect();

    let helpers = db.background_helpers(&run.id)?;
    let mut missing = Vec::new();
    let unanswered = messages.last().map(Message::tool_calls).unwrap_or_default();
    if !unanswered.is_empty() {
        let answers = unanswered.iter().map(|call| {
            if let Some(helper) = helpers.iter().find(|helper| helper.call_id == call.id) {
                return Block::tool_result_text(
                    call.id.clone(),
                    format!("Background helper bg{} was registered. See its separate report before considering any more work.", helper.number),
                    false,
                );
            }
            let journaled = calls.iter().find(|record| record.call_id == call.id);
            Block::tool_result_text(call.id.clone(), what_is_known(journaled), true)
        });
        missing.push(Message::tool_results(answers.collect()));
    }
    if helpers.is_empty() {
        // Older releases recorded helper activity only in the text of a conversation.
        missing.extend(background::notes_for_lost_helpers(&messages, &calls));
    }
    if !missing.is_empty() && !db.append_if_unchanged(take, last_seq, &missing)? {
        return Err(AgentError::Session(
            "the saved conversation changed in another process; reopen it before continuing".into(),
        ));
    }

    // Complete the tool batch first, then deliver any saved results. Each append
    // and its delivery marker are committed together, even across repeated opens.
    for helper in helpers.into_iter().filter(|h| h.delivered_seq.is_none()) {
        let lost = Message::user(format!(
            "Background helper bg{} ended when Recodeing stopped. No report was saved. Its outcome is unknown and it was not retried.",
            helper.number
        )).with_kind(recode_core::MessageKind::HelperReport);
        db.deliver_helper_report(&run.id, &helper.call_id, Some(&lost))?;
    }

    let request_lost = db
        .model_calls(take)?
        .iter()
        .any(|call| call.run == run.id && call.state == ModelCallState::Lost);
    Ok(notice(&calls, request_lost))
}

/// The answer to one call. The intent of a tool that can change something is on disk before the
/// tool runs, so a call without one changed nothing. It is not said that the call never ran: the
/// intent of a read is synced later, and a power cut can take it (`recode_store`'s `flush.rs`).
fn what_is_known(call: Option<&ToolCallRecord>) -> &'static str {
    let Some(call) = call else {
        return "There is no record that this call started, so it changed nothing. Recodeing stopped \
                before it ran, or lost the record of a call that only reads. Make the call again if \
                you still need it.";
    };
    let reads = call.effect == Effect::ReadOnly;
    match &call.end {
        None if reads => {
            "Recodeing stopped while this call was running, so there is no result. It only reads: \
             make the call again if you still need it."
        }
        None => {
            "Recodeing stopped while this call was running. Its outcome is unknown: all, part or \
             none of its effect may have happened, and a command may still be running. Check the \
             current state before you repeat it."
        }
        Some(_) if reads => {
            "This call finished, but Recodeing stopped before its result was saved. It only \
             reads: make the call again if you still need it."
        }
        Some(end) if end.outcome == ToolOutcome::Ok => {
            "This call finished without an error, but Recodeing stopped before its result was \
             saved. Its effect has happened: check the current state, and do not repeat it blindly."
        }
        Some(_) => {
            "This call finished with an error, but Recodeing stopped before its result was saved. \
             It may still have changed something: check the current state before you repeat it."
        }
    }
}

fn notice(calls: &[ToolCallRecord], request_lost: bool) -> String {
    let mut unknown: Vec<String> = Vec::new();
    for call in calls {
        let name = printable(&call.tool);
        if call.end.is_none() && call.effect != Effect::ReadOnly && !unknown.contains(&name) {
            unknown.push(name);
        }
    }
    let mut text = String::from("The last turn was cut off when Recodeing stopped.");
    if !unknown.is_empty() {
        let more = unknown.len().saturating_sub(MAX_NAMED_TOOLS);
        unknown.truncate(MAX_NAMED_TOOLS);
        if more > 0 {
            unknown.push(format!("{more} more"));
        }
        text.push_str(&format!(
            " What it was running may or may not have happened, and may still be running: {}. \
             Review the project before you go on.",
            unknown.join(", ")
        ));
    }
    if request_lost {
        text.push_str(" A request to the model was lost and may have been billed.");
    }
    text
}

/// A tool name as a person may see it. The model chose it, and it need not be a real tool's.
fn printable(tool: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    if !tool.is_empty() && tool.len() <= 64 && tool.chars().all(plain) {
        tool.to_owned()
    } else {
        "an unnamed tool".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_call(tool: &str, effect: Effect) -> ToolCallRecord {
        ToolCallRecord {
            run: RunId::new(),
            take: TakeId::new(),
            call_id: "c".into(),
            seq: 1,
            tool: tool.into(),
            input_hash: "h".into(),
            effect,
            intent_ms: 0,
            end: None,
        }
    }

    #[test]
    fn the_notice_names_each_uncertain_tool_once_and_never_the_models_own_text() {
        let command = open_call("execute_command", Effect::NonIdempotentEffect);
        let odd = open_call("x\u{1b}[31m do this", Effect::NonIdempotentEffect);
        let text = notice(&[command.clone(), command, odd], false);
        assert_eq!(text.matches("execute_command").count(), 1, "{text}");
        assert!(text.contains("an unnamed tool"), "{text}");
        assert!(
            !text.contains('\u{1b}') && !text.contains("do this"),
            "{text}"
        );

        let many: Vec<_> = (0..9)
            .map(|n| open_call(&format!("tool_{n}"), Effect::IdempotentEffect))
            .collect();
        assert!(notice(&many, false).contains("tool_4, 4 more."));
        let read = open_call("read_file", Effect::ReadOnly);
        assert!(!notice(&[read], false).contains("read_file"));
    }
}
