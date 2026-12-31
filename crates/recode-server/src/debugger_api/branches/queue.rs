//! The queue of a group: a few branches at a time, and none while the computer is short of something.
//!
//! One task looks after a group while something of it waits or works. It holds the group's lock, so that another
//! Recodeing on the same data folder leaves it alone.
//!
//! # Limits
//!
//! - A group waits for the agents of other parts of the dashboard too: all of them share the same few places.
//! - Room is looked at before a branch starts. One that is at work goes on when the computer gets short of memory.

use super::group::{Branch, Files, Group, GroupState, Start, State, Waits};
use super::{agent, file, sentence};
use crate::Shared;
use crate::changes_api::branch::{Begin, Of, begin, lay_out};
use crate::debugger_api::back::recorded;
use crate::debugger_api::viewed::{self, lock};
use crate::stop_signal::StopSignal;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, OwnedSemaphorePermit, watch};
use tokio::task::{Id, JoinSet};

const NOT_SAVED: &str = "What this branch is at could not be written down, so it was not started";
const BROKEN: &str = "Recodeing itself went wrong here, so this branch was given up.";

/// A group that this dashboard works on.
pub(super) struct AtWork {
    pub folder: PathBuf,
    held: File,
    group: Mutex<Now>,
    /// Tells each branch at work to stop.
    stops: Mutex<HashMap<u32, Arc<StopSignal>>>,
    /// Something changed that the queue does not know of itself.
    changed: Notify,
    news: Arc<watch::Sender<u64>>,
}

struct Now {
    group: Group,
    /// Nobody works on it any more. It is only here because it could not be written down.
    is_over: bool,
}

/// What the queue does next.
enum Next {
    Start(u32),
    /// As many as may are at work.
    Wait,
    Over,
}

impl AtWork {
    /// For a group whose file is `held`.
    pub fn new(folder: PathBuf, held: File, group: Group, news: Arc<watch::Sender<u64>>) -> Self {
        Self {
            folder,
            held,
            group: Mutex::new(Now {
                group,
                is_over: false,
            }),
            stops: Mutex::default(),
            changed: Notify::new(),
            news,
        }
    }

    pub fn now(&self) -> Group {
        lock(&self.group).group.clone()
    }

    /// Changes the group and writes it down. An error says that it is not on the disk. Here it is as `change` left it.
    pub fn change<T>(&self, change: impl FnOnce(&mut Group) -> T) -> io::Result<T> {
        let mut now = lock(&self.group);
        let done = change(&mut now.group);
        let saved = file::save(&self.folder, &now.group);
        drop(now);
        self.news.send_modify(|count| *count += 1);
        saved.map(|()| done)
    }

    /// As [`change`](Self::change), when it goes on all the same.
    pub fn note(&self, change: impl FnOnce(&mut Group)) {
        if let Err(error) = self.change(change) {
            tracing::warn!(%error, "what a group of branches is at is not written down");
        }
    }

    /// Shows something that need not be written down.
    pub fn show(&self, change: impl FnOnce(&mut Group)) {
        let mut now = lock(&self.group);
        let before = now.group.clone();
        change(&mut now.group);
        let is_new = now.group != before;
        drop(now);
        if is_new {
            self.news.send_modify(|count| *count += 1);
        }
    }

    pub fn branch(&self, n: u32, change: impl FnOnce(&mut Branch)) {
        self.note(|group| {
            if let Some(branch) = group.branch_mut(n) {
                change(branch);
            }
        });
    }

    /// Changes the group while the queue still works on it, and has the queue look at it again. `None` when it does not
    /// work any more.
    pub fn ask<T>(&self, change: impl FnOnce(&mut Group) -> T) -> Option<T> {
        let mut now = lock(&self.group);
        if now.is_over {
            return None;
        }
        let done = change(&mut now.group);
        if let Err(error) = file::save(&self.folder, &now.group) {
            tracing::warn!(%error, "what a group of branches is at is not written down");
        }
        drop(now);
        self.news.send_modify(|count| *count += 1);
        self.changed.notify_one();
        Some(done)
    }

