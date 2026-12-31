//! One branch at work: a copy of the project, a chat with the history up to the step, an agent that goes on there, and
//! the project's check on what it made.
//!
//! The agent is `recode` itself, without a person at it: it may change the files of its copy and run commands in the
//! sandbox, without the network, and it may spend its share. A shell looks after it ([`Leash`]), so that it ends with
//! everything that it started when somebody stops it, and also when the dashboard is killed.
//!
//! # Limits
//!
//! - The check runs on the folder as the agent left it, and what it changes there is not part of the branch. The agent
//!   can have changed what the check does.
//! - A process that the agent left behind when it ended by itself is ended with it only when it is in the agent's group
//!   and keeps the agent's output open.
//! - An agent that was killed in the middle of a request leaves a cost that nobody knows.

use super::group::{Branch, Group, State};
use super::numbers::numbers;
use super::queue::AtWork;
use super::{canonical, file, sentence};
use crate::Shared;
use crate::booth_check;
use crate::changes_api::branch::{End, Of, end};
use crate::debugger_api::viewed::now;
use crate::leash::Leash;
use crate::program_lines::Lines;
use crate::project_fs::truncate_chars;
use crate::run_access::Access;
use crate::stop_signal::StopSignal;
use crate::worktree_api::verify::launcher;
use futures_util::future::{FusedFuture as _, FutureExt as _};
use recode_core::dollars::{micro_usd, plain};
use recode_core::{CancellationToken, MessageId, ModelRef, TakeId};
use recode_ffi::{CloneLimits, clone_tree};
use recode_line::{ContentBlock, OutMessage, Parsed, ResultLine, parse_out_line};
use recode_store::{CeilingSpend, Store};
use recode_tape::redact::redact_string;
use recode_tools::{Booth, ExecutionOptions};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tokio::sync::Notify;

pub(super) const UNKNOWN_COST: &str = "Nobody knows what its chat has cost, because a request was cut off, so it cannot be \
    held to a limit any more.";
const GO_ON: &str = "Go on from where you stopped.";
/// How often what it does and has used is looked at.
const LOOK: Duration = Duration::from_secs(1);
/// How long a program may take to end once it has said its last word or closed its output.
const TIME_TO_END: Duration = Duration::from_secs(5);
/// How long the end of the output of a program that was stopped may take to arrive.
const LAST_WORDS: Duration = Duration::from_millis(500);
/// The copy is made from a folder that is within its own limits, so these are only passed when something is wrong.
const COPY: CloneLimits = CloneLimits {
    entries: 2_000_000,
    copied_bytes: 8 * 1024 * 1024 * 1024,
};
/// How much is kept of what it said and of its errors, in characters, and of what a check printed, in bytes.
const MOST_SAID: usize = 400;
const MOST_ERRORS: usize = 2_000;
const MOST_PRINTED: usize = 4 * 1024;
/// How many files are named that nobody has a copy of.
const MOST_MISSING: usize = 20;

/// Works on the branch `n`, which has its share and a place, until it is over.
pub(super) async fn work(state: &Arc<Shared>, at_work: &AtWork, n: u32, stop: &StopSignal) {
    let one = One {
        state,
        at_work,
        n,
        stop,
        has_begun: AtomicBool::new(false),
    };
    let worked = one.work().await;
    let has_begun = one.has_begun.load(Ordering::SeqCst);
    let (ended, error) = worked.unwrap_or_else(|why| (State::Failed, Some(why)));
    // The end of the dashboard is nothing that the person wanted for the branch.
    let ended = match state.debugger.branches.is_closing() && ended == State::Stopped {
        true => State::Interrupted,
        false => ended,
    };
    // What it made is in the store, and its chat has the rest.
    let is_needed =
        |branch: &Branch| ended != State::Done && branch.take.is_some() || branch.files.is_none();
    let mut gone = None;
    at_work.branch(n, |branch| {
        if !is_needed(branch) {
            gone = branch.folder.take();
        }
        branch.state = ended;
        branch.error = error.map(|why| redact_string(&why).0);
        branch.ended_ms = Some(now() / 1_000);
        branch.doing = None;
        if !has_begun {
            branch.cost_micro_usd = Some(0);
        }
    });
    if let Some(own) = gone.as_deref().and_then(Path::parent) {
        file::discard(own.to_path_buf());
    }
}

struct One<'a> {
    state: &'a Arc<Shared>,
    at_work: &'a AtWork,
    n: u32,
    stop: &'a StopSignal,
    /// Whether its agent was at work, so that it can have cost something.
    has_begun: AtomicBool,
}

