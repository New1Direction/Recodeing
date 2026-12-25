//! Persisted takes, using the store's append-only messages and intent journal.

use crate::AgentError;
use crate::budget::BudgetError;
use recode_core::{Block, Gain, Message, ModelRef, Role, RunId, TakeId};
use recode_store::{NewTake, ReelPage, ReelQuery, RunRecord, RunState, Store};
use recode_tape::redact::redact_string;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// Lightweight metadata for one saved project conversation (`Take`), used by `/resume`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedTakeSummary {
    pub id: String,
    pub title: String,
    pub model: String,
    pub message_count: u64,
}

#[derive(Clone)]
pub(crate) struct Session {
    pub store: Arc<Store>,
    pub take: TakeId,
    pub model: ModelRef,
}

/// When each tool call of a take ended, in milliseconds since the Unix epoch, by call id. Some
/// providers use an id again in a later turn, so one id can have several times.
pub(crate) type CallEnds = HashMap<String, Vec<u64>>;

fn call_ends(db: &Store, take: &TakeId) -> Result<CallEnds, AgentError> {
    let mut ends = CallEnds::new();
    for run in db.runs(take)? {
        for call in db.tool_calls(&run.id)? {
            if let Some(end) = call.end {
                ends.entry(call.call_id).or_default().push(end.ended_ms);
            }
        }
    }
    Ok(ends)
}

pub(crate) async fn blocking<T, F>(store: Arc<Store>, operation: F) -> Result<T, AgentError>
where
    T: Send + 'static,
    F: FnOnce(&Store) -> Result<T, AgentError> + Send + 'static,
{
    tokio::task::spawn_blocking(move || operation(&store))
        .await
        .map_err(|_| AgentError::Session("the database worker stopped unexpectedly".into()))?
}

/// A conversation ready to go on.
pub(crate) struct Attached {
    pub session: Session,
    pub messages: Vec<Message>,
    pub ends: CallEnds,
    /// What to tell the person when the last turn was cut off by a crash.
    pub notice: Option<String>,
}

pub(crate) async fn attach(
    store: Arc<Store>,
    root: &Path,
    model: ModelRef,
    resume: Option<String>,
) -> Result<Attached, AgentError> {
    let root = root.to_string_lossy().into_owned();
    crate::require_clean(&serde_json::json!({"root":root,"model":model.to_string()}))?;
    let chosen_model = model.clone();
    let (take, messages, ends, notice) = blocking(store.clone(), move |db| {
        // From here on `Running` means running: the runs of dead processes are `Interrupted`.
        db.recover()?;
        let mut notice = None;
        let take = if let Some(id) = resume {
            let take = db.resolve_take(&id)?;
            if take.project_root != root {
                return Err(AgentError::Session(
                    "a saved conversation must resume in its original project".into(),
                ));
            }
            let runs = db.runs(&take.id)?;
            if runs.iter().any(|run| run.state == RunState::Running) {
                return Err(AgentError::Session("this conversation is at work in another process; wait for it or stop it there".into()));
            }
            let died = |id: &RunId| runs.iter().any(|run| run.id == *id && run.state == RunState::Interrupted);
            if db.open_tool_calls(Some(&take.id))?.iter().any(|call| !died(&call.run)) {
                return Err(AgentError::Session("this conversation has an interrupted tool call with an unknown outcome; start a new conversation".into()));
            }
            if runs.last().is_some_and(|run| !may_continue_after(run)) {
                return Err(AgentError::Session("the last turn did not finish safely; start a new conversation".into()));
            }
            if let Some(run) = runs.last().filter(|run| run.state == RunState::Interrupted) {
                notice = Some(crate::reopen::close(db, &take.id, run)?);
            }
            take
        } else {
            db.create_take(&NewTake::new(root.clone(), root, Gain::Hot, chosen_model))?
        };
        let messages: Vec<Message> = db.context(&take.id)?.into_iter().map(|stored| stored.message).collect();
        // Versions up to 1.29.0 left the last calls of a turn at its limit without an answer.
        if messages.last().is_some_and(|last| !last.tool_calls().is_empty()) {
            return Err(AgentError::Session("the last turn did not finish safely; start a new conversation".into()));
        }
        for message in &messages { crate::require_clean(&serde_json::to_value(message)?)?; }
        let ends = call_ends(db, &take.id)?;
        Ok((take.id, messages, ends, notice))
    }).await?;
    Ok(Attached {
        session: Session { store, take, model },
        messages,
        ends,
        notice,
    })
}

/// Whether a conversation can take another message after its last run: the run finished, was
/// refused because the conversation changed first, was stopped by a run limit before its next
/// request, or its process died ([`crate::reopen`] then says what is not known). A turn that failed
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

pub(crate) async fn list_project_takes(
    store: Arc<Store>,
    root: &Path,
    limit: usize,
) -> Result<Vec<SavedTakeSummary>, AgentError> {
    let root_str = root.to_string_lossy().into_owned();
    let max_items = limit.clamp(1, 50);
    blocking(store, move |db| {
        let entries = db.reel(&ReelQuery::default(), &ReelPage::first(50))?;
        let mut out = Vec::new();
        for entry in entries {
            if entry.take.project_root != root_str {
                continue;
            }
            let recent = db
                .recent_messages_bounded(&entry.take.id, 16, 32 * 1024)
                .map(|(msgs, _)| msgs)
                .unwrap_or_default();
            let preview = recent.iter().find_map(|stored| {
                if stored.message.role == Role::User
                    && stored.message.meta.kind.is_written_by_person()
                {
                    stored.message.blocks.iter().find_map(|b| match b {
                        Block::Text { text } => {
                            let clean = redact_string(text).0;
                            let compact = clean.split_whitespace().collect::<Vec<_>>().join(" ");
                            (!compact.is_empty()).then(|| {
                                let mut s: String = compact.chars().take(72).collect();
                                if compact.chars().count() > 72 {
                                    s.push('…');
                                }
                                s
                            })
                        }
                        _ => None,
                    })
                } else {
                    None
                }
            });
            let title = entry
                .take
                .title
                .as_deref()
                .map(|t| redact_string(t).0.trim().to_owned())
                .filter(|t| !t.is_empty())
                .or(preview)
                .unwrap_or_else(|| "Empty conversation".to_owned());
            out.push(SavedTakeSummary {
                id: entry.take.id.as_str().to_owned(),
                title,
                model: redact_string(&entry.take.model.to_string()).0,
                message_count: entry.take.message_count,
            });
            if out.len() >= max_items {
                break;
            }
        }
        Ok(out)
    })
    .await
}
