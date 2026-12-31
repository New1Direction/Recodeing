//! Branches of a chat: going on from an earlier step in other ways, each in a copy of the project of its own.
//!
//! The person picks a step, writes up to [`group::MOST`] instructions, and names one limit for what all of them may spend.
//! Then a few agents at a time work, each in its own folder and its own chat. The person compares what they made and
//! brings one of them into the project.
//!
//! | Part | What it does |
//! | --- | --- |
//! | [`plan`] | Finds the decision that a step belongs to, and says what a fork there would be |
//! | [`begin`] | Says what a fork at a step would be, and begins a group |
//! | [`again`] | Stops branches, has some try again, and deletes a group |
//! | [`group`], [`file`](mod@file) | What a group is, what it may spend, and where that is written down |
//! | [`price`] | The most that a request of a branch can cost |
//! | [`queue`] | Starts the branches of a group when there is room, and sees to it that they end |
//! | [`agent`], [`said`] | One branch at work: its folder, its chat, its agent and what that says |
//! | [`check`] | The project's check on what a branch made |
//! | [`strays`] | Ends what the commands of a branch left running |
//! | [`tidy`] | Sees once a day to what nobody looks at any more |
//! | [`numbers`] | What a branch does and has used, from the index of its chat |
//! | [`live`] | Tells the page what is new |
//! | [`compare`] | How the branches differ, and bringing one into the project |
//!
//! The files themselves are the work of [`crate::changes_api::branch`].
//!
//! # Limits
//!
//! - An agent of a branch works without a person: it can change the files of its copy and run commands in the sandbox
//!   without the network. What needs more is refused.
//! - The folder of a branch whose agent is done is gone. What it made is kept until its group is deleted. The folder of one
//!   that failed or was stopped stays for a week, so that it can go on.
//! - A check sees only what is kept of a branch, and not what its agent built or installed where Git ignores it.
//! - The chats of the branches stay when a group is deleted.
//! - Another Recodeing on the same data folder shows the group, and cannot stop it.

mod again;
mod agent;
mod begin;
mod check;
mod compare;
mod file;
mod group;
mod live;
mod numbers;
mod plan;
mod price;
mod queue;
mod said;
mod strays;
pub(super) mod tidy;

use super::back::Said;
use super::viewed::{lock, now};
use super::{Answer, Refusal};
use crate::changes_api::to_the_end;
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
pub(crate) use compare::went_back;
use group::{Group, Waits};
use queue::AtWork;
use recode_core::TakeId;
use recode_store::Take;
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// How often is looked whether everything has ended.
const LOOK: Duration = Duration::from_millis(25);
/// Less than this free on the disk is not enough for another branch, in bytes.
const LEAST_FREE: u64 = 2 * 1024 * 1024 * 1024;

pub(super) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(
            "/api/debugger/threads/{take}/fork/{event}",
            get(begin::fork),
        )
        .route(
            "/api/debugger/threads/{take}/fork/{event}/price",
            get(begin::price),
        )
        .route(
            "/api/debugger/threads/{take}/branches",
            get(live::groups).post(begin::begin),
        )
        .route(
            "/api/debugger/threads/{take}/branches/live",
            get(live::live),
        )
        .route("/api/debugger/branches/{group}/stop", post(again::stop))
        .route("/api/debugger/branches/{group}/again", post(again::again))
        .route("/api/debugger/branches/{group}", delete(again::remove))
        .route(
            "/api/debugger/branches/{group}/{n}/changes",
            get(compare::changes),
        )
        .route(
            "/api/debugger/branches/{group}/{n}/change",
            get(compare::change),
        )
        .route(
            "/api/debugger/branches/{group}/{n}/apply",
            get(compare::preview).post(compare::apply),
        )
}

/// The groups that this dashboard works on.
pub(super) struct Branches {
    at_work: Mutex<HashMap<String, Arc<AtWork>>>,
    /// Goes up whenever something about a branch is new.
    news: Arc<watch::Sender<u64>>,
    is_closing: AtomicBool,
    rules: Mutex<Rules>,
    /// When somebody last saw to all of them.
    tidied: Mutex<Option<Instant>>,
}

