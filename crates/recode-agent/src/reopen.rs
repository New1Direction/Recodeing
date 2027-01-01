//! Opening a saved conversation again: whether it can go on, and what to do when its last turn broke
//! off, because its process died or because it failed. Every front end asks here.
//!
//! What the turn was doing is in the store's journal: each tool call was written down before it ran
//! and each result after. The history lacks the results, because those of one step are saved
//! together at its end. A provider refuses a history with an unanswered call, so each one gets an
//! answer here that says what is known of it, and no more than that. A turn that fails is made whole
//! at once since 1.38.0 (`agent/stopped.rs`), so for those this is the way back after a full disk,
//! after the end of the session, and for what earlier versions left.
//!
//! Nothing is run or sent again (AGENTS.md, rules 5 and 7). A call with an unknown outcome stays
//! open in the journal, which is how the journal says "unknown" (rule 6).
//!
//! # Limits
//!
//! - The output of a call that finished in the cut-off step is gone; the journal holds its hash.
//! - A command can outlive the process that started it. Nothing here looks for it or stops it;
//!   the answer says that it may still be running.
//! - What is saved stays as it is, so an answer can only be added at the end. Where something else
//!   follows an unanswered call, the conversation cannot go on, only an earlier point of it.

use crate::{AgentError, background};
use recode_core::{Block, Coded, Effect, Message, RunId, StopReason, TakeId};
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
    #[error(
        "this conversation broke off in the middle of a step and cannot go on; go back to an earlier point of it, or start a new one"
    )]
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
    // Its process died, it failed, or the person stopped it: the conversation says that nobody knows what the call did.
    let is_told = |id: &RunId| {
        let mut told = runs.iter().filter(|run| {
            matches!(run.state, RunState::Interrupted | RunState::Failed)
                || run.stop == Some(StopReason::Cancelled)
        });
        told.any(|run| run.id == *id)
    };
    let open = db.open_tool_calls(Some(&take.id))?;
    if open.iter().any(|call| !is_told(&call.run)) {
        return Err(ReopenError::UnknownOutcome);
    }
    let has_failed = runs.last().is_some_and(|run| run.state == RunState::Failed);
    if has_failed && has_a_gap(db, &take.id)? {
        return Err(ReopenError::Unfinished);
    }
    Ok(runs)
}

/// Whether something else than the answers follows a reply with calls. Up to 1.37.0 a turn that failed could leave
/// its conversation that way: the notes about its helpers came after a call without an answer.
fn has_a_gap(db: &Store, take: &TakeId) -> Result<bool, StoreError> {
    let context = db.context(take)?;
    let is_answered = |pair: &[recode_store::StoredMessage]| {
        let answers = &pair[1].message.blocks;
        let is_answer = |block: &Block, id: &str| matches!(block, Block::ToolResult { call_id, .. } if call_id == id);
        let calls = pair[0].message.tool_calls();
        let mut calls = calls.iter();
        calls.all(|call| answers.iter().any(|block| is_answer(block, &call.id)))
    };
    Ok(!context.windows(2).all(is_answered))
}

/// The journal's record of the call `id`, from the last of `runs` that has one: some providers use an id again.
fn journaled(
    db: &Store,
    runs: &[RunRecord],
    id: &str,
) -> Result<Option<ToolCallRecord>, StoreError> {
    for run in runs.iter().rev() {
        let calls = db.tool_calls(&run.id)?;
        if let Some(call) = calls.into_iter().find(|call| call.call_id == id) {
            return Ok(Some(call));
        }
    }
    Ok(None)
}

