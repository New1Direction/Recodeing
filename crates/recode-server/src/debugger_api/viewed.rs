//! The conversations that somebody looks at, each with its index.
//!
//! An index is read on by whoever asks it something. While a page follows the conversation, a thread does that instead: it
//! waits for the recording to grow and tells every page what is new. The thread ends with the last page.
//!
//! # Limits
//!
//! - What only the journal has, as when the recording is switched off, is seen when somebody asks, and at the latest
//!   [`WITHOUT_RECORDING`] later while a page follows.

use super::branches::{self, Branches};
use super::look::Slim;
use super::{Answer, Refusal};
use crate::Shared;
use crate::project_fs::project_matches_canonical;
use axum::http::StatusCode;
use recode_core::{Coded, TakeId};
use recode_debugger::index::{Changed, Index, IndexError, Size};
use recode_debugger::trace::{self, Held};
use recode_ffi::{Watch, Woken};
use recode_store::{Store, Take};
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

/// How long the index of a conversation that nobody asks about stays open.
const IDLE: Duration = Duration::from_secs(60);
/// How much of all saved chats is kept in memory for one that somebody looks at, in KiB.
const KEPT_KIB: u32 = 2_048;
/// What is recorded within this time is told together.
const TOGETHER: Duration = Duration::from_millis(50);
/// How long others can have the index in between while much is read.
const GIVE_WAY: Duration = Duration::from_millis(2);
/// How long to wait before a look at whether the process that records is still there.
const WHILE_OPEN: Duration = Duration::from_secs(2);
const WHILE_QUIET: Duration = Duration::from_secs(30);
const WITHOUT_RECORDING: Duration = Duration::from_secs(1);
/// More changed events than this are not told one by one.
const MOST_TOLD: usize = 500;

/// Microseconds since the Unix epoch.
pub(super) fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| {
        u64::try_from(since.as_micros()).unwrap_or(u64::MAX)
    })
}

/// Nothing that a panic could leave half done is behind these locks: the index does each change as one transaction.
pub(super) fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The conversations that somebody looks at, and the branches of conversations that are at work.
#[derive(Default)]
pub(crate) struct Debugger {
    viewed: Mutex<HashMap<TakeId, Arc<Viewed>>>,
    pub(super) branches: Branches,
}

impl Debugger {
    /// Stops the agents that work here, for the end of the dashboard.
    pub(crate) async fn close(&self) {
        self.branches.close().await;
    }
}

#[cfg(test)]
impl Debugger {
    /// How many threads read on.
    pub(super) fn reading(&self) -> usize {
        let viewed = lock(&self.viewed);
        let has_thread = |it: &&Arc<Viewed>| lock(&it.followed).has_thread;
        viewed.values().filter(has_thread).count()
    }
}

pub(super) struct Viewed {
    take: Take,
    store: Store,
    folder: PathBuf,
    index: Mutex<Index>,
    /// Whether there is more to read than has been read.
    is_behind: AtomicBool,
    followed: Mutex<Followed>,
    news: broadcast::Sender<Arc<str>>,
    used: Mutex<Instant>,
    /// Whether it is the chat of a branch, which works in a copy of the project.
    is_branch: bool,
}

#[derive(Default)]
struct Followed {
    pages: usize,
    /// Whether a thread reads on.
    has_thread: bool,
}

/// What a question gets to see.
pub(super) struct Looking<'a> {
    pub index: &'a mut Index,
    pub store: &'a Store,
    pub take: &'a Take,
    pub is_behind: bool,
    /// It is the chat of a branch, which worked in a copy of the project.
    pub is_branch: bool,
}

/// What every page that follows is told.
#[derive(Serialize)]
struct News<'a> {
    now: u64,
    is_behind: bool,
    #[serde(flatten)]
    size: Size,
    /// The events that are new or different. `None` when they are too many to be told.
    changed: Option<Vec<Slim<'a>>>,
}

