//! The chats that are open in the dashboard. Each has an agent of its own, so opening one leaves the others at
//! work.
//!
//! A page names the chat that it means: in the address of its socket (`?chat=`), and in the header [`CHAT_HEADER`]
//! of its other requests. Whoever names none gets the current chat, which is the one opened last, and opens another
//! conversation in its place.
//!
//! # Limits
//!
//! - At most [`MAX_OPEN`] chats are open. Beyond [`KEPT_OPEN`], those that are idle and that no page has open are
//!   closed, the one opened first before the others. A closed one is still saved, and opens again from the list.
//! - All of them work in the same folder. An edit is refused when the file is not as the agent has read it, and the
//!   person is told what another chat changed ([`changed`]). Nothing keeps two agents from work that does not fit
//!   together.
//! - The permission level is one for all of them. A change of it starts every agent again, and ends their turns.
//! - A chat that is not saved, or that has no message yet, is gone once it is closed.

use super::changed::{Changed, Claims, Whose};
use super::{Chat, LiveChildState, RuntimeOrchEnv, event, to_the_end};
use crate::session::history::History;
use crate::{Shared, json_response};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[cfg(doc)]
use super::changed;

/// The header by which a page says which chat a request is about.
pub(crate) const CHAT_HEADER: &str = "x-recode-chat";
const MAX_OPEN: usize = 32;
const KEPT_OPEN: usize = 8;
const ELSEWHERE: &str =
    "Another folder was opened in the meantime, so this conversation was not opened.";

struct Open {
    current: Arc<Chat>,
    /// The one opened first before the others.
    others: Vec<Arc<Chat>>,
}

pub(crate) struct LiveSessionManager {
    open: Mutex<Open>,
    /// Held by whoever opens or closes a chat, or does something to all of them.
    one_at_a_time: tokio::sync::Mutex<()>,
    claims: Claims,
}

/// The answer to a request about a chat that is not open. It must not reach another one instead.
pub(crate) fn chat_closed(state: &Shared) -> Response {
    let message = "This chat is not open in the dashboard any more. Open it again from the list.";
    let body = json!({ "error": "chat_closed", "message": message });
    json_response(state, StatusCode::CONFLICT, body)
}

/// The answer when a chat could not do what a request asked for.
pub(crate) fn chat_failed(state: &Shared, error: &str, message: &str) -> Response {
    let body = json!({ "error": error, "message": message });
    json_response(state, StatusCode::INTERNAL_SERVER_ERROR, body)
}

/// The chat that a request is about. `None` when it names one that is not open, and in the demo.
pub(crate) fn asked_for(state: &Shared, headers: &HeaderMap) -> Option<Arc<Chat>> {
    state.live_manager.as_ref()?.asked_for(headers)
}

/// The saved conversations that are open: for each, the chat's name and whether its agent is at work, waits for the
/// person, or is idle.
pub(crate) async fn saved_ones(state: &Shared) -> HashMap<String, Value> {
    let mut saved = HashMap::new();
    let all = state.live_manager.as_ref().map(|chats| chats.all());
    for chat in all.unwrap_or_default() {
        let guard = chat.inner.lock().await;
        let does = match (&guard.asked, guard.active_turn) {
            (Some(_), _) => "waiting",
            (None, true) => "working",
            (None, false) => "idle",
        };
        if let Some(take_id) = &guard.active_take_id {
            saved.insert(take_id.clone(), json!({ "chat": chat.id, "state": does }));
        }
    }
    saved
}

impl Chat {
    /// Another conversation in the place of this one: the saved one `take_id`, or an empty one.
    pub(crate) async fn open_in_place(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        take_id: Option<String>,
        history: History,
    ) -> Result<(), &'static str> {
        let _io = self.input_lock.lock().await;
        self.open_locked(shared, take_id, history).await
    }

    /// An empty conversation in the place of this one, in another folder. What a page sent before, and what it sends
    /// before it knows, was not written for the agent there.
    async fn begin_again(self: &Arc<Self>, shared: &Arc<Shared>) -> Result<(), &'static str> {
        let _io = self.input_lock.lock().await;
        self.inner.lock().await.bus.refuse_until_anew();
        self.open_locked(shared, None, History::default()).await
    }

    /// The caller holds the `input_lock`. While a history was loaded, somebody can have opened another folder: there it has
    /// no place.
    async fn open_locked(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        take_id: Option<String>,
        history: History,
    ) -> Result<(), &'static str> {
        let folder = history.folder().map(Path::to_path_buf);
        let is_open = |folder: &PathBuf| *folder == shared.current_project();
        if !folder.as_ref().is_none_or(is_open) {
            return Err(ELSEWHERE);
        }
        self.stop_current_child().await;
        let mut guard = self.inner.lock().await;
        guard.history = history.in_place_of(&guard.history);
        guard.is_wide = false;
        // What is in the chat is of that folder, whichever is open by now.
        if folder.is_some_and(|folder| shared.wide_at(&folder).is_some()) {
            guard.keep_to_owner();
        }
        guard.end_turn();
        guard.told.clear();
        guard.active_take_id = take_id.clone();
        guard
            .tell_pages(&event("replaced", json!({"take_id": take_id})))
            .await;
        self.spawn_child_locked(&mut guard, shared, take_id.as_deref())
    }
}

