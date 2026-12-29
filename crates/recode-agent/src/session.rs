//! Persisted takes, using the store's append-only messages and intent journal.

use crate::reopen::{self, ReopenError};
use crate::{Agent, AgentError};
use recode_core::{Block, Gain, Message, ModelRef, Role, TakeId};
use recode_store::{NewTake, RunState, Store};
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
    deferred_create: bool,
) -> Result<Attached, AgentError> {
    let root = root.to_string_lossy().into_owned();
    crate::require_clean(&serde_json::json!({"root":root,"model":model.to_string()}))?;
    let chosen_model = model.clone();
    let (take, messages, ends, notice) = blocking(store.clone(), move |db| {
        // From here on `Running` means running: the runs of dead processes are `Interrupted`.
        db.recover()?;
        let (take, notice) = match resume {
            Some(id) => reopen_take(db, &id, &root)?,
            None => {
                let new = NewTake::new(root.clone(), root, Gain::Hot, chosen_model);
                let created = if deferred_create {
                    db.create_take_for_request(&new)?
                } else {
                    db.create_take(&new)?
                };
                (created.id, None)
            }
        };
        let context = db.context(&take)?.into_iter();
        let messages: Vec<Message> = context.map(|stored| stored.message).collect();
        // Versions up to 1.29.0 left the last calls of a turn at its limit without an answer.
        let last = messages.last();
        if last.is_some_and(|last| !last.tool_calls().is_empty()) {
            return Err(ReopenError::Unfinished.into());
        }
        for message in &messages {
            crate::require_clean(&serde_json::to_value(message)?)?;
        }
        let ends = call_ends(db, &take)?;
        Ok((take, messages, ends, notice))
    })
    .await?;
    Ok(Attached {
        session: Session { store, take, model },
        messages,
        ends,
        notice,
    })
}

impl Agent {
    /// Create a saved take or resume one when a turn is about to start right away.
    ///
    /// Unlike [`Agent::attach_store`], a newly created take is written with
    /// [`Store::create_take_for_request`] so its commit shares the disk sync of the turn's first
    /// model request (or [`Store::end_run`] if the turn stops before sending one). Use
    /// [`Agent::attach_store`] when the take may wait idle before any prompt arrives.
    pub async fn attach_store_for_turn(
        &mut self,
        store: Arc<Store>,
        resume: Option<String>,
    ) -> Result<TakeId, AgentError> {
        self.attach_store_with(store, resume, true).await
    }

    pub(crate) async fn attach_store_with(
        &mut self,
        store: Arc<Store>,
        resume: Option<String>,
        deferred_create: bool,
    ) -> Result<TakeId, AgentError> {
        if resume.is_some() && !self.skills.is_empty() {
            return Err(AgentError::Skill(
                "skills cannot be selected when resuming a conversation".into(),
            ));
        }
        if !self.messages.is_empty() || self.session.is_some() || self.guidance_checked {
            return Err(AgentError::Session(
                "attach storage before loading guidance or starting the conversation".into(),
            ));
        }
        let model = ModelRef::new(self.provider.connection(), &self.model);
        // A fresh take has spent nothing yet, so every overdub of it is counted in full.
        let fresh = resume.is_none();
        let Attached {
            session,
            messages,
            ends,
            notice,
        } = attach(store, &self.root, model, resume, deferred_create).await?;
        self.reopened_notice = notice;
        if fresh {
            self.overdubs_counted = Some(recode_store::Totals::default());
        }
        let take = session.take.clone();
        let seen = crate::tool_support::extract_successful_read_paths(&messages, &ends, &self.root);
        self.record_read_paths(seen);
        self.messages = messages;
        self.session = Some(session);
        if !fresh {
            self.load_mcp_off().await?;
        }
        Ok(take)
    }
}

/// The saved conversation whose ID starts with `id`, if it can go on in the project at `root`,
/// and what to tell the person when a crash cut its last turn off.
fn reopen_take(db: &Store, id: &str, root: &str) -> Result<(TakeId, Option<String>), AgentError> {
    let take = db.resolve_take(id)?;
    let runs = reopen::check(db, &take, root)?;
    let cut_off = runs.last();
    let cut_off = cut_off.filter(|run| run.state == RunState::Interrupted);
    let notice = cut_off.map(|run| reopen::close(db, &take.id, run));
    Ok((take.id, notice.transpose()?))
}

pub(crate) async fn list_project_takes(
    store: Arc<Store>,
    root: &Path,
    limit: usize,
) -> Result<Vec<SavedTakeSummary>, AgentError> {
    let root_str = root.to_string_lossy().into_owned();
    let max_items = limit.clamp(1, 50);
    blocking(store, move |db| {
        let takes = db.saved_conversations(max_items, |take| take.project_root == root_str)?;
        let mut out = Vec::new();
        for take in takes {
            let recent = db
                .recent_messages_bounded(&take.id, 16, 32 * 1024)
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
            let title = take
                .title
                .as_deref()
                .map(|t| redact_string(t).0.trim().to_owned())
                .filter(|t| !t.is_empty())
                .or(preview)
                .unwrap_or_else(|| "Empty conversation".to_owned());
            out.push(SavedTakeSummary {
                id: take.id.as_str().to_owned(),
                title,
                model: redact_string(&take.model.to_string()).0,
                message_count: take.message_count,
            });
        }
        Ok(out)
    })
    .await
}