/// What holds for every branch.
#[derive(Clone, Copy)]
struct Rules {
    /// How long one may work.
    longest: Duration,
    /// How soon a group that waits for room looks again.
    look_again: Duration,
    /// What this computer is short of for one more, when its files are in this folder.
    short_of: fn(&Path) -> Option<Waits>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            longest: Duration::from_secs(45 * 60),
            look_again: Duration::from_secs(3),
            short_of,
        }
    }
}

/// What the system does not say stands in nobody's way.
fn short_of(folder: &Path) -> Option<Waits> {
    use recode_ffi::Pressure;
    let pressure = recode_ffi::memory().and_then(|memory| memory.pressure);
    if matches!(pressure, Some(Pressure::Warning | Pressure::Critical)) {
        return Some(Waits::Memory);
    }
    let disk = rustix::fs::statvfs(folder).ok()?;
    (disk.f_bavail.saturating_mul(disk.f_frsize) < LEAST_FREE).then_some(Waits::Disk)
}

impl Default for Branches {
    fn default() -> Self {
        Self {
            at_work: Mutex::default(),
            news: Arc::new(watch::Sender::new(0)),
            is_closing: AtomicBool::new(false),
            rules: Mutex::default(),
            tidied: Mutex::default(),
        }
    }
}

impl Branches {
    fn rules(&self) -> Rules {
        *lock(&self.rules)
    }

    fn is_closing(&self) -> bool {
        self.is_closing.load(Ordering::SeqCst)
    }

    /// The group `id`, when this dashboard works on it.
    fn at_work(&self, id: &str) -> Option<Arc<AtWork>> {
        lock(&self.at_work).get(id).cloned()
    }

    fn tell(&self) {
        self.news.send_modify(|count| *count += 1);
    }

    /// Stops everything, for the end of the dashboard, and returns when that is done. What was at work can be started
    /// again later.
    pub(super) async fn close(&self) {
        self.is_closing.store(true, Ordering::SeqCst);
        loop {
            let left: Vec<_> = lock(&self.at_work).values().cloned().collect();
            let left = left.iter().filter(|group| group.stop_for_the_end());
            if left.count() == 0 {
                return;
            }
            tokio::time::sleep(LOOK).await;
        }
    }
}

#[cfg(test)]
impl Branches {
    /// Has every group find that this computer is short of something: `memory`, `disk` or nothing.
    pub(super) fn is_short_of(&self, what: Option<&str>) {
        let mut rules = lock(&self.rules);
        rules.short_of = match what {
            None => |_| None,
            Some("disk") => |_| Some(Waits::Disk),
            Some(_) => |_| Some(Waits::Memory),
        };
        rules.look_again = Duration::from_millis(20);
    }

    pub(super) fn works_at_most(&self, longest: Duration) {
        lock(&self.rules).longest = longest;
    }

    /// How many groups this dashboard works on.
    pub(super) fn count(&self) -> usize {
        lock(&self.at_work).len()
    }
}

/// Where Recodeing's own files are.
fn data(state: &Shared) -> Answer<PathBuf> {
    let dirs = state.resolve_dirs().ok_or_else(|| {
        let message = "Recodeing's folder is not known: HOME is not set.";
        Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "no_data_folder", message)
    })?;
    // An agent is told the way without links, and a chat is found by it.
    Ok(std::fs::canonicalize(&dirs.data).unwrap_or(dirs.data))
}

fn no_group() -> Refusal {
    let message = "The open project has no such group of branches.";
    Refusal::new(StatusCode::NOT_FOUND, "group_not_found", message)
}

fn no_branch() -> Refusal {
    let message = "This group has no branch with this number.";
    Refusal::new(StatusCode::NOT_FOUND, "branch_not_found", message)
}

fn canonical(folder: &Path) -> PathBuf {
    std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf())
}

/// The groups of the chat `take` of `project`, the newest first. Waits for the disk.
fn groups_of(state: &Shared, project: &Path, take: &TakeId) -> Answer<Vec<Group>> {
    let (data, project) = (data(state)?, canonical(project));
    let ids = file::ids(&data);
    let found = ids.iter().filter_map(|id| read(state, &data, id));
    let mut found: Vec<Group> = found
        .filter(|group| group.take == *take && group.project == project)
        .collect();
    found.sort_by(|one, other| (other.made_ms, &other.id).cmp(&(one.made_ms, &one.id)));
    Ok(found)
}