/// Why an agent was made to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    Stopped,
    TimeIsUp,
    /// It had said its last word, and something kept it.
    SaidAll,
}

/// What an agent said.
#[derive(Default)]
struct Heard {
    text: Option<String>,
    /// Its newest call, for when nothing is recorded.
    call: Option<Value>,
    result: Option<ResultLine>,
    errors: String,
}

type Ended = (State, Option<String>);

impl One<'_> {
    fn group(&self) -> Result<(Group, Branch), String> {
        let group = self.at_work.now();
        let branch = group.branch(self.n).cloned();
        let branch = branch.ok_or("This branch is not there any more.")?;
        Ok((group, branch))
    }

    async fn work(&self) -> Result<Ended, String> {
        let (folder, take, before) = self.settle_in().await?;
        if self.stop.is_stopped() {
            return Ok((State::Stopped, None));
        }
        let (leash, child) = self.start(&folder, &take, before).await?;
        let (heard, why, status) = self.follow(leash, child, &take, before).await;
        let ended = ended(
            &heard,
            why,
            status,
            self.state.debugger.branches.rules().longest,
        );
        self.settle(&take, before, &heard).await;
        if self.state.debugger.branches.is_closing() {
            return Ok(ended);
        }
        let changed = self.keep(&folder).await?;
        // What failed at once has nothing to check.
        let is_to_be_checked = match ended.0 {
            State::Done => true,
            State::Failed => changed > 0,
            _ => false,
        };
        if is_to_be_checked && self.check(&folder).await {
            return Ok((State::Stopped, None));
        }
        Ok(ended)
    }

    /// Its folder, its chat and what that has cost, made or as they were left. All of it is written down before anything
    /// costs money.
    async fn settle_in(&self) -> Result<(PathBuf, TakeId, u64), String> {
        let (group, branch) = self.group()?;
        let (folder, take) = match (branch.goes_on, branch.folder, branch.take) {
            (true, Some(folder), Some(take)) if folder.is_dir() => (folder, take),
            (true, ..) => return Err("The folder or the chat to go on with is gone.".to_owned()),
            (false, ..) => {
                let (start, place) = (self.at_work.start(), self.at_work.place(self.n));
                let folder = blocking(move || copy(&start, &place)).await?;
                let database = self.state.config.db_path.clone();
                let database = database.ok_or("Chats are not saved here.")?;
                let (into, title) = (folder.clone(), branch.name);
                let take = blocking(move || chat(&database, &group, &into, &title)).await;
                match take {
                    Ok(take) => (folder, take),
                    Err(why) => {
                        file::discard(self.at_work.folder.join(self.n.to_string()));
                        return Err(why);
                    }
                }
            }
        };
        let before = known(&self.spent(&take).await?).ok_or(UNKNOWN_COST)?;
        let saved = self.at_work.change(|group| {
            if let Some(branch) = group.branch_mut(self.n) {
                branch.state = State::Working;
                (branch.folder, branch.take) = (Some(folder.clone()), Some(take.clone()));
                branch.before_micro_usd = before;
            }
        });
        saved.map_err(|error| {
            format!(
                "Where this branch works could not be written down, so it was not started: {error}."
            )
        })?;
        Ok((folder, take, before))
    }

    /// What the chat has cost so far, and what a request at work may cost.
    async fn spent(&self, take: &TakeId) -> Result<CeilingSpend, String> {
        let database = self.state.config.db_path.clone();
        let database = database.ok_or("Chats are not saved here.")?;
        let take = take.clone();
        blocking(move || spent(&database, &take)).await
    }

    async fn start(
        &self,
        folder: &Path,
        take: &TakeId,
        before: u64,
    ) -> Result<(Leash, Child), String> {
        let (_, branch) = self.group()?;
        let cannot = |error: std::io::Error| format!("The agent could not be started: {error}.");
        let (mut agent, held) = self.state.agent_in(folder).map_err(cannot)?;
        self.tell(&mut agent, &branch, take, before);
        let lock = self.at_work.share_lock().map_err(cannot)?;
        let started = Leash::start(&mut agent, Some(lock)).await;
        drop(held);
        let was_at_work = match &started {
            Ok(_) => true,
            Err(why) => why.cost_micro_usd != Some(0),
        };
        self.has_begun.store(was_at_work, Ordering::SeqCst);
        started.map_err(|why| format!("The agent was not started: {}.", why.error))
    }

    /// The arguments. What was allowed in the project does not hold in a copy, and nobody is there to be asked.
    fn tell(&self, agent: &mut Command, branch: &Branch, take: &TakeId, before: u64) {
        let share = branch.share_micro_usd.unwrap_or(0);
        let instruction = match branch.goes_on {
            true => GO_ON,
            false => &branch.instruction,
        };
        let chosen = self.state.permission_state.lock();
        let access = Access::of(&chosen.unwrap_or_else(PoisonError::into_inner), "required");
        agent
            .args(["--resume", take.as_str(), "--stream-json"])
            // In one word, because it can begin with a dash.
            .arg(format!("--prompt={instruction}"))
            // A chat counts everything that it has ever spent.
            .args(["--max-cost", &plain(before.saturating_add(share))])
            .args(access.args())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(model) = branch
            .model
            .as_deref()
            .and_then(|it| ModelRef::parse(it).ok())
        {
            agent.args(["--provider", &model.connection, "--model", &model.model]);
        }
        if let Some(effort) = &branch.effort {
            agent.args(["--effort", effort]);
        }
        if !branch.without.is_empty() {
            agent.args(["--without-tools", &branch.without.join(",")]);
        }
    }

    /// Listens until it has ended, by itself or because it had to.
    async fn follow(
        &self,
        leash: Leash,
        mut child: Child,
        take: &TakeId,
        before: u64,
    ) -> (Heard, Option<Why>, Option<i32>) {
        let heard = Mutex::new(Heard::default());
        let has_said_all = Notify::new();
        let pipes = (child.stdout.take(), child.stderr.take());
        let output = listen(pipes, &heard, &has_said_all).fuse();
        tokio::pin!(output);
        let longest = self.state.debugger.branches.rules().longest;
        let time_is_up = tokio::time::sleep(longest);
        tokio::pin!(time_is_up);
        let said_all = async {
            has_said_all.notified().await;
            tokio::time::sleep(TIME_TO_END).await;
        };
        let mut status = None;
        let why = tokio::select! {
            () = &mut output => None,
            () = self.stop.stopped() => Some(Why::Stopped),
            () = &mut time_is_up => Some(Why::TimeIsUp),
            () = said_all => Some(Why::SaidAll),
            () = self.show(take, before, &heard) => None,
        };
        let why = match why {
            // Not before its output is closed: once its end is noticed, its number can be another program's.
            None => tokio::select! {
                ended = child.wait() => {
                    status = ended.ok().and_then(|ended| ended.code());
                    None
                }
                () = self.stop.stopped() => Some(Why::Stopped),
                () = tokio::time::sleep(TIME_TO_END) => Some(Why::SaidAll),
            },
            why => why,
        };
        if why.is_none() {
            leash.release().await;
        } else {
            let slow = |why: String| tracing::warn!(%why, "the agent of a branch is being stopped");
            let pull = leash.pull(&mut child, slow);
            tokio::pin!(pull);
            // An output that nobody reads could end it too soon.
            while !output.is_terminated() {
                tokio::select! {
                    () = &mut output => {}
                    () = &mut pull => break,
                }
            }
            match output.is_terminated() {
                true => pull.await,
                false => drop(tokio::time::timeout(LAST_WORDS, &mut output).await),
            }
        }
        let heard = std::mem::take(&mut *heard.lock().unwrap_or_else(PoisonError::into_inner));
        (heard, why, status)
    }

    /// Shows what it does, for as long as somebody polls this.
    async fn show(&self, take: &TakeId, before: u64, heard: &Mutex<Heard>) {
        let project = self.at_work.now().project;
        loop {
            tokio::time::sleep(LOOK).await;
            let numbers = numbers(self.state, take, &project).await;
            let numbers = numbers.unwrap_or_default();
            let spent = self.spent(take).await.ok();
            let spent = spent.and_then(|spend| spend.spent_micro_usd);
            let call = heard.lock().unwrap_or_else(PoisonError::into_inner);
            let doing = numbers.doing.or_else(|| call.call.clone());
            drop(call);
            self.at_work.show(|group| {
                if let Some(branch) = group.branch_mut(self.n) {
                    branch.doing = doing;
                    branch.totals = numbers.totals;
                    branch.cost_micro_usd = spent.map(|spent| spent.saturating_sub(before));
                }
            });
        }
    }

    /// Writes down what it cost and said.
    async fn settle(&self, take: &TakeId, before: u64, heard: &Heard) {
        let project = self.at_work.now().project;
        let numbers = numbers(self.state, take, &project).await;
        let numbers = numbers.unwrap_or_default();
        let is_journaled = numbers.totals.is_some();
        let spent = self.spent(take).await.ok();
        let spent = spent.and_then(|spend| known(&spend));
        let cost = match &heard.result {
            // The chat knows it of each request.
            _ if is_journaled || spent.is_none_or(|spent| spent > before) => {
                spent.map(|spent| spent.saturating_sub(before))
            }
            Some(result) => {
                let dollars = result.total_cost_usd.and_then(micro_usd);
                result.total_cost_micro_usd.or(dollars)
            }
            // A request is written down before it leaves, so there was none.
            None => Some(0),
        };
        let said = heard
            .result
            .as_ref()
            .and_then(|result| result.result.clone());
        let said = said.or_else(|| heard.text.clone());
        let said = said.map(|said| truncate_chars(redact_string(said.trim()).0.trim(), MOST_SAID));
        self.at_work.branch(self.n, |branch| {
            branch.cost_micro_usd = cost;
            branch.totals = numbers.totals;
            branch.said = said.filter(|said| !said.is_empty());
        });
    }

    /// Keeps what it made. The answer is how many files it changed.
    async fn keep(&self, folder: &Path) -> Result<usize, String> {
        let group = self.at_work.now();
        let of = Of {
            state: self.state,
            project: &group.project,
            group: &group.id,
        };
        let end = end(of, self.n, folder, &group.along).await;
        let end = end.map_err(|why| {
            format!(
                "What it made could not be kept, but is still in its folder. {}",
                sentence(why)
            )
        })?;
        let changed = end.changed;
        let files = told(&end, &group.missing);
        self.at_work
            .branch(self.n, |branch| branch.files = Some(files));
        Ok(changed)
    }

    /// Runs the check of the group, when there is one. The answer is whether somebody stopped it.
    async fn check(&self, folder: &Path) -> bool {
        let Some(command) = self.at_work.now().check else {
            return false;
        };
        self.at_work.branch(self.n, |branch| {
            branch.state = State::Checking;
            branch.doing = None;
        });
        let cancel = CancellationToken::new();
        let options = ExecutionOptions {
            booth: Booth::Required,
            launcher: launcher(),
            skip_shell_change_report: true,
            cancel: Some(cancel.clone()),
            output_head_bytes: Some(1024),
            output_tail_bytes: Some(6 * 1024),
            ..ExecutionOptions::default()
        };
        let begun = Instant::now();
        let (run, folder) = (command.clone(), folder.to_path_buf());
        let checking = move || booth_check::run(&run, &folder, &options);
        let mut checking = tokio::task::spawn_blocking(checking);
        let (ended, is_stopped) = tokio::select! {
            ended = &mut checking => (ended, false),
            () = self.stop.stopped() => {
                cancel.cancel();
                (checking.await, true)
            }
        };
        let ended = ended.unwrap_or_else(|error| booth_check::Ended::unknown(error.to_string()));
        let (state, why) = match ended.passed {
            _ if is_stopped => ("unknown", Some("It was stopped.".to_owned())),
            Some(true) => ("passed", None),
            Some(false) => ("failed", None),
            None => ("unknown", ended.why),
        };
        let printed = redact_string(&ended.output).0;
        let wall = u64::try_from(begun.elapsed().as_millis()).ok();
        let verdict = json!({
            "state": state,
            "command": command,
            "exit": ended.exit,
            "wall_ms": wall,
            "text": end_of(&printed, MOST_PRINTED),
            "why": why,
        });
        self.at_work
            .branch(self.n, |branch| branch.verdict = Some(verdict));
        is_stopped
    }
}