    /// Has the branch `n` stop, or all of them. One that only waits is stopped at once.
    pub fn stop(&self, n: Option<u32>) {
        let is_meant = |branch: u32| n.is_none_or(|n| n == branch);
        self.ask(|group| {
            for branch in &mut group.branches {
                if is_meant(branch.n) && branch.state == State::Waiting {
                    branch.state = State::Stopped;
                }
            }
        });
        for (branch, stop) in lock(&self.stops).iter() {
            if is_meant(*branch) {
                stop.stop();
            }
        }
    }

    /// Whether something still has to end before the dashboard can.
    pub fn stop_for_the_end(&self) -> bool {
        if lock(&self.group).is_over {
            return false;
        }
        for stop in lock(&self.stops).values() {
            stop.stop();
        }
        self.changed.notify_one();
        true
    }

    /// The folder that the copies are made from.
    pub fn start(&self) -> PathBuf {
        let name = self.name();
        self.folder.join("start").join(name)
    }

    /// Where the branch `n` works.
    pub fn place(&self, n: u32) -> PathBuf {
        self.folder.join(n.to_string()).join(self.name())
    }

    /// Where the branch `n` is checked.
    pub fn place_to_check(&self, n: u32) -> PathBuf {
        self.folder.join(format!("{n}.check")).join(self.name())
    }

    /// Of the project's folder, which programs show and take for the name of the project.
    fn name(&self) -> OsString {
        let now = lock(&self.group);
        let name = now.group.project.file_name();
        name.map_or_else(|| OsString::from("project"), OsString::from)
    }

    /// Another way to hold the group's lock, for what looks after an agent.
    pub fn share_lock(&self) -> io::Result<File> {
        self.held.try_clone()
    }

    /// What there is to do. When that is nothing, it is over from here on.
    fn next(&self) -> Next {
        let mut now = lock(&self.group);
        let branches = &now.group.branches;
        let at_work = branches.iter().filter(|it| it.state.is_at_work()).count();
        let next = branches.iter().find(|it| it.state == State::Waiting);
        match next.map(|branch| branch.n) {
            Some(n) if at_work < now.group.at_once => Next::Start(n),
            None if at_work == 0 => {
                now.is_over = true;
                Next::Over
            }
            _ => Next::Wait,
        }
    }

    /// Gives the branch `n` its share, when it still waits and there is enough for it.
    fn take_on(&self, n: u32, now: u64) -> Option<Arc<StopSignal>> {
        let stop = Arc::new(StopSignal::default());
        lock(&self.stops).insert(n, Arc::clone(&stop));
        let taken = self.change(|group| {
            group.waits = None;
            group.state = GroupState::Working;
            let waits = group.branch(n).map(|branch| branch.state) == Some(State::Waiting);
            waits && group.take_on(n, now) == Start::Now
        });
        let is_taken = match taken {
            Ok(is_taken) => is_taken,
            // Nothing that costs money starts when nobody would know of it after a crash.
            Err(error) => {
                self.branch(n, |branch| {
                    branch.state = State::Failed;
                    (branch.share_micro_usd, branch.limit_micro_usd) = (None, None);
                    branch.error = Some(format!("{NOT_SAVED}: {error}."));
                });
                false
            }
        };
        if !is_taken {
            lock(&self.stops).remove(&n);
        }
        is_taken.then_some(stop)
    }

    /// The branch `n` was let go of without an end, as when the program that looked after it broke.
    fn give_up(&self, n: u32) {
        lock(&self.stops).remove(&n);
        let is_left = |group: &Group| {
            let branch = group.branch(n);
            branch.is_some_and(|branch| branch.state.is_at_work())
        };
        if is_left(&self.now()) {
            self.branch(n, |branch| {
                branch.state = State::Failed;
                branch.error = Some(BROKEN.to_owned());
                branch.ended_ms = Some(crate::debugger_api::viewed::now() / 1_000);
            });
        }
    }
}