/// The conversation `take` of the open project.
pub(super) async fn open(state: &Arc<Shared>, take: &str) -> Answer<Arc<Viewed>> {
    open_in(state, take, &state.current_project()).await
}

/// The conversation `take` of `project`, which was open when somebody asked for it.
pub(super) async fn open_in(
    state: &Arc<Shared>,
    take: &str,
    project: &Path,
) -> Answer<Arc<Viewed>> {
    let unknown = || {
        let message = "The open project has no saved chat with this name.";
        Refusal::new(StatusCode::NOT_FOUND, "take_not_found", message)
    };
    let db_path = state.config.db_path.clone().filter(|path| path.exists());
    let db_path = db_path.ok_or_else(|| {
        let message = "Chats are not saved here, so there is nothing to look at.";
        Refusal::new(StatusCode::NOT_FOUND, "not_saved", message)
    })?;
    let id = TakeId::parse(take).map_err(|_| unknown())?;
    let project = project.to_path_buf();
    let known = lock(&state.debugger.viewed).get(&id).cloned();
    let viewed = match known {
        Some(viewed) => {
            let (shared, take) = (Arc::clone(state), viewed.take.clone());
            let whose = blocking(move || Ok(Whose::of(&shared, &take, &project))).await?;
            whose.map(|_| viewed).ok_or_else(unknown)?
        }
        None => {
            let shared = Arc::clone(state);
            let open = move || {
                let whose = |take: &Take| Whose::of(&shared, take, &project);
                Viewed::open(&db_path, &id, whose)
            };
            keep(state, blocking(open).await?.ok_or_else(unknown)?)
        }
    };
    *lock(&viewed.used) = Instant::now();
    Ok(viewed)
}

/// Keep what was opened, unless somebody else was faster.
fn keep(state: &Arc<Shared>, opened: Viewed) -> Arc<Viewed> {
    let id = opened.take.id.clone();
    let mut viewed = lock(&state.debugger.viewed);
    if let Some(known) = viewed.get(&id) {
        return Arc::clone(known);
    }
    let opened = Arc::new(opened);
    viewed.insert(id.clone(), Arc::clone(&opened));
    let state = Arc::downgrade(state);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(IDLE).await;
            let Some(state) = state.upgrade() else { return };
            let mut viewed = lock(&state.debugger.viewed);
            if viewed.get(&id).is_none_or(|it| it.is_idle()) {
                viewed.remove(&id);
                return;
            }
        }
    });
    opened
}

/// How a chat belongs to a project.
enum Whose {
    /// It works in the project's folder.
    Own,
    /// It is a branch of such a one, and works in a copy.
    Branch,
}

impl Whose {
    /// `None` when it does not. Waits for the disk.
    fn of(state: &Shared, take: &Take, project: &Path) -> Option<Self> {
        if belongs(take, project) {
            return Some(Self::Own);
        }
        branches::has(state, take, project).then_some(Self::Branch)
    }
}

fn belongs(take: &Take, project: &Path) -> bool {
    let project = std::fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    let (root, cwd) = (&take.project_root, &take.cwd);
    project_matches_canonical(root, cwd, &project, &mut HashMap::new())
}

/// Runs what waits for a disk or a lock where nothing else has to wait for it.
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Answer<T> + Send + 'static,
) -> Answer<T> {
    let failed = |_| {
        let (status, message) = (StatusCode::INTERNAL_SERVER_ERROR, "The debugger failed.");
        Refusal::new(status, "debugger_failed", message)
    };
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(failed)?
}

