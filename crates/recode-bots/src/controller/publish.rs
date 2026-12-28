//! Publishing approved work: push the branch and open one pull request, exactly once.
//!
//! Order matters for recovery. The operation is recorded first. Before every attempt the
//! controller asks GitHub whether a pull request for the branch already exists, because an
//! earlier attempt may have succeeded without the reply arriving. The operation is marked
//! `uncertain` before the create call, so a crash during it is reconciled the same way.

use super::{Controller, MAX_PUBLISH_ATTEMPTS, backoff};
use crate::db::immediate;
use crate::error::Result;
use crate::git;
use crate::github::{GitHub, PrRequest, PullRequest};
use crate::model::{Bot, Task, TaskState};
use crate::store::{events, inbox, ops, tasks};
use recode_core::dollars::{Digits, dollars};
use rusqlite::Connection;
use std::path::Path;

pub const PUBLISH_OP: &str = "publish_pr";

/// The marker in every pull request body, used to recognise the bot's own work (loop
/// prevention for repository triggers).
pub fn marker(bot_id: &str, task_id: &str) -> String {
    format!("<!-- recode-bot:{bot_id} task:{task_id} -->")
}

fn note(conn: &Connection, bot: &Bot, task: &Task, kind: &str, text: &str) -> Result<()> {
    events::append(
        conn,
        &events::NewEvent {
            bot_id: &bot.id,
            task_id: Some(&task.id),
            kind,
            actor: events::actor::CONTROLLER,
            text,
            data: None,
        },
    )?;
    Ok(())
}

impl Controller {
    pub(crate) fn publish(&mut self, bot: &Bot, now: i64) -> Result<()> {
        for task in tasks::list_in(&self.conn, &bot.id, &[TaskState::Publishing])? {
            if crate::store::releases::find_by_task(&self.conn, &task.id)?.is_some() {
                continue;
            }
            self.publish_task(bot, &task, now)?;
        }
        Ok(())
    }

    fn publish_task(&mut self, bot: &Bot, task: &Task, now: i64) -> Result<()> {
        let (Some(repo), Some(branch), Some(head)) =
            (bot.repos.first(), &task.branch, &task.head_commit)
        else {
            return self.block(
                bot,
                task,
                "there is no repository, branch or commit to publish",
            );
        };
        if let Some(root) = task.follows() {
            return self.publish_follow_up(bot, task, root, repo, branch, now);
        }
        let request = super::publish_action(bot, task);
        let op = ops::begin(&self.conn, &bot.id, &task.id, PUBLISH_OP, &request)?;
        // Reconcile first: did an earlier attempt already open it?
        match self.github.find_pr(repo, branch) {
            Ok(Some(pr)) => return self.published(bot, task, &op.id, &pr),
            Ok(None) => {}
            Err(e) => {
                ops::settle(
                    &self.conn,
                    &op.id,
                    &op.state,
                    &serde_json::json!({"check_error": e.to_string()}),
                )?;
                return Ok(());
            }
        }
        if op.attempts > 0 && now < op.updated_at_ms + backoff(op.attempts) {
            return Ok(());
        }
        if op.attempts >= MAX_PUBLISH_ATTEMPTS {
            ops::settle(&self.conn, &op.id, "failed", &op.result)?;
            let last = op
                .result
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("unknown error");
            return self.block(
                bot,
                task,
                &format!(
                    "the pull request could not be opened after {} attempts ({last})",
                    op.attempts
                ),
            );
        }
        if let Some(why) = self.base_conflict(bot, task, head)? {
            return self.block(bot, task, &why);
        }
        let pr = PrRequest {
            head: branch.clone(),
            base: bot.base_branch.clone(),
            title: task.title.clone(),
            body: pr_body(bot, task),
        };
        // Before the push, so that no branch is left there without a pull request.
        if let Err(refused) = pr.check() {
            return self.block(bot, task, &refused.to_string());
        }
        ops::attempt(&self.conn, &op.id)?;
        let worktree = self.worktree_dir(&bot.id, &task.id);
        if let Err(e) = self
            .github
            .push(Path::new(&bot.project_path), &worktree, branch)
        {
            ops::settle(
                &self.conn,
                &op.id,
                "requested",
                &serde_json::json!({"error": e.to_string(), "stage": "push"}),
            )?;
            return note(
                &self.conn,
                bot,
                task,
                "publish_retry",
                &format!("Pushing {branch} failed ({e}). Will try again."),
            );
        }
        ops::settle(
            &self.conn,
            &op.id,
            "uncertain",
            &serde_json::json!({"stage": "create"}),
        )?;
        match self.github.create_pr(repo, &pr) {
            Ok(pr) => self.published(bot, task, &op.id, &pr),
            Err(e) => {
                // Unknown whether GitHub made it: the next pass asks before trying again.
                ops::settle(
                    &self.conn,
                    &op.id,
                    "uncertain",
                    &serde_json::json!({"error": e.to_string(), "stage": "create"}),
                )?;
                note(
                    &self.conn,
                    bot,
                    task,
                    "publish_retry",
                    &format!(
                        "Opening the pull request did not confirm ({e}). Checking before trying again."
                    ),
                )
            }
        }
    }