/// Works on a group until nothing of it waits or works any more.
pub(super) fn look_after(state: &Arc<Shared>, at_work: Arc<AtWork>) {
    let state = Arc::clone(state);
    let id = at_work.now().id;
    lock(&state.debugger.branches.at_work).insert(id.clone(), Arc::clone(&at_work));
    state.debugger.branches.tell();
    tokio::spawn(async move {
        let mut queue = Queue {
            state: &state,
            at_work: &at_work,
            tasks: JoinSet::new(),
            numbers: HashMap::new(),
            start: None,
        };
        // What is left from an earlier time may be half of what it was to be.
        file::discard(at_work.folder.join("start"));
        let numbers = at_work.now().branches.into_iter().map(|branch| branch.n);
        let checked = numbers.map(|n| at_work.place_to_check(n));
        for left in checked.filter_map(|place| Some(place.parent()?.to_path_buf())) {
            file::discard(left);
        }
        queue.run().await;
        file::discard(at_work.folder.join("start"));
        let saved = at_work.change(|group| {
            group.state = match (&group.error, group.has_begun) {
                (Some(_), false) if group.ended() != GroupState::Interrupted => GroupState::Failed,
                _ => group.ended(),
            };
            group.waits = None;
        });
        let _ = at_work.held.unlock();
        let mut all = lock(&state.debugger.branches.at_work);
        let is_own = |own: &Arc<AtWork>| Arc::ptr_eq(own, &at_work);
        // What is not on the disk is shown from here.
        if saved.is_ok() && all.get(&id).is_some_and(is_own) {
            all.remove(&id);
        }
        drop(all);
        state.debugger.branches.tell();
    });
}

struct Queue<'a> {
    state: &'a Arc<Shared>,
    at_work: &'a Arc<AtWork>,
    tasks: JoinSet<()>,
    /// Which branch each task works on.
    numbers: HashMap<Id, u32>,
    /// Whether the folder that the copies are made from is there. `None` until somebody needed it.
    start: Option<bool>,
}

impl Queue<'_> {
    async fn run(&mut self) {
        loop {
            while let Some(ended) = self.tasks.try_join_next_with_id() {
                self.has_ended(ended);
            }
            if self.state.debugger.branches.is_closing() {
                self.at_work.note(|group| {
                    for branch in &mut group.branches {
                        if branch.state == State::Waiting {
                            branch.state = State::Interrupted;
                        }
                    }
                });
            }
            match self.at_work.next() {
                Next::Over => return,
                Next::Wait => self.wait(None).await,
                Next::Start(n) => self.start(n).await,
            }
        }
    }

    fn has_ended(&mut self, ended: Result<(Id, ()), tokio::task::JoinError>) {
        let id = match &ended {
            Ok((id, ())) => *id,
            Err(error) => error.id(),
        };
        if let Some(n) = self.numbers.remove(&id) {
            self.at_work.give_up(n);
        }
    }

    /// Waits until a branch ended or somebody asked for something, or until it is time to look again.
    async fn wait(&mut self, look_again: Option<std::time::Duration>) {
        let time = async {
            match look_again {
                Some(time) => tokio::time::sleep(time).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some(ended) = self.tasks.join_next_with_id() => self.has_ended(ended),
            () = self.at_work.changed.notified() => {}
            () = time => {}
        }
    }

    async fn start(&mut self, n: u32) {
        let group = self.at_work.now();
        match group.can_start(n) {
            Start::Now => {}
            Start::Later => {
                self.at_work.show(|group| group.waits = Some(Waits::Limit));
                return self.wait(None).await;
            }
            // Without a place and without files: it only gets to know that.
            Start::Never => {
                self.at_work.take_on(n, viewed::now() / 1_000);
                return;
            }
        }
        let goes_on = group.branch(n).is_some_and(|it| it.goes_on);
        let is_missing = match goes_on {
            // Its check needs a copy too. It can work without one.
            true => group.check.is_some() && self.start.is_none(),
            false => self.start != Some(true),
        };
        if is_missing {
            let made = prepare(self.state, self.at_work).await;
            self.start = Some(made.is_ok());
            if let Err(why) = made {
                file::discard(self.at_work.folder.join("start"));
                self.cannot_start(&why);
            }
            // Somebody may have stopped them meanwhile.
            return;
        }
        let Some(permit) = self.place().await else {
            return;
        };
        let rules = self.state.debugger.branches.rules();
        if let Some(waits) = (rules.short_of)(&self.at_work.folder) {
            drop(permit);
            self.at_work.show(|group| group.waits = Some(waits));
            return self.wait(Some(rules.look_again)).await;
        }
        let Some(stop) = self.at_work.take_on(n, viewed::now() / 1_000) else {
            return;
        };
        let (state, at_work) = (Arc::clone(self.state), Arc::clone(self.at_work));
        let task = self.tasks.spawn(async move {
            agent::work(&state, &at_work, n, &stop).await;
            drop(permit);
        });
        self.numbers.insert(task.id(), n);
    }

    /// One of the places for agents of this dashboard. `None` when something else happened while there was none.
    async fn place(&mut self) -> Option<OwnedSemaphorePermit> {
        let places = Arc::clone(&self.state.agent_run_semaphore);
        if let Ok(permit) = Arc::clone(&places).try_acquire_owned() {
            return Some(permit);
        }
        self.at_work.show(|group| group.waits = Some(Waits::Room));
        tokio::select! {
            permit = places.acquire_owned() => permit.ok(),
            () = self.wait(None) => None,
        }
    }

    /// None of those that need the files at the start can begin.
    fn cannot_start(&self, why: &str) {
        self.at_work.note(|group| {
            group.error = Some(why.to_owned());
            for branch in &mut group.branches {
                if branch.state == State::Waiting && !branch.goes_on {
                    branch.state = State::Failed;
                    branch.error = Some(why.to_owned());
                }
            }
        });
    }
}

