//! What the person asks for first: what a fork at a step would be, and a group of branches from there.
//!
//! # Limits
//!
//! - A group is answered for before its files are made, so whether they could be made is told by the group itself.
//! - Whether a model has a price is asked of its connection, and of the chat when that one is not set up. When neither can
//!   say, the branch's agent refuses it before it spends anything.

use super::super::back::{Said, gaps, recorded};
use super::super::viewed::{self, Viewed, now};
use super::super::{Answer, Refusal, clean};
use super::file;
use super::group::{Branch, FORMAT, Files, Group, GroupState, MOST};
use super::plan::{Decision, decide};
use super::price::Price;
use super::queue::{AtWork, look_after};
use super::{answered, blocking, canonical, data, done, no_group};
use crate::Shared;
use crate::changes_api::branch::{not_held, outside, repositories};
use crate::changes_api::moment::preview;
use crate::changes_api::parsed_up_to;
use crate::worktree_api::verify::check_for;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_core::dollars::{Digits, dollars};
use recode_core::{Effort, ModelRef};
use recode_debugger::trace::Held;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path as FilePath, PathBuf};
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
/// A cent, in micro-dollars.
const CENT: u64 = 10_000;

const NOT_AGREED: &str = "Say first that these agents may spend up to the limit.";

/// A word that is not known is refused: it may have been meant to hold something back.
pub(super) fn wanted<T: DeserializeOwned>(body: &[u8], wrong: &'static str) -> Result<T, Said> {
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
        let (outside, repositories, not_held) = tokio::try_join!(
            outside(&state, &project),
            repositories(&state, &project),
            not_held(&state, &project)
        )?;
        let check = check_for(None, &project, &project, &[]);
        let check = check.map(|command| {
            let why = "It is what the files of this project call for.";
            json!({ "command": command, "why": why })
        });
        let along = names(&outside.along).take(MOST_NAMED);
        // The recording has the files of such a repository, but not its history.
        let histories: Vec<PathBuf> = repositories.iter().map(|it| it.join(".git")).collect();
        let then = names(&outside.left_out).chain(names(&histories));
        let then = then.chain(looked.left_out).collect();
        let (not_held, no_copies) = match not_held {
            Ok(paths) => (paths, None),
            Err(why) => (BTreeSet::new(), Some(why)),
        };
        let now = names(&outside.left_out).chain(names(&not_held)).collect();
        let (left_out, left_out_count) = first_of(&then);
        let (left_out_now, left_out_now_count) = first_of(&now);
        let mut said = json!({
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
                "left_out": left_out,
                "left_out_count": left_out_count,
                "along": along.collect::<Vec<_>>(),
                "now": { "left_out": left_out_now, "left_out_count": left_out_now_count },
            },
            "check": check,
            "at_once": AT_ONCE,
            "most": MOST,
            "why_not": why_not(&state, &project).map(str::to_owned).or(no_copies),
        });
        let costs = match &decision.model {
            Some(model) => costs(&decision, model, &Price::of(&state, model).await),
            None => costs(&decision, "", &Price::Unknown),
        };
        for (name, value) in costs {
            said[name] = value;
        }
        Ok((StatusCode::OK, clean(&said)?))
    };
    answered(&state, &headers, work).await
}

fn names<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> impl Iterator<Item = String> {
    paths.into_iter().map(|path| path.display().to_string())
}

/// The first few of `names`, and how many there are.
fn first_of(names: &BTreeSet<String>) -> (Vec<&String>, usize) {
    (names.iter().take(MOST_NAMED).collect(), names.len())
}

#[derive(Deserialize)]
pub(super) struct WhichModel {
    model: String,
}

/// What a fork there would cost with another model.
pub(super) async fn price(
    State(state): State<Arc<Shared>>,
    Path((take, id)): Path<(String, i64)>,
    Query(WhichModel { model }): Query<WhichModel>,
    headers: HeaderMap,
) -> Response {
    let work = async {
        let project = state.current_project();
        let viewed = viewed::open_in(&state, &take, &project).await?;
        viewed.is_no_branch()?;
        let decision = viewed.ask_all(move |it| decide(it, id)).await?;
        let price = Price::of(&state, &model).await;
        let said: Map<String, Value> = costs(&decision, &model, &price)
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
        Ok((StatusCode::OK, said.into()))
    };
    answered(&state, &headers, work).await
}