    /// Why `head` cannot go out because the base branch moved and now conflicts, if it does.
    fn base_conflict(&self, bot: &Bot, task: &Task, head: &str) -> Result<Option<String>> {
        let project = Path::new(&bot.project_path);
        let Some(base_commit) = &task.base_commit else {
            return Ok(None);
        };
        let current = git::resolve_base(project, &bot.base_branch)?;
        if &current == base_commit {
            return Ok(None);
        }
        let conflicts = git::merge_conflicts(project, &current, head)?;
        Ok((!conflicts.is_empty()).then(|| {
            format!(
                "{} moved since the work started and now conflicts in {}",
                bot.base_branch,
                conflicts.join(", ")
            )
        }))
    }

    /// Push a follow-up to the pull request it fixes. The pull request must still be open. The
    /// push is a plain fast-forward of that pull request's branch, never forced, and nothing is
    /// merged. The approval rules are the ones every publish follows (see `settle_review`).
    fn publish_follow_up(
        &mut self,
        bot: &Bot,
        task: &Task,
        root_id: &str,
        repo: &str,
        branch: &str,
        now: i64,
    ) -> Result<()> {
        let root = tasks::get(&self.conn, root_id)?;
        let (Some(target), Some(head)) = (root.branch.clone(), task.head_commit.clone()) else {
            return self.block(
                bot,
                task,
                "the pull request it follows has no branch, or the fix has no commit",
            );
        };
        let request = super::publish_action(bot, task);
        let op = ops::begin(&self.conn, &bot.id, &task.id, PUBLISH_OP, &request)?;
        let earlier = if op.attempts > 0 {
            "; an earlier push attempt may have reached it"
        } else {
            ""
        };
        let pr = match self.github.find_pr(repo, &target) {
            Ok(Some(pr)) if pr.state.eq_ignore_ascii_case("open") => pr,
            Ok(Some(pr)) => {
                return self.block(
                    bot,
                    task,
                    &format!(
                        "its pull request {} is {} now, so the fix was not pushed{earlier}",
                        pr.url,
                        pr.state.to_ascii_lowercase()
                    ),
                );
            }
            Ok(None) => {
                return self.block(
                    bot,
                    task,
                    &format!(
                        "no pull request is open for {target}, so the fix was not pushed{earlier}"
                    ),
                );
            }
            Err(e) => {
                ops::settle(
                    &self.conn,
                    &op.id,
                    &op.state,
                    &serde_json::json!({"check_error": e.to_string()}),
                )?;
                return Ok(());
            }
        };
        if op.attempts > 0 && now < op.updated_at_ms + backoff(op.attempts) {
            return Ok(());
        }
        if op.attempts >= MAX_PUBLISH_ATTEMPTS {
            ops::settle(&self.conn, &op.id, "failed", &op.result)?;
            let last = op
                .result
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("unknown error");
            return self.block(
                bot,
                task,
                &format!(
                    "the fix could not be pushed to {} after {} attempts ({last})",
                    pr.url, op.attempts
                ),
            );
        }
        if let Some(why) = self.base_conflict(bot, task, &head)? {
            return self.block(bot, task, &why);
        }
        ops::attempt(&self.conn, &op.id)?;
        let worktree = self.worktree_dir(&bot.id, &task.id);
        // Pushing the same commit again is harmless, so a lost reply is settled by pushing again.
        if let Err(e) =
            self.github
                .push_to(Path::new(&bot.project_path), &worktree, branch, &target)
        {
            ops::settle(
                &self.conn,
                &op.id,
                "requested",
                &serde_json::json!({"error": e.to_string(), "stage": "push"}),
            )?;
            return note(
                &self.conn,
                bot,
                task,
                "publish_retry",
                &format!("Pushing to {target} failed ({e}). Will try again."),
            );
        }
        self.published(bot, task, &op.id, &pr)
    }

