//! What the person asks for: what a fork at a step would be, a group of branches, another try of some of them, their stop
//! and their end.
//!
//! # Limits
//!
//! - Nothing here waits for an agent. A stop is answered when the branch has ended or a few seconds later.

use super::super::back::{Said, gaps, recorded};
use super::super::viewed::{self, Viewed, now};
use super::super::{Answer, Refusal, clean};
use super::agent::{UNKNOWN_COST, known, spent};
use super::file::{self, PATIENCE};
use super::group::{Branch, FORMAT, Files, Group, GroupState, MOST, State as Is};
use super::plan::{Decision, decide};
use super::queue::{AtWork, look_after};
use super::{answered, blocking, canonical, data, done, group_of, no_branch, no_group};
use crate::Shared;
use crate::changes_api::branch::{Of, forget, outside};
use crate::changes_api::moment::preview;
use crate::changes_api::parsed_up_to;
use crate::worktree_api::verify::check_for;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_core::{Effort, ModelRef};
use recode_debugger::trace::Held;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::Path as FilePath;
use std::sync::Arc;
use std::time::Duration;

/// How many agents of a group work at the same time when the person does not say.
const AT_ONCE: usize = 4;
/// How many files or folders are named.
const MOST_NAMED: usize = 20;
/// The instructions of all branches together, in bytes.
const MOST_BYTES: usize = 4 * 1024 * 1024;
/// One instruction, which a program is given when it starts, in bytes, and a name, in characters.
const LONGEST_INSTRUCTION: usize = 100 * 1024;
const LONGEST_NAME: usize = 120;
const LONGEST_CHECK: usize = 4 * 1024;
/// How long the answer to a stop waits for the end.
const TO_STOP: Duration = Duration::from_secs(6);
const LOOK: Duration = Duration::from_millis(50);

const NOT_AGREED: &str = "Say first that these agents may spend up to the limit.";
const STAYS: &str = "The chats of the branches are still saved, with what they cost.";

/// A word that is not known is refused: it may have been meant to hold something back.
fn wanted<T: DeserializeOwned>(body: &[u8], wrong: &'static str) -> Result<T, Said> {
    let wanted: Map<String, Value> = parsed_up_to(MOST_BYTES, body, wrong)?;
    serde_json::from_value(wanted.into()).map_err(|error| {
        let status = StatusCode::BAD_REQUEST;
        Refusal::new(status, "bad_request", format!("{wrong} {error}.")).into()
    })
}