/// The group `id`, when it belongs to `project`. Waits for the disk.
fn group_of(state: &Shared, project: &Path, id: &str) -> Answer<Group> {
    let group = read(state, &data(state)?, id).ok_or_else(no_group)?;
    match group.project == canonical(project) {
        true => Ok(group),
        false => Err(no_group()),
    }
}

/// The group `id` as it is now. When it says that something works on it and nobody does, that is over.
fn read(state: &Shared, data: &Path, id: &str) -> Option<Group> {
    if let Some(at_work) = state.debugger.branches.at_work(id) {
        return Some(at_work.now());
    }
    let folder = file::folder(data, id)?;
    let group = file::read(&folder)?;
    if group.has_ended() {
        return Some(group);
    }
    match file::hold(&folder, Duration::ZERO) {
        Ok(Some(held)) => Some(left_over(state, &folder, &held)?),
        // It is at work elsewhere.
        Ok(None) => Some(group),
        Err(_) => {
            let mut group = group;
            group.interrupt(|take| cost_of(state, take));
            Some(group)
        }
    }
}

/// What the chat `take` has cost, when that is known. Nothing of it is at work.
fn cost_of(state: &Shared, take: &TakeId) -> Option<u64> {
    let database = state.config.db_path.as_deref()?;
    agent::known(&agent::spent(database, take).ok()?)
}

/// The group in `folder`, which nobody works on while `_held` is there.
fn left_over(state: &Shared, folder: &Path, _held: &File) -> Option<Group> {
    // It may have come further since somebody looked.
    let mut group = file::read(folder)?;
    if !group.has_ended() {
        // Who worked on it was killed, and what its agents and checks had started can still be there.
        file::copies(folder)
            .iter()
            .for_each(|copy| strays::end_now(copy));
        group.interrupt(|take| cost_of(state, take));
        group.left_ms = Some(now() / 1_000);
        if let Err(error) = file::save(folder, &group) {
            tracing::warn!(%error, "the end of a group of branches is not written down");
        }
    }
    Some(group)
}

/// Whether `take` is the chat of a branch of a chat of `project`. Waits for the disk.
pub(super) fn has(state: &Shared, take: &Take, project: &Path) -> bool {
    let Ok(data) = data(state) else { return false };
    let below = Path::new(&take.project_root).strip_prefix(file::all(&data));
    let id = below.ok().and_then(|below| below.iter().next()?.to_str());
    let group = id.and_then(|id| read(state, &data, id));
    group.is_some_and(|group| {
        let mut branches = group.branches.iter();
        group.project == canonical(project)
            && branches
                .any(|it| it.take.as_ref() == Some(&take.id) || it.earlier.contains(&take.id))
    })
}

/// Answers a question of the dashboard's owner.
async fn answered(
    state: &Arc<Shared>,
    headers: &HeaderMap,
    work: impl Future<Output = Result<Said, Said>>,
) -> Response {
    if !api_authenticated(headers, state, false) {
        return status_response(state, StatusCode::FORBIDDEN);
    }
    let (status, said) = work.await.unwrap_or_else(|refused| refused);
    json_response(state, status, said)
}

/// Does what the dashboard's owner asks for, also when the page is closed meanwhile.
async fn done(
    state: &Arc<Shared>,
    headers: &HeaderMap,
    work: impl Future<Output = Result<Said, Said>> + Send + 'static,
) -> Response {
    if !api_authenticated(headers, state, true) {
        return status_response(state, StatusCode::FORBIDDEN);
    }
    let work = async { work.await.unwrap_or_else(|refused| refused) };
    let (status, said) = to_the_end(work).await;
    json_response(state, status, said)
}

/// Runs what waits for a disk or a lock where nothing else has to wait for it.
async fn blocking<T: Send + 'static>(
    state: &Arc<Shared>,
    work: impl FnOnce(&Arc<Shared>) -> Answer<T> + Send + 'static,
) -> Answer<T> {
    let state = Arc::clone(state);
    super::viewed::blocking(move || work(&state)).await
}

/// What another part of the dashboard answers with, as a sentence.
fn sentence((_, said): Said) -> String {
    let message = said["message"].as_str();
    message.unwrap_or("Something went wrong.").to_owned()
}