/// Answer what the last of `runs`, which are those of `take`, left unanswered when it broke off, and return what to
/// tell the person. Safe to repeat: what has an answer is left alone.
pub(crate) fn close(
    db: &Store,
    take: &TakeId,
    runs: &[RunRecord],
) -> Result<Option<String>, AgentError> {
    let Some(run) = runs.last() else {
        return Ok(None);
    };
    let has_died = match run.state {
        RunState::Interrupted => true,
        RunState::Failed => false,
        RunState::Finished | RunState::Running => return Ok(None),
    };
    let mut calls = db.tool_calls(&run.id)?;
    let context = db.context(take)?;
    let last_seq = context.iter().map(|stored| stored.seq).max().unwrap_or(0);
    let messages: Vec<Message> = context.into_iter().map(|stored| stored.message).collect();

    let mut missing = Vec::new();
    let unanswered = messages.last().map(Message::tool_calls).unwrap_or_default();
    if !unanswered.is_empty() {
        let mut answers = Vec::with_capacity(unanswered.len());
        for call in &unanswered {
            let record = journaled(db, runs, &call.id)?;
            let known = what_is_known(record.as_ref(), has_died);
            answers.push(Block::tool_result_text(call.id.clone(), known, true));
            calls.extend(record.filter(|record| record.run != run.id));
        }
        missing.push(Message::tool_results(answers));
    }
    missing.extend(background::notes_for_lost_helpers(&messages));
    if !missing.is_empty() && !db.append_if_unchanged(take, last_seq, &missing)? {
        return Err(AgentError::Session(
            "the saved conversation changed in another process; reopen it before continuing".into(),
        ));
    }

    let request_lost = db
        .model_calls(take)?
        .iter()
        .any(|call| call.run == run.id && call.state == ModelCallState::Lost);
    Ok(notice(&calls, has_died, request_lost))
}

/// The answer to a call that was under way, or had not begun, when its turn failed.
pub(crate) fn broke_off(begun: Option<Effect>) -> &'static str {
    match begun {
        None => {
            "This turn broke off before this call ran, so it changed nothing. Make the call again \
             if you still need it."
        }
        Some(Effect::ReadOnly) => {
            "This turn broke off while this call was running, so there is no result. It only reads: \
             make the call again if you still need it."
        }
        Some(_) => {
            "This turn broke off while this call was running. Its outcome is unknown: all, part or \
             none of its effect may have happened, and a command may still be running. Check the \
             current state before you repeat it."
        }
    }
}

/// The answer to one call, whose process died or whose turn failed. The intent of a tool that can change something is
/// on disk before the tool runs, so a call without one changed nothing. After a death it is not said that the call
/// never ran: the intent of a read is synced later, and a power cut can take it (`recode_store`'s `flush.rs`).
fn what_is_known(call: Option<&ToolCallRecord>, has_died: bool) -> &'static str {
    if !has_died {
        return match call.map(|call| (&call.end, call.effect)) {
            None => broke_off(None),
            Some((None, effect)) => broke_off(Some(effect)),
            Some((Some(_), Effect::ReadOnly)) => {
                "This call finished, but this turn broke off before its result was saved. It only \
                 reads: make the call again if you still need it."
            }
            Some((Some(end), _)) if end.outcome == ToolOutcome::Ok => {
                "This call finished without an error, but this turn broke off before its result was \
                 saved. Its effect has happened: check the current state, and do not repeat it \
                 blindly."
            }
            Some(_) => {
                "This call finished with an error, but this turn broke off before its result was \
                 saved. It may still have changed something: check the current state before you \
                 repeat it."
            }
        };
    }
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

/// What the person should know before the conversation goes on. Why a turn failed they were told when it did, so what
/// is left to say is what nobody knows.
fn notice(calls: &[ToolCallRecord], has_died: bool, request_lost: bool) -> Option<String> {
    let mut unknown: Vec<String> = Vec::new();
    for call in calls {
        let name = printable(&call.tool);
        if call.end.is_none() && call.effect != Effect::ReadOnly && !unknown.contains(&name) {
            unknown.push(name);
        }
    }
    if !has_died && unknown.is_empty() {
        return None;
    }
    let mut text = String::from(if has_died {
        "The last turn was cut off when Recodeing stopped."
    } else {
        "The last turn broke off."
    });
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
    Some(text)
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
        for has_died in [true, false] {
            let calls = [command.clone(), command.clone(), odd.clone()];
            let text = notice(&calls, has_died, false).unwrap();
            assert_eq!(text.matches("execute_command").count(), 1, "{text}");
            assert!(text.contains("an unnamed tool"), "{text}");
            assert!(
                !text.contains('\u{1b}') && !text.contains("do this"),
                "{text}"
            );
            assert_eq!(text.contains("Recodeing stopped"), has_died, "{text}");
        }

        let many: Vec<_> = (0..9)
            .map(|n| open_call(&format!("tool_{n}"), Effect::IdempotentEffect))
            .collect();
        assert!(
            notice(&many, true, false)
                .unwrap()
                .contains("tool_4, 4 more.")
        );
        // A read changes nothing. After a crash the person is told that there was one.
        let read = [open_call("read_file", Effect::ReadOnly)];
        assert!(!notice(&read, true, false).unwrap().contains("read_file"));
        assert_eq!(notice(&read, false, false), None);
    }
}