/// What a fork at a step would be.
pub(super) async fn fork(
    State(state): State<Arc<Shared>>,
    Path((take, id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Response {
    let work = async {
        let project = state.current_project();
        let viewed = viewed::open_in(&state, &take, &project).await?;
        viewed.is_no_branch()?;
        let decision = Arc::clone(&viewed)
            .ask_all(move |it| decide(it, id))
            .await?;
        let looked = files_at(&state, &project, viewed, decision.event).await?;
        let outside = outside(&state, &project).await?;
        let check = check_for(None, &project, &project, &[]);
        let check = check.map(|command| {
            let why = "It is what the files of this project call for.";
            json!({ "command": command, "why": why })
        });
        let along = outside.along.iter().map(|path| path.display().to_string());
        let left_out = outside
            .left_out
            .iter()
            .map(|path| path.display().to_string());
        let left_out: BTreeSet<String> = left_out.chain(looked.left_out).collect();
        let why_not = why_not(&state, &project, &decision);
        let said = json!({
            "event": decision.event,
            "turn": decision.turn,
            "kind": decision.kind,
            "instruction": decision.instruction,
            "messages": decision.messages,
            "model": decision.model,
            "effort": decision.effort,
            "tools": decision.tools,
            "files": {
                "is_exact": looked.gaps.is_empty(),
                "gaps": looked.gaps,
                "left_out": left_out.iter().take(MOST_NAMED).collect::<Vec<_>>(),
                "left_out_count": left_out.len(),
                "along": along.take(MOST_NAMED).collect::<Vec<_>>(),
            },
            "check": check,
            "at_once": AT_ONCE,
            "most": MOST,
            "has_price": decision.has_price,
            "why_not": why_not,
        });
        Ok((StatusCode::OK, clean(&said)?))
    };
    answered(&state, &headers, work).await
}

/// What of the files at a step a branch does not have.
struct Looked {
    /// What is not known about them.
    gaps: Vec<Value>,
    /// Those of which there is no copy, and which the project still has.
    left_out: Vec<String>,
}

/// What is known about the files at the event `id`.
async fn files_at(
    state: &Arc<Shared>,
    project: &FilePath,
    viewed: Arc<Viewed>,
    id: i64,
) -> Result<Looked, Said> {
    let recorded = recorded(viewed, id).await?;
    let moment = recorded.moment.clone();
    let preview = preview(state, project, recorded).await?;
    let without = moment.files.iter();
    let without = without.filter(|(_, part)| matches!(part.held, Held::Without { .. }));
    let without = without.map(|(path, _)| path.clone());
    Ok(Looked {
        gaps: gaps(&moment, &preview),
        left_out: without
            .filter(|path| !preview.without_copy.contains(path))
            .collect(),
    })
}

fn why_not(state: &Shared, project: &FilePath, decision: &Decision) -> Option<String> {
    let home = state.home_folder();
    if recode_ext::home_folder::wide(project, home.as_deref()).is_some() {
        let why =
            "The open project is your home folder, or holds it, and no copies are made of that.";
        return Some(why.to_owned());
    }
    let model = decision.model.as_deref().unwrap_or("this model");
    (decision.has_price == Some(false)).then(|| {
        format!(
            "Nobody knows what {model} costs, so a branch with it cannot be held to a limit. Choose another model for \
             the branches."
        )
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    event: i64,
    files: Files,
    #[serde(default)]
    with_gaps: bool,
    branches: Vec<WantedBranch>,
    ceiling_micro_usd: u64,
    #[serde(default)]
    at_once: Option<usize>,
    #[serde(default)]
    check: Option<String>,
    #[serde(default)]
    is_agreed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WantedBranch {
    #[serde(default)]
    name: String,
    instruction: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    without: Vec<String>,
}

fn not_agreed() -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, "not_agreed", NOT_AGREED)
}

impl Wanted {
    fn check(&mut self) -> Answer<()> {
        if !self.is_agreed {
            return Err(not_agreed());
        }
        if !(1..=MOST).contains(&self.branches.len()) {
            return Err(Refusal::bad("A group has 1 to 30 branches."));
        }
        if self
            .at_once
            .is_some_and(|count| !(1..=MOST).contains(&count))
        {
            return Err(Refusal::bad("`at_once` is a number from 1 to 30."));
        }
        if self.ceiling_micro_usd < self.branches.len() as u64 {
            return Err(Refusal::bad(
                "The limit has to leave something for each branch.",
            ));
        }
        let check = self.check.take().map(|check| check.trim().to_owned());
        self.check = check.filter(|check| !check.is_empty());
        if self
            .check
            .as_ref()
            .is_some_and(|it| it.len() > LONGEST_CHECK)
        {
            return Err(Refusal::bad("The check command is too long."));
        }
        self.branches.iter().try_for_each(WantedBranch::check)
    }
}

impl WantedBranch {
    fn check(&self) -> Answer<()> {
        let instruction = self.instruction.trim();
        if instruction.is_empty() || instruction.contains('\0') {
            return Err(Refusal::bad("Every branch needs an instruction."));
        }
        if instruction.len() > LONGEST_INSTRUCTION {
            return Err(Refusal::bad("An instruction has at most 100 KB."));
        }
        if self.name.chars().count() > LONGEST_NAME || self.name.chars().any(char::is_control) {
            return Err(Refusal::bad(
                "The name of a branch has at most 120 characters, in one line.",
            ));
        }
        let model = self.model.as_deref().map(ModelRef::parse);
        if model.is_some_and(|model| model.is_err()) {
            return Err(Refusal::bad("A model is named `connection/model`."));
        }
        let effort = self.effort.as_deref().map(Effort::parse);
        if effort.is_some_and(|effort| effort.is_none()) {
            return Err(Refusal::bad(
                "`effort` is none, minimal, low, medium, high, xhigh or max.",
            ));
        }
        let is_plain = |name: &String| {
            let mut letters = name.chars();
            let is_letter = |it: char| it.is_ascii_alphanumeric() || it == '_';
            letters.next().is_some_and(is_letter) && letters.all(|it| is_letter(it) || it == '-')
        };
        if !self.without.iter().all(is_plain) {
            return Err(Refusal::bad("`without` has the names of tools."));
        }
        Ok(())
    }

    /// The branch `n`, which goes on as the chat did there where the person did not say otherwise.
    fn made(self, n: u32, decision: &Decision) -> Branch {
        let name = match self.name.trim() {
            "" => format!("Branch {n}"),
            name => name.to_owned(),
        };
        let effort = self.effort.as_deref().and_then(Effort::parse);
        let effort = effort.map(|effort| effort.as_str().to_owned());
        // Another model may not know the effort of this one.
        let is_same = self.model.is_none() || self.model == decision.model;
        let as_there = decision.effort.clone().filter(|_| is_same);
        Branch {
            model: self.model.or_else(|| decision.model.clone()),
            effort: effort.or(as_there),
            without: self.without,
            ..Branch::new(n, name, self.instruction.trim().to_owned())
        }
    }
}

/// Makes a group. Its files are made after the answer.
pub(super) async fn begin(
    State(state): State<Arc<Shared>>,
    Path(take): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let shared = Arc::clone(&state);
    let work = async move {
        const WRONG: &str = "The request names a step, the files, the branches and a limit.";
        let mut wanted: Wanted = wanted(&body, WRONG)?;
        wanted.check()?;
        let project = shared.current_project();
        let viewed = viewed::open_in(&shared, &take, &project).await?;
        viewed.is_no_branch()?;
        let id = wanted.event;
        let decision = Arc::clone(&viewed)
            .ask_all(move |it| decide(it, id))
            .await?;
        if let Some(why) = why_not(&shared, &project, &decision)
            && (decision.has_price != Some(false)
                || wanted.branches.iter().any(|it| it.model.is_none()))
        {
            return Err(Refusal::new(StatusCode::CONFLICT, "cannot_fork", why).into());
        }
        let source = viewed.take().clone();
        let gaps = match wanted.files {
            Files::Then => {
                let looked = files_at(&shared, &project, viewed, decision.event).await?;
                looked.gaps
            }
            Files::Now => Vec::new(),
        };
        if !gaps.is_empty() && !wanted.with_gaps {
            let message = "The files of this step are not all known. Say that they may be missing, or begin with the \
                           files as they are now.";
            let mut said = Said::from(Refusal::new(StatusCode::CONFLICT, "not_exact", message));
            said.1["gaps"] = json!(gaps);
            return Err(said);
        }
        let branches = wanted.branches.into_iter().zip(1..);
        let group = Group {
            format: FORMAT.to_owned(),
            id: new_id()?,
            project: canonical(&project),
            take: source,
            event: decision.event,
            turn: decision.turn,
            kind: decision.kind,
            upto: decision.upto.clone(),
            made_ms: now() / 1_000,
            files: wanted.files,
            is_exact: gaps.is_empty(),
            with_gaps: wanted.with_gaps,
            ceiling_micro_usd: wanted.ceiling_micro_usd,
            at_once: wanted.at_once.unwrap_or(AT_ONCE),
            check: wanted.check,
            state: GroupState::Preparing,
            error: None,
            along: Vec::new(),
            missing: Vec::new(),
            has_begun: false,
            branches: branches.map(|(it, n)| it.made(n, &decision)).collect(),
            waits: None,
        };
        let shown = clean(&group.shown())?;
        blocking(&shared, move |state| make(state, group)).await?;
        Ok((StatusCode::CREATED, shown))
    };
    done(&state, &headers, work).await
}

fn new_id() -> Answer<String> {
    let mut random = [0_u8; 8];
    getrandom::fill(&mut random).map_err(|error| cannot_write(&error))?;
    Ok(format!("bg_{}", hex::encode(random)))
}

fn cannot_write(error: &dyn std::fmt::Display) -> Refusal {
    let message = format!("The branches could not be written down: {error}.");
    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "branch_failed", message)
}

/// Writes a new group down and has its work begin.
fn make(state: &Arc<Shared>, group: Group) -> Answer<()> {
    let branches = &state.debugger.branches;
    if branches.is_closing() {
        return Err(closing());
    }
    let folder = file::folder(&data(state)?, &group.id).ok_or_else(no_group)?;
    let made = file::make(&folder).and_then(|()| {
        // Whoever sees the group sees that somebody works on it.
        let held = file::hold(&folder, Duration::ZERO)?;
        let held = held.ok_or_else(|| std::io::Error::other("something else has it"))?;
        file::save(&folder, &group).map(|()| held)
    });
    let held = match made {
        Ok(held) => held,
        Err(error) => {
            file::discard(folder);
            return Err(cannot_write(&error));
        }
    };
    let news = Arc::clone(&branches.news);
    look_after(state, Arc::new(AtWork::new(folder, held, group, news)));
    Ok(())
}

fn closing() -> Refusal {
    let message = "The dashboard is about to end.";
    Refusal::new(StatusCode::CONFLICT, "closing", message)
}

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
        group.interrupt();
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
    let spend = spent(database, take).map_err(cannot_go_on)?;
    match known(&spend) {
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