/// What is known of the cost of a branch that goes on with `model`.
fn costs(decision: &Decision, model: &str, price: &Price) -> [(&'static str, Value); 3] {
    let worst = price.worst(decision.tokens);
    [
        ("has_price", json!(has_price(decision, model, price))),
        ("least_micro_usd", json!(worst.map(|worst| worst.next))),
        ("room_micro_usd", json!(worst.map(|worst| worst.later))),
    ]
}

/// Whether somebody knows what `model` costs. `None` when nobody can say.
fn has_price(decision: &Decision, model: &str, price: &Price) -> Option<bool> {
    let is_own = decision.model.as_deref() == Some(model);
    price
        .is_there()
        .or_else(|| decision.has_price.filter(|_| is_own))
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

/// Why nothing at all can go on from any step.
fn why_not(state: &Shared, project: &FilePath) -> Option<&'static str> {
    let home = state.home_folder();
    recode_ext::home_folder::wide(project, home.as_deref()).map(
        |_| "The open project is your home folder, or holds it, and no copies are made of that.",
    )
}

/// Gives each branch what its requests can cost at most. Refused when nobody knows that of a model, and when the ceiling
/// is lower than one request.
async fn price_all(
    state: &Arc<Shared>,
    decision: &Decision,
    branches: &mut [Branch],
    ceiling: u64,
) -> Result<(), Said> {
    let mut prices = HashMap::new();
    for branch in &mut *branches {
        let Some(model) = &branch.model else {
            continue;
        };
        if !prices.contains_key(model) {
            let price = Price::of(state, model).await;
            if has_price(decision, model, &price) == Some(false) {
                let message = format!(
                    "Nobody knows what {model} costs, so a branch with it cannot be held to a limit. Choose another model \
                     for the branches."
                );
                return Err(Refusal::new(StatusCode::CONFLICT, "no_price", message).into());
            }
            prices.insert(model.clone(), price);
        }
        let own = decision
            .tokens
            .saturating_add(branch.instruction.len() as u64);
        branch.worst = prices[model].worst(own);
        branch.first_worst = branch.worst;
    }
    let next = branches.iter().filter_map(|it| it.worst);
    let least = next.map(|worst| worst.next).max().unwrap_or(0);
    match least > ceiling {
        true => Err(too_low(least, 0)),
        false => Ok(()),
    }
}

/// Said of a ceiling that leaves less than one request can cost. With `least` it would do, and `spent` of that counts as
/// used.
pub(super) fn too_low(least: u64, spent: u64) -> Said {
    // Rounded up, because the amount that is named has to work.
    let named = dollars(least.div_ceil(CENT).saturating_mul(CENT), Digits::Exact);
    let used = match spent {
        0 => String::new(),
        _ => format!(
            ", and {} counts as used already",
            dollars(spent, Digits::Cents)
        ),
    };
    let message = format!(
        "The limit has to be {named} or more. A request is only sent when the most that it can cost is still left{used}."
    );
    let refusal = Refusal::new(StatusCode::CONFLICT, "limit_too_low", message);
    let mut said = Said::from(refusal);
    said.1["least_micro_usd"] = json!(least);
    said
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

pub(super) fn not_agreed() -> Refusal {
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
                "`effort` is none, minimal, low, medium, high, xhigh, max or persistent.",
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
        if let Some(why) = why_not(&shared, &project) {
            return Err(Refusal::new(StatusCode::CONFLICT, "cannot_fork", why).into());
        }
        let branches = wanted.branches.into_iter().zip(1..);
        let mut branches: Vec<Branch> = branches.map(|(it, n)| it.made(n, &decision)).collect();
        price_all(&shared, &decision, &mut branches, wanted.ceiling_micro_usd).await?;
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
            left_ms: None,
            branches,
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

pub(super) fn cannot_write(error: &dyn std::fmt::Display) -> Refusal {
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

pub(super) fn closing() -> Refusal {
    let message = "The dashboard is about to end.";
    Refusal::new(StatusCode::CONFLICT, "closing", message)
}
