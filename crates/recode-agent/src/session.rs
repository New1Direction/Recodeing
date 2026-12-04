//! Persisted takes, using the store's append-only messages and intent journal.

use crate::AgentError;
use crate::budget::BudgetError;
use recode_core::{Gain, Message, ModelRef, TakeId};
use recode_store::{NewTake, RunRecord, RunState, Store};
use std::path::Path;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Session {
    pub store: Arc<Store>,
    pub take: TakeId,
    pub model: ModelRef,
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

pub(crate) async fn attach(
    store: Arc<Store>,
    root: &Path,
    model: ModelRef,
    resume: Option<String>,
) -> Result<(Session, Vec<Message>), AgentError> {
    let root = root.to_string_lossy().into_owned();
    crate::require_clean(&serde_json::json!({"root":root,"model":model.to_string()}))?;
    let chosen_model = model.clone();
    let (take, messages) = blocking(store.clone(), move |db| {
        db.recover()?;
        let take = if let Some(id) = resume {
            let take = db.resolve_take(&id)?;
            if take.project_root != root {
                return Err(AgentError::Session(
                    "a saved conversation must resume in its original project".into(),
                ));
            }
            if !db.open_tool_calls(Some(&take.id))?.is_empty() {
                return Err(AgentError::Session("this conversation has an interrupted tool call with an unknown outcome; start a new conversation".into()));
            }
            if db.runs(&take.id)?.last().is_some_and(|run| !may_continue_after(run)) {
                return Err(AgentError::Session("the last turn did not finish safely; start a new conversation".into()));
            }
            take
        } else {
            db.create_take(&NewTake::new(root.clone(), root, Gain::Hot, chosen_model))?
        };
        let messages: Vec<Message> = db.context(&take.id)?.into_iter().map(|stored| stored.message).collect();
        for message in &messages { crate::require_clean(&serde_json::to_value(message)?)?; }
        Ok((take.id, messages))
    }).await?;
    Ok((Session { store, take, model }, messages))
}

/// Whether a conversation can take another message after its last run: the run finished, was
/// refused because the conversation changed first, or was stopped by a run limit before its next
/// request. Tool calls with an unknown outcome are refused separately, before this is asked.
fn may_continue_after(run: &RunRecord) -> bool {
    match run.state {
        RunState::Finished => true,
        RunState::Failed => run.error_code.as_deref().is_some_and(|code| {
            code == "history_changed" || BudgetError::stopped_before_sending(code)
        }),
        RunState::Running | RunState::Interrupted => false,
    }
}