impl LiveSessionManager {
    pub(crate) fn new(
        provider: Option<String>,
        model: Option<String>,
        subagent_provider: Option<String>,
        subagent_model: Option<String>,
    ) -> Self {
        let first = Chat::new(LiveChildState {
            provider,
            model,
            subagent_provider,
            subagent_model,
            orchestrator: "smart".into(),
            ..LiveChildState::default()
        });
        let open = Open {
            current: first,
            others: Vec::new(),
        };
        Self {
            open: Mutex::new(open),
            one_at_a_time: tokio::sync::Mutex::default(),
            claims: Claims::default(),
        }
    }

    fn open(&self) -> MutexGuard<'_, Open> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn current(&self) -> Arc<Chat> {
        self.open().current.clone()
    }

    /// Every open chat, the current one last.
    fn all(&self) -> Vec<Arc<Chat>> {
        let open = self.open();
        let all = open.others.iter().chain([&open.current]);
        all.cloned().collect()
    }

    pub(super) fn open_one(&self, name: &str) -> Option<Arc<Chat>> {
        self.all().into_iter().find(|chat| chat.id == name)
    }

    /// From now on this is the chat of whoever names none.
    fn make_current(&self, chat: &Arc<Chat>) {
        let mut open = self.open();
        open.others.retain(|other| !Arc::ptr_eq(other, chat));
        if !Arc::ptr_eq(&open.current, chat) {
            let before = std::mem::replace(&mut open.current, chat.clone());
            open.others.push(before);
        }
    }

    /// The chat that a request is about. `None` when it names one that is not open.
    pub(crate) fn asked_for(&self, headers: &HeaderMap) -> Option<Arc<Chat>> {
        match headers.get(CHAT_HEADER) {
            Some(name) => self.open_one(name.to_str().ok()?),
            None => Some(self.current()),
        }
    }

    async fn with_take(&self, take_id: &str) -> Option<Arc<Chat>> {
        for chat in self.all() {
            if chat.open_conversation().await.0.as_deref() == Some(take_id) {
                return Some(chat);
            }
        }
        None
    }

    /// Open the saved conversation `saved`, or an empty one, with the settings of the chat that the request names, or of
    /// the current one when that is not open any more. A conversation that is open already is not opened again: two
    /// agents would write to it.
    pub(crate) async fn open_for(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        headers: &HeaderMap,
        saved: Option<(String, History)>,
    ) -> Result<Arc<Chat>, &'static str> {
        let _one = self.one_at_a_time.lock().await;
        let asking = self.asked_for(headers).unwrap_or_else(|| self.current());
        let in_place = !headers.contains_key(CHAT_HEADER);
        let (take_id, history) = saved.unzip();
        if let Some(take_id) = &take_id
            && let Some(chat) = self.with_take(take_id).await
            && !(in_place && Arc::ptr_eq(&chat, &asking))
        {
            self.make_current(&chat);
            return Ok(chat);
        }
        let chat = if in_place {
            asking
        } else if self.all().len() < MAX_OPEN {
            asking.like_this().await
        } else {
            return Err("Too many chats are open and at work. Stop one of them first.");
        };
        chat.open_in_place(shared, take_id, history.unwrap_or_default())
            .await?;
        self.make_current(&chat);
        self.let_go_of_idle();
        Ok(chat)
    }

    /// Close idle chats that no page has open, when there are many. Nobody waits for that.
    pub(super) fn let_go_of_idle(self: &Arc<Self>) {
        if self.open().others.len() < KEPT_OPEN {
            return;
        }
        let chats = self.clone();
        tokio::spawn(async move {
            let _one = chats.one_at_a_time.lock().await;
            let others = chats.open().others.clone();
            let mut over = (others.len() + 1).saturating_sub(KEPT_OPEN);
            for chat in others {
                if over > 0 && chat.close_if_unused().await {
                    let mut open = chats.open();
                    open.others.retain(|other| !Arc::ptr_eq(other, &chat));
                    over -= 1;
                }
            }
        });
    }

    /// Close every chat but the current one, which begins again: the project's folder is another one now. Where its agent
    /// does not start, the page that connects next is told why.
    pub(crate) async fn start_fresh_take(self: &Arc<Self>, shared: &Arc<Shared>) {
        let (chats, shared) = (self.clone(), shared.clone());
        let _ = to_the_end(async move {
            let _one = chats.one_at_a_time.lock().await;
            let others = std::mem::take(&mut chats.open().others);
            join_all(others.iter().map(|chat| chat.close())).await;
            chats.current().begin_again(&shared).await
        })
        .await;
    }

    /// The provider and model for helper agents, from the next start of an agent on.
    pub(crate) async fn set_helper(&self, helper: crate::project_switch::Helper) {
        self.current().set_helper(helper).await;
    }

    /// For every chat: the permission level is one for all of them, and must not be missed by an agent at work.
    pub(crate) async fn update_session_flags(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        gate_mode: Option<String>,
        ultraspeed: bool,
        no_push: bool,
        unplugged: bool,
    ) -> Result<(), &'static str> {
        let (chats, shared) = (self.clone(), shared.clone());
        to_the_end(async move {
            let _one = chats.one_at_a_time.lock().await;
            let all = chats.all();
            let restarts = all.iter().map(|chat| {
                let gate_mode = gate_mode.clone();
                chat.restart_with(&shared, move |guard| {
                    guard.gate_mode = gate_mode;
                    guard.ultraspeed = ultraspeed;
                    guard.no_push = no_push;
                    guard.unplugged = unplugged;
                })
            });
            let restarted: Result<Vec<_>, _> = join_all(restarts).await.into_iter().collect();
            restarted.map(|_| ())
        })
        .await
    }

    pub(crate) async fn update_orchestrator_config(
        &self,
        shared: &Arc<Shared>,
        env: RuntimeOrchEnv,
    ) {
        let _one = self.one_at_a_time.lock().await;
        let all = self.all();
        let updates = all.iter().map(|chat| {
            let env = env.clone();
            chat.update_orchestrator_config(shared, env)
        });
        join_all(updates).await;
    }

    pub(crate) async fn shutdown_graceful(&self) {
        let all = self.all();
        join_all(all.iter().map(|chat| chat.close())).await;
    }

    /// Whether an agent is at work in one of the chats.
    pub(crate) async fn is_at_work(&self) -> bool {
        for chat in self.all() {
            if chat.open_conversation().await.1 {
                return true;
            }
        }
        false
    }

    /// Whose the changes since the beginning of a turn of the conversation `take` are. `ran` is when it began and
    /// ended, in milliseconds since the Unix epoch.
    pub(crate) fn whose(&self, take: &str, ran: &RangeInclusive<u64>) -> Whose {
        self.claims.whose(take, ran)
    }

    /// Keep what the agent of the chat `by` changed, and tell the other chats.
    pub(super) async fn tell_the_others(&self, by: &Arc<Chat>, changed: Changed) {
        let take = by.open_conversation().await.0;
        let take = take.as_deref().unwrap_or(&by.id);
        let files = self.claims.claim(take, changed);
        for chat in self.all() {
            if !Arc::ptr_eq(&chat, by) && !files.is_empty() {
                chat.tell_of_changes(&by.id, &files).await;
            }
        }
    }

    #[cfg(test)]
    pub(crate) async fn open_conversation(&self) -> (Option<String>, bool) {
        self.current().open_conversation().await
    }

    #[cfg(test)]
    pub(crate) async fn set_turn_running_for_test(&self, running: bool) {
        self.current().inner.lock().await.active_turn = running;
    }

    /// Open `take` as the current chat's conversation without starting a child process.
    #[cfg(test)]
    pub(crate) async fn open_take_for_test(&self, provider: &str, model: &str, take: &str) {
        let current = self.current();
        let mut guard = current.inner.lock().await;
        guard.provider = Some(provider.into());
        guard.model = Some(model.into());
        guard.active_take_id = Some(take.into());
    }
}

#[cfg(test)]
#[path = "chats_tests.rs"]
mod tests;
