//! What the person asks of a group that there is: a stop, another try of some branches, and its end.
//!
//! # Limits
//!
//! - Nothing here waits for an agent for long. A stop is answered when the branch has ended or a few seconds later.
//! - A chat whose cost nobody knows cannot go on, because `recode` holds it to no limit then. That is so when its agent was
//!   ended in the middle of a request. Such a branch can only begin afresh.

use super::super::viewed;
use super::super::{Answer, Refusal, clean};
use super::agent::{UNKNOWN_COST, known, spent};
use super::begin::{cannot_write, closing, not_agreed, wanted};
use super::file::{self, PATIENCE};
use super::group::{Branch, Group, GroupState, State as Is};
use super::queue::{AtWork, look_after};
use super::{blocking, cost_of, data, done, group_of, no_branch, no_group};
use crate::Shared;
use crate::changes_api::branch::{Of, forget};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;
use std::path::Path as FilePath;
use std::sync::Arc;
use std::time::Duration;

/// How long the answer to a stop waits for the end.
const TO_STOP: Duration = Duration::from_secs(6);
const LOOK: Duration = Duration::from_millis(50);

const STAYS: &str = "The chats of the branches are still saved, with what they cost.";

fn elsewhere() -> Refusal {
    let message = "Another Recodeing works on these branches. Stop them there.";
    Refusal::new(StatusCode::CONFLICT, "still_working", message)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WantedStop {
    #[serde(default)]
    branch: Option<u32>,
}

pub(super) async fn stop(
    State(state): State<Arc<Shared>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let shared = Arc::clone(&state);
    let work = async move {
        let wanted: WantedStop = wanted(&body, "The request has `branch`, a number or null.")?;
        let project = shared.current_project();
        let named = id.clone();
        let group = blocking(&shared, move |state| group_of(state, &project, &named)).await?;
        if wanted.branch.is_some_and(|n| group.branch(n).is_none()) {
            return Err(no_branch().into());
        }
        let Some(at_work) = shared.debugger.branches.at_work(&id) else {
            return match group.has_ended() {
                true => Ok((StatusCode::OK, clean(&group.shown())?)),
                false => Err(elsewhere().into()),
            };
        };
        at_work.stop(wanted.branch);
        let is_over = || {
            let group = at_work.now();
            let mut meant = group.branches.iter();
            let is_meant = |branch: &Branch| wanted.branch.is_none_or(|n| n == branch.n);
            let is_left = meant.any(|branch| is_meant(branch) && !branch.state.has_ended());
            !is_left && (wanted.branch.is_some() || shared.debugger.branches.at_work(&id).is_none())
        };
        let until = tokio::time::Instant::now() + TO_STOP;
        while !is_over() && tokio::time::Instant::now() < until {
            tokio::time::sleep(LOOK).await;
        }
        Ok((StatusCode::OK, clean(&at_work.now().shown())?))
    };
    done(&state, &headers, work).await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum How {
    GoOn,
    Afresh,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct WantedAgain {
    #[serde(default)]
    branch: Option<u32>,
    how: How,
    #[serde(default)]
    ceiling_micro_usd: Option<u64>,
    #[serde(default)]
    is_agreed: bool,
}

pub(super) async fn again(
    State(state): State<Arc<Shared>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let shared = Arc::clone(&state);
    let work = async move {
        const WRONG: &str = "The request has `branch`, `how`, `ceiling_micro_usd` and `is_agreed`.";
        let wanted: WantedAgain = wanted(&body, WRONG)?;
        if !wanted.is_agreed {
            return Err(not_agreed().into());
        }
        let project = shared.current_project();
        let begun = blocking(&shared, move |state| {
            begin_again(state, &project, &id, &wanted)
        });
        Ok((StatusCode::OK, clean(&begun.await?.shown())?))
    };
    done(&state, &headers, work).await
}

fn begin_again(
    state: &Arc<Shared>,
    project: &FilePath,
    id: &str,
    wanted: &WantedAgain,
) -> Answer<Group> {
    let group = group_of(state, project, id)?;
    let branches = &state.debugger.branches;
    if branches.is_closing() {
        return Err(closing());
    }
    let database = state.config.db_path.as_deref();
    if let Some(at_work) = branches.at_work(id) {
        let asked = at_work.ask(|group| {
            // Nothing of it stays when it is refused.
            let mut changed = group.clone();
            wanted.apply(&mut changed, database)?;
            *group = changed;
            Ok(group.clone())
        });
        if let Some(asked) = asked {
            return asked;
        }
    }
    let folder = file::folder(&data(state)?, &group.id).ok_or_else(no_group)?;
    let held = file::hold(&folder, PATIENCE).map_err(|error| cannot_write(&error))?;
    let held = held.ok_or_else(elsewhere)?;
    // It may have come further since. What could not be written down is only known here.
    let kept = branches.at_work(id).map(|at_work| at_work.now());
    let mut group = kept.or_else(|| file::read(&folder)).ok_or_else(no_group)?;
    if !group.has_ended() {
        group.interrupt(|take| cost_of(state, take));
    }
    wanted.apply(&mut group, database)?;
    group.error = None;
    group.state = GroupState::Preparing;
    file::save(&folder, &group).map_err(|error| cannot_write(&error))?;
    let news = Arc::clone(&branches.news);
    let at_work = AtWork::new(folder, held, group.clone(), news);
    look_after(state, Arc::new(at_work));
    Ok(group)
}

impl WantedAgain {
    /// Has the branches that are meant wait again.
    fn apply(&self, group: &mut Group, database: Option<&FilePath>) -> Answer<()> {
        let meant: Vec<u32> = match self.branch {
            Some(n) => vec![n],
            None => {
                let left = |branch: &&Branch| matches!(branch.state, Is::Interrupted | Is::Stopped);
                group.branches.iter().filter(left).map(|it| it.n).collect()
            }
        };
        if meant.is_empty() {
            return Err(cannot_go_on(
                "No branch of this group was stopped or interrupted.",
            ));
        }
        for n in meant {
            let branch = group.branch_mut(n).ok_or_else(no_branch)?;
            if !branch.state.has_ended() {
                let message = format!("{} is still at work.", branch.name);
                return Err(Refusal::new(StatusCode::CONFLICT, "still_working", message));
            }
            let goes_on = match self.how {
                How::Afresh => false,
                // One that never began has nothing to go on with, so it begins.
                How::GoOn if self.branch.is_none() && branch.take.is_none() => false,
                How::GoOn => {
                    can_go_on(branch, database)?;
                    true
                }
            };
            branch.wait_again(goes_on);
        }
        if let Some(ceiling) = self.ceiling_micro_usd {
            group.ceiling_micro_usd = ceiling;
        }
        if group.next_share() == 0 {
            let message =
                "Nothing is left of the limit. Name a higher one for all branches together.";
            return Err(Refusal::bad(message));
        }
        Ok(())
    }
}

fn cannot_go_on(message: impl Into<String>) -> Refusal {
    Refusal::new(StatusCode::CONFLICT, "cannot_go_on", message)
}

/// Refused when there is nothing that the branch could go on with.
fn can_go_on(branch: &Branch, database: Option<&FilePath>) -> Answer<()> {
    let name = &branch.name;
    if branch.state == Is::Done {
        return Err(cannot_go_on(format!("{name} is done.")));
    }
    let has_folder = branch.folder.as_ref().is_some_and(|it| it.is_dir());
    let (Some(take), Some(database), true) = (&branch.take, database, has_folder) else {
        let message = format!("{name} has no folder and no chat to go on with. Start it afresh.");
        return Err(cannot_go_on(message));
    };
    let spend = spent(database, take)
        .map_err(|error| cannot_go_on(format!("What {name} has cost could not be read: {error}.")));
    match known(&spend?) {
        Some(_) => Ok(()),
        None => Err(cannot_go_on(format!(
            "{name}: {UNKNOWN_COST} Start it afresh."
        ))),
    }
}

/// Deletes a group.
pub(super) async fn remove(
    State(state): State<Arc<Shared>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let shared = Arc::clone(&state);
    let work = async move {
        let project = shared.current_project();
        let named = id.clone();
        let hold = move |state: &Arc<Shared>| {
            let group = group_of(state, &project, &named)?;
            let folder = file::folder(&data(state)?, &named).ok_or_else(no_group)?;
            let is_at_work = !group.has_ended();
            let held = match is_at_work {
                true => None,
                false => file::hold(&folder, PATIENCE).map_err(|error| cannot_write(&error))?,
            };
            let held = held.ok_or_else(|| {
                let message = "These branches are still at work. Stop them first.";
                Refusal::new(StatusCode::CONFLICT, "still_working", message)
            })?;
            Ok((group, folder, held))
        };
        let (group, folder, held) = blocking(&shared, hold).await?;
        let of = Of {
            state: &shared,
            project: &group.project,
            group: &group.id,
        };
        forget(of).await?;
        let branches = &shared.debugger.branches;
        viewed::lock(&branches.at_work).remove(&id);
        file::discard(folder);
        drop(held);
        branches.tell();
        let said = json!({ "deleted": true, "stays": STAYS });
        Ok((StatusCode::OK, said))
    };
    done(&state, &headers, work).await
}
