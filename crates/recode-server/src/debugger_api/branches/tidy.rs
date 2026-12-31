//! What the branches leave on the disk and running, when nobody looks at them any more.
//!
//! A branch that failed or was stopped keeps its copy of the project, so that it can go on. After a week the copy goes. All
//! else stays until its group is deleted: its chat, what it changed and what it cost.
//!
//! # Limits
//!
//! - A copy in which something changed after its branch ended stays with the group, because somebody may work in it. For a
//!   group whose dashboard was killed that counts from when somebody noticed.
//! - So does a copy that cannot be looked through.
//! - What a group left that nobody works on is seen to while a dashboard runs, a minute after its start and then once a
//!   day.

use super::file;
use super::group::Group;
use super::{data, lock, now, read};
use crate::Shared;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long the copy of a branch stays that did not end by itself.
const KEPT_MS: u64 = 7 * 24 * 60 * 60 * 1_000;

/// Sees to the groups when nobody did for a day. `None` when it is not time yet.
pub(crate) fn tidy_when_due(state: &Arc<Shared>) -> Option<JoinHandle<()>> {
    let mut tidied = lock(&state.debugger.branches.tidied);
    if tidied.is_some_and(|last| last.elapsed() < EVERY) {
        return None;
    }
    *tidied = Some(Instant::now());
    let state = Arc::clone(state);
    Some(tokio::task::spawn_blocking(move || {
        tidy(&state, now() / 1_000);
    }))
}

/// Sees to all groups, as of `now_ms`. Waits for the disk.
pub(in crate::debugger_api) fn tidy(state: &Shared, now_ms: u64) {
    let Ok(data) = data(state) else { return };
    let half_deleted = file::half_deleted(&file::all(&data));
    half_deleted.into_iter().for_each(file::discard);
    for id in file::ids(&data) {
        let branches = &state.debugger.branches;
        if branches.is_closing() {
            return;
        }
        // Reading one that a killed dashboard left also ends what still runs of it.
        let group = read(state, &data, &id).filter(Group::has_ended);
        if let (Some(folder), Some(group), None) =
            (file::folder(&data, &id), group, branches.at_work(&id))
        {
            tidy_one(&folder, &group, now_ms);
        }
    }
}

fn tidy_one(folder: &Path, group: &Group, now_ms: u64) {
    let scraps = file::scraps(folder);
    // Looked at before the group is held, because it can take a while.
    let numbers = group.branches.iter().map(|branch| branch.n);
    let old: Vec<(u32, u64)> = numbers
        .filter_map(|n| Some((n, over(folder, group, n)?)))
        .filter(|(n, since)| {
            let is_old = now_ms.saturating_sub(*since) >= KEPT_MS;
            is_old && file::is_as_it_was(&folder.join(n.to_string()), *since)
        })
        .collect();
    if scraps.is_empty() && old.is_empty() {
        return;
    }
    // While it is held nobody goes on with it, and it may have come further since it was looked at.
    let Ok(Some(_held)) = file::hold(folder, Duration::ZERO) else {
        return;
    };
    let Some(mut group) = file::read(folder).filter(Group::has_ended) else {
        return;
    };
    scraps.into_iter().for_each(file::discard);
    let old = old.into_iter();
    let gone: Vec<u32> = old
        .filter(|(n, since)| over(folder, &group, *n) == Some(*since))
        .map(|(n, _)| n)
        .collect();
    if gone.is_empty() {
        return;
    }
    for n in &gone {
        if let Some(branch) = group.branch_mut(*n) {
            branch.folder = None;
        }
    }
    // Written down first, so that nobody goes on in half of a copy.
    match file::save(folder, &group) {
        Ok(()) => {
            let copies = gone.iter().map(|n| folder.join(n.to_string()));
            copies.for_each(file::discard);
        }
        Err(error) => tracing::warn!(%error, "the copy of a branch stays on the disk"),
    }
}

/// Since when the branch `n`, which has a copy of its own in `folder`, is over.
fn over(folder: &Path, group: &Group, n: u32) -> Option<u64> {
    let branch = group.branch(n)?;
    let own = branch.folder.as_deref()?.parent()?;
    let is_own = own == folder.join(n.to_string());
    is_own.then(|| branch.ended_ms.or(group.left_ms)).flatten()
}