impl Viewed {
    /// `None` when there is no such conversation, or `whose` says that it is none of the project's.
    fn open(
        db_path: &Path,
        id: &TakeId,
        whose: impl FnOnce(&Take) -> Option<Whose>,
    ) -> Answer<Option<Self>> {
        let store = Store::open(db_path)?;
        store.keep_at_most(KEPT_KIB)?;
        let folder = recode_debugger::folder(&store, id);
        let (Some(take), Some(folder)) = (store.find_take(id)?, folder) else {
            return Ok(None);
        };
        let Some(whose) = whose(&take) else {
            return Ok(None);
        };
        Ok(Some(Self {
            index: Mutex::new(Index::open(&folder, id)?),
            take,
            store,
            folder,
            is_behind: AtomicBool::new(true),
            followed: Mutex::default(),
            news: broadcast::channel(64).0,
            used: Mutex::new(Instant::now()),
            is_branch: matches!(whose, Whose::Branch),
        }))
    }

    pub(super) fn take(&self) -> &TakeId {
        &self.take.id
    }

    /// Refuses what only makes sense for a chat that works in the project itself.
    pub(super) fn is_no_branch(&self) -> Answer<()> {
        if !self.is_branch {
            return Ok(());
        }
        let message = "This chat is a branch and worked in a copy of the project, so going back or branching off from \
                       it is not possible. Do that in the chat that it comes from.";
        Err(Refusal::new(StatusCode::CONFLICT, "of_a_branch", message))
    }

    fn is_idle(&self) -> bool {
        lock(&self.followed).pages == 0 && lock(&self.used).elapsed() >= IDLE
    }