/// What a branch changed. `missing` was not there when it began.
fn told(end: &End, missing: &[String]) -> Value {
    let names = |paths: &[PathBuf]| -> Vec<String> {
        paths
            .iter()
            .map(|path| path.display().to_string())
            .collect()
    };
    let missing = names(&end.missing)
        .into_iter()
        .chain(missing.iter().cloned());
    let missing: Vec<String> = missing.take(MOST_MISSING).collect();
    json!({
        "changed": end.changed,
        "added": end.added,
        "removed": end.removed,
        "paths": names(&end.paths),
        "tests": names(&end.tests),
        "missing": missing,
    })
}

/// What an end was, by what the agent said and how it went.
fn ended(heard: &Heard, why: Option<Why>, status: Option<i32>, longest: Duration) -> Ended {
    let minutes = longest.as_secs() / 60;
    match (why, &heard.result) {
        (Some(Why::Stopped), _) => (State::Stopped, None),
        (Some(Why::TimeIsUp), _) => {
            let why = format!("It was stopped after {minutes} minutes, the most for one branch.");
            (State::Stopped, Some(why))
        }
        (_, Some(result)) if !result.is_error => (State::Done, None),
        (_, Some(result)) => {
            let why = result.error.clone();
            let why = why.unwrap_or_else(|| "The agent failed and did not say why.".to_owned());
            (State::Failed, Some(why))
        }
        (_, None) => {
            let said = heard.errors.trim().lines().next_back().unwrap_or_default();
            let status = status.map_or_else(String::new, |status| format!(" with status {status}"));
            let why = format!("The agent ended{status} before it was done. {said}");
            (State::Failed, Some(why.trim().to_owned()))
        }
    }
}