    fn published(&mut self, bot: &Bot, task: &Task, op_id: &str, pr: &PullRequest) -> Result<()> {
        let mut outcomes = task.outcomes.clone();
        outcomes.pr_url = Some(pr.url.clone());
        outcomes.merged = pr.merged();
        let text = if task.follows().is_some() {
            format!(
                "Pushed the fix \"{}\" to pull request {}.",
                task.title, pr.url
            )
        } else {
            format!("Opened pull request {} for \"{}\".", pr.url, task.title)
        };
        immediate(&mut self.conn, |tx| {
            ops::settle(
                tx,
                op_id,
                "succeeded",
                &serde_json::json!({"number": pr.number, "url": pr.url}),
            )?;
            tasks::set_outcomes(tx, &task.id, &outcomes)?;
            tasks::transition(tx, &task.id, TaskState::Publishing, TaskState::Succeeded)?;
            note(tx, bot, task, "publish_result", &text)
        })
    }

    /// Stop publishing and ask you.
    fn block(&mut self, bot: &Bot, task: &Task, why: &str) -> Result<()> {
        immediate(&mut self.conn, |tx| {
            tasks::transition(tx, &task.id, TaskState::Publishing, TaskState::Blocked)?;
            tasks::set_failure(tx, &task.id, Some(why))?;
            inbox::create(
                tx,
                &inbox::NewItem {
                    bot_id: &bot.id,
                    task_id: Some(&task.id),
                    kind: "blocker",
                    title: &format!("Could not publish \"{}\"", task.title),
                    why,
                    recommendation: "Fix the cause, then approve to try again, or reject to stop.",
                    action: Some(serde_json::json!({"kind": "retry_publish", "task": task.id})),
                    ..inbox::NewItem::default()
                },
            )?;
            note(
                tx,
                bot,
                task,
                "conflict",
                &format!("Publishing \"{}\" stopped: {why}.", task.title),
            )
        })
    }
}

fn pr_body(bot: &Bot, task: &Task) -> String {
    let checks = match task.outcomes.checks_passed {
        Some(true) => format!("Passed: `{}`", bot.verify_command),
        Some(false) => format!("FAILED: `{}`", bot.verify_command),
        None => "Not run (no verification command).".to_owned(),
    };
    let cap_str = bot
        .cloud
        .orbd
        .max_micro_usd_per_task
        .map(|cap| format!("{} hard cap", dollars(cap, Digits::Exact)))
        .unwrap_or_else(|| "default policy".to_owned());
    let backend = bot.cloud.backend.as_str();
    let files = if task.changed_files.is_empty() {
        "none recorded".to_owned()
    } else {
        task.changed_files.join(", ")
    };
    let base_sha = task.base_commit.as_deref().unwrap_or("head");
    format!(
        "{}\n\n## Verified Recodeing Proof Receipt\n\n\
| Check | Result |\n\
| --- | --- |\n\
| **Checks** | {checks} |\n\
| **Files** | {files} |\n\
| **Execution Policy** | `{backend}` · {cap_str} |\n\
| **Base Commit** | `{base_sha}` |\n\n\
Prepared by the Recodeing bot \"{}\" and approved before opening.\n\n{}\n",
        task.objective,
        bot.name,
        marker(&bot.id, &task.id)
    )
}

/// Where a follow-up of `root_id` starts: the newest follow-up that was pushed to the pull
/// request, or else the commit the pull request was opened with.
pub(crate) fn follow_up_start(conn: &Connection, bot_id: &str, root_id: &str) -> Result<String> {
    // Newest first: the first published follow-up is the last one pushed.
    for task in tasks::list(conn, bot_id)? {
        if task.follows() == Some(root_id)
            && task.state == TaskState::Succeeded
            && task.outcomes.pr_url.is_some()
            && let Some(head) = task.head_commit
        {
            return Ok(head);
        }
    }
    tasks::get(conn, root_id)?.head_commit.ok_or_else(|| {
        crate::error::BotsError::Conflict(
            "the pull request it follows has no recorded commit".into(),
        )
    })
}

/// Record merges GitHub reports for the bot's published pull requests.
pub(crate) fn refresh_merged(conn: &Connection, github: &dyn GitHub, bot: &Bot) -> Result<()> {
    let Some(repo) = bot.repos.first() else {
        return Ok(());
    };
    for task in tasks::list_in(conn, &bot.id, &[TaskState::Succeeded])? {
        // A follow-up shares its pull request with the task that opened it, which records it.
        if task.outcomes.pr_url.is_none() || task.outcomes.merged || task.follows().is_some() {
            continue;
        }
        let Some(branch) = &task.branch else {
            continue;
        };
        if let Some(pr) = github.find_pr(repo, branch)?
            && pr.merged()
        {
            {
                let mut outcomes = task.outcomes.clone();
                outcomes.merged = true;
                tasks::set_outcomes(conn, &task.id, &outcomes)?;
                note(
                    conn,
                    bot,
                    &task,
                    "pr_merged",
                    &format!("Pull request {} was merged.", pr.url),
                )?;
            }
        }
    }
    Ok(())
}