/// Makes the folder that the branches are copied from.
async fn prepare(state: &Arc<Shared>, at_work: &AtWork) -> Result<(), String> {
    let group = at_work.now();
    at_work.show(|group| {
        if !group.branches.iter().any(|it| it.state.is_at_work()) {
            group.state = GroupState::Preparing;
        }
    });
    let of = Of {
        state,
        project: &group.project,
        group: &group.id,
    };
    if !group.has_begun {
        let from = from(state, &group).await?;
        let missing = begin(of, from).await.map_err(sentence)?;
        // Of the others the project still has what was in them, so the person was told that they stay behind.
        let lost: Vec<&Path> = missing
            .iter()
            .filter(|file| !file.is_there)
            .map(|file| file.path.as_path())
            .collect();
        if !lost.is_empty() && !group.with_gaps {
            return Err(missed(&lost));
        }
        let names = missing.iter().map(|file| file.path.display().to_string());
        let names: Vec<String> = names.collect();
        let saved = at_work.change(|group| {
            group.is_exact &= lost.is_empty();
            group.missing = names;
            group.has_begun = true;
        });
        saved.map_err(not_written)?;
    }
    let along = lay_out(of, &at_work.start()).await.map_err(sentence)?;
    let saved = at_work.change(|group| {
        group.along = along;
        group.error = None;
    });
    saved.map_err(not_written)
}

async fn from(state: &Arc<Shared>, group: &Group) -> Result<Begin, String> {
    if group.files == Files::Now {
        return Ok(Begin::Now);
    }
    let recorded = async {
        let viewed = viewed::open_in(state, group.take.as_str(), &group.project).await?;
        recorded(viewed, group.event).await
    };
    let recorded = recorded.await.map_err(|refusal| refusal.message)?;
    Ok(Begin::Then(Box::new(recorded)))
}

fn not_written(error: io::Error) -> String {
    format!("The files that the branches begin with could not be written: {error}.")
}

fn missed(missing: &[&Path]) -> String {
    let names = missing
        .iter()
        .take(3)
        .map(|path| path.display().to_string());
    let names = names.collect::<Vec<_>>().join(", ");
    format!(
        "Files changed while the branches were made, and there is no copy of how they were ({}): {names}. Start them \
         again, or without those files.",
        missing.len()
    )
}