/// Reads everything that it says until both of its outputs are closed.
async fn listen(
    (stdout, stderr): (Option<ChildStdout>, Option<ChildStderr>),
    heard: &Mutex<Heard>,
    has_said_all: &Notify,
) {
    let heard = || heard.lock().unwrap_or_else(PoisonError::into_inner);
    let errors = async {
        let Some(pipe) = stderr else { return };
        let mut lines = Lines::new(pipe);
        while let Some(line) = lines.next().await {
            let mut heard = heard();
            let all = format!("{}{}\n", heard.errors, line.text);
            heard.errors = end_of(&all, MOST_ERRORS).to_owned();
        }
    };
    let work = async {
        let Some(pipe) = stdout else { return };
        let mut lines = Lines::new(pipe);
        let mut number = 0;
        while let Some(line) = lines.next().await {
            number += 1;
            let Ok(Parsed::Known(said)) = parse_out_line(&line.text, number) else {
                continue;
            };
            match *said {
                OutMessage::Result(result) => {
                    heard().result = Some(result);
                    has_said_all.notify_one();
                }
                OutMessage::Assistant(said) if said.parent_tool_use_id.is_none() => {
                    let mut heard = heard();
                    for block in said.message.content {
                        match block {
                            ContentBlock::Text { text } => heard.text = Some(text),
                            ContentBlock::ToolUse { name, .. } => {
                                let call = json!({ "kind": "tool", "name": name, "label": "" });
                                heard.call = Some(call);
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    };
    tokio::join!(errors, work);
}

/// The last `most` bytes of `text`, or fewer: no letter is cut in two.
fn end_of(text: &str, most: usize) -> &str {
    let from = text.len().saturating_sub(most);
    &text[text.ceil_char_boundary(from)..]
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|error| format!("Recodeing went wrong here: {error}."))?
}

/// Makes `place` a copy of the folder that all branches begin with. What an earlier try left there goes.
fn copy(start: &Path, place: &Path) -> Result<PathBuf, String> {
    let cannot = |why: String| format!("Its copy of the project could not be made: {why}.");
    let own = place
        .parent()
        .ok_or_else(|| cannot("no folder".to_owned()))?;
    file::discard(own.to_path_buf());
    std::fs::create_dir(own).map_err(|error| cannot(error.to_string()))?;
    if let Err(error) = clone_tree(start, place, COPY) {
        file::discard(own.to_path_buf());
        return Err(cannot(error.to_string()));
    }
    Ok(canonical(place))
}

/// Makes the chat of a branch, which works in `folder`.
fn chat(database: &Path, group: &Group, folder: &Path, title: &str) -> Result<TakeId, String> {
    let cannot = |why: String| format!("Its chat could not be made: {why}.");
    let upto = group.upto.as_deref().map(MessageId::parse).transpose();
    let upto = upto.map_err(|error| cannot(error.to_string()))?;
    let folder = folder.to_str();
    let folder = folder.ok_or_else(|| cannot("the name of its folder is no text".to_owned()))?;
    let made = Store::open(database).and_then(|store| {
        store.branch_take(&group.take, upto.as_ref(), folder, Some(title), "fork")
    });
    made.map(|take| take.id)
        .map_err(|error| cannot(error.to_string()))
}

/// What counts against the ceiling of the chat `take`.
pub(super) fn spent(database: &Path, take: &TakeId) -> Result<CeilingSpend, String> {
    let spend = Store::open(database).and_then(|store| store.ceiling_spend(take));
    spend.map_err(|error| format!("What it has cost could not be read: {error}."))
}

/// What a chat has cost, when nothing of it is at work. `None` when nobody knows, as after a request that was cut off.
pub(super) fn known(spend: &CeilingSpend) -> Option<u64> {
    // One that is claimed was asked for, and nobody saw the answer.
    spend
        .spent_micro_usd
        .filter(|_| spend.claimed_micro_usd == 0)
}