    /// The index with what was recorded since, unless a thread sees to that.
    fn up_to_date(&self) -> Answer<MutexGuard<'_, Index>> {
        let mut index = lock(&self.index);
        let is_behind = self.is_behind.load(Ordering::Relaxed);
        if is_behind || !lock(&self.followed).has_thread {
            self.read_on(&mut index)?;
        }
        Ok(index)
    }

    /// What `ask` finds in the index, as it is now.
    pub(super) async fn ask<T: Send + 'static>(
        self: Arc<Self>,
        ask: impl FnOnce(&mut Looking<'_>) -> Answer<T> + Send + 'static,
    ) -> Answer<T> {
        blocking(move || {
            let mut index = self.up_to_date()?;
            ask(&mut Looking {
                index: &mut index,
                store: &self.store,
                take: &self.take,
                is_behind: self.is_behind.load(Ordering::Relaxed),
                is_branch: self.is_branch,
            })
        })
        .await
    }

    /// As [`ask`](Self::ask), for what takes long in a long conversation: others can have the index meanwhile. `ask`
    /// is told whether there is more to read.
    pub(super) async fn ask_beside<T: Send + 'static>(
        self: Arc<Self>,
        ask: impl FnOnce(&Index, bool) -> Answer<T> + Send + 'static,
    ) -> Answer<T> {
        blocking(move || {
            let index = self.up_to_date()?;
            let is_behind = self.is_behind.load(Ordering::Relaxed);
            let Some(second) = index.beside()? else {
                return ask(&index, is_behind);
            };
            drop(index);
            ask(&second, is_behind)
        })
        .await
    }

    /// As [`ask`](Self::ask), once everything that was recorded so far has been read.
    pub(super) async fn ask_all<T: Send + 'static>(
        self: Arc<Self>,
        ask: impl FnOnce(&mut Looking<'_>) -> Answer<T> + Send + 'static,
    ) -> Answer<T> {
        blocking(move || {
            loop {
                let mut index = lock(&self.index);
                if self.read_on(&mut index)?.is_behind {
                    // Others can have the index in between.
                    drop(index);
                    thread::sleep(GIVE_WAY);
                    continue;
                }
                return ask(&mut Looking {
                    index: &mut index,
                    store: &self.store,
                    take: &self.take,
                    is_behind: false,
                    is_branch: self.is_branch,
                });
            }
        })
        .await
    }

    /// What was in a file of which the recording has a copy. Waits for the disk.
    pub(super) fn content(&self, held: &Held<'_>) -> Option<Vec<u8>> {
        lock(&self.index).content(held)
    }

    /// Read a part of what is new and tell it.
    fn read_on(&self, index: &mut Index) -> Result<Changed, IndexError> {
        let changed = index.catch_up(&self.store)?;
        let was_behind = self.is_behind.swap(changed.is_behind, Ordering::Relaxed);
        let is_new = changed.too_many || !changed.events.is_empty();
        if (is_new || was_behind != changed.is_behind) && self.news.receiver_count() > 0 {
            let _ = self.news.send(self.told(index, Some(&changed))?);
        }
        Ok(changed)
    }

    /// How far the index is, and what changed in it.
    fn told(&self, index: &Index, changed: Option<&Changed>) -> Result<Arc<str>, IndexError> {
        let few = changed.filter(|it| !it.too_many && it.events.len() <= MOST_TOLD);
        let events = few.map(|it| index.those(&it.events)).transpose()?;
        let news = News {
            now: now(),
            is_behind: self.is_behind.load(Ordering::Relaxed),
            size: index.size()?,
            changed: events
                .as_ref()
                .map(|events| events.iter().map(Slim).collect()),
        };
        let text = serde_json::to_string(&news).map_err(std::io::Error::from)?;
        Ok(text.into())
    }

    /// Tell a page what is new from now on, until it lets go of the first of these.
    pub(super) fn follow(self: &Arc<Self>) -> (Following, broadcast::Receiver<Arc<str>>) {
        let news = self.news.subscribe();
        let mut followed = lock(&self.followed);
        followed.pages += 1;
        if !followed.has_thread {
            let viewed = Arc::clone(self);
            let thread = thread::Builder::new().name("debugger".into());
            // Without a thread, whoever asks reads on.
            followed.has_thread = thread.spawn(move || viewed.keep_up()).is_ok();
        }
        (Following(Arc::clone(self)), news)
    }

    /// Read on whenever something is recorded, for as long as a page follows.
    fn keep_up(&self) {
        let file = self.folder.join(trace::FILE);
        let mut watch = None;
        let mut has_failed = false;
        while self.is_followed() {
            // What happens after this is noticed, also before the wait.
            watch = watch.or_else(|| Watch::open(&file).ok());
            let begun = Instant::now();
            let read = {
                let mut index = lock(&self.index);
                let read = self.read_on(&mut index);
                read.and_then(|changed| Ok((changed.is_behind, index.size()?.is_open)))
            };
            let is_open = match read {
                Ok((true, _)) => {
                    thread::sleep(GIVE_WAY);
                    continue;
                }
                Ok((false, is_open)) => is_open,
                Err(error) => {
                    if !std::mem::replace(&mut has_failed, true) {
                        let said = json!({ "error": error.code(), "message": error.to_string() });
                        let _ = self.news.send(said.to_string().into());
                    }
                    true
                }
            };
            let time = if is_open { WHILE_OPEN } else { WHILE_QUIET };
            match watch.as_ref().map(|watch| watch.wait(time)) {
                None => thread::sleep(WITHOUT_RECORDING),
                Some(Ok(Woken::Changed | Woken::Timeout | Woken::Asked)) => {}
                Some(Ok(Woken::Gone)) => watch = None,
                Some(Err(_)) => {
                    watch = None;
                    thread::sleep(WITHOUT_RECORDING);
                }
            }
            thread::sleep(TOGETHER.saturating_sub(begun.elapsed()));
        }
    }

    /// Whether a page still follows. When none does, the thread that asks has to end.
    fn is_followed(&self) -> bool {
        let mut followed = lock(&self.followed);
        followed.has_thread = followed.pages > 0;
        followed.has_thread
    }

    /// What a page is told first.
    pub(super) async fn first_news(self: Arc<Self>) -> Answer<Arc<str>> {
        blocking(move || Ok(self.told(&lock(&self.index), None)?)).await
    }
}

/// A page that follows a conversation.
pub(super) struct Following(Arc<Viewed>);

impl Drop for Following {
    fn drop(&mut self) {
        lock(&self.0.followed).pages -= 1;
        *lock(&self.0.used) = Instant::now();
    }
}
