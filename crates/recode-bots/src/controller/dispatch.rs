//! Starting work: lead wakes, worker tasks, integrations and verification, all within limits.

use super::{Controller, backoff, day_start};
use crate::agent::{self, Isolation, Role};
use crate::backend::{WorkerRequest, submission_key};
use crate::cloud_model::WorkerBackendKind;
use crate::db::immediate;
use crate::error::{BotsError, Result};
use crate::git;
use crate::model::{Bot, Task, TaskState, new_id};
use crate::proc::{self, Launch};
use crate::store::artifacts::{self, Owner};
use crate::store::{events, inbox, runs, tasks};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

fn note<'a>(
    bot_id: &'a str,
    task_id: Option<&'a str>,
    kind: &'a str,
    text: &'a str,
) -> events::NewEvent<'a> {
    events::NewEvent {
        bot_id,
        task_id,
        kind,
        actor: events::actor::CONTROLLER,
        text,
        data: None,
    }
}

impl Controller {
    /// Whether `want` more requests fit today's limit, counting unknown usage as reserved.
    fn budget_allows(&self, bot: &Bot, want: u32, now: i64) -> Result<bool> {
        let used = runs::requests_since(&self.conn, &bot.id, day_start(now))?.counted();
        Ok(used + i64::from(want) <= i64::from(bot.limits.max_requests_per_day))
    }

    fn budget_blocked(&self, bot: &Bot) -> Result<()> {
        let title = "Daily request limit reached";
        if inbox::has_pending(&self.conn, &bot.id, "budget", title)? {
            return Ok(());
        }
        inbox::create(
            &self.conn,
            &inbox::NewItem {
                bot_id: &bot.id,
                kind: "budget",
                title,
                why: &format!(
                    "The bot has used its {} model requests for today (UTC). Work waits until tomorrow or until you raise the limit in Settings.",
                    bot.limits.max_requests_per_day
                ),
                recommendation: "Wait, or raise the daily limit if the work is worth it.",
                ..inbox::NewItem::default()
            },
        )?;
        events::append(&self.conn, &note(&bot.id, None, "budget", title))?;
        Ok(())
    }

    pub(crate) fn wake_lead(&mut self, bot: &Bot, now: i64) -> Result<()> {
        if runs::count_live(&self.conn, &bot.id, "lead")? > 0 {
            return Ok(());
        }
        if events::wake_events_after(&self.conn, &bot.id, bot.lead_cursor)?.is_empty() {
            return Ok(());
        }
        let attempts = runs::failed_lead_attempts(&self.conn, &bot.id, bot.lead_cursor)?;
        if attempts > 0 {
            let last_end = runs::last_lead(&self.conn, &bot.id)?
                .and_then(|r| r.ended_at_ms)
                .unwrap_or(0);
            if now < last_end + backoff(attempts) {
                return Ok(());
            }
        }
        let want = bot.limits.max_requests_per_lead_run;
        if !self.budget_allows(bot, want, now)? {
            return self.budget_blocked(bot);
        }
        let upto = events::last_seq(&self.conn, &bot.id)?;
        let run_id = new_id("run_lead");
        let dir = self.bot_dir(&bot.id).join("lead").join(&run_id);
        std::fs::create_dir_all(&dir)?;
        let context = crate::lead::context(&self.conn, bot, day_start(now), upto)?;
        let context_file = dir.join("context.md");
        std::fs::write(&context_file, &context)?;
        let argv = agent::argv(
            &self.cfg.agent_bin,
            bot,
            Role::Lead,
            self.cfg.isolation,
            &crate::lead::prompt(bot),
            Some(&context_file),
            want,
        );
        let run = runs::create(
            &self.conn,
            &runs::NewRun {
                bot_id: &bot.id,
                task_id: None,
                kind: "lead",
                attempt: attempts + 1,
                dir: &dir.to_string_lossy(),
                epoch: self.epoch,
                cursor: upto,
                reserved_requests: i64::from(want),
                deadline_at_ms: now + self.cfg.lead_runtime_ms,
            },
            Some(&run_id),
        )?;
        self.launch(&run.id, argv, Path::new(&bot.project_path), &dir)?;
        Ok(())
    }

    /// Spawn a run's process and record its pid. A spawn failure closes the run.
    fn launch(&mut self, run_id: &str, argv: Vec<OsString>, cwd: &Path, dir: &Path) -> Result<()> {
        let launch = Launch {
            argv,
            cwd: cwd.to_path_buf(),
            env: self.cfg.extra_env.clone(),
            dir: dir.to_path_buf(),
            token: run_id.to_owned(),
        };
        match proc::spawn(&launch) {
            Ok(child) => {
                runs::mark_running(&self.conn, run_id, i64::from(child.id()))?;
                self.children.insert(run_id.to_owned(), child);
                self.report.started += 1;
                Ok(())
            }
            Err(e) => {
                let text = e.to_string();
                runs::end(
                    &self.conn,
                    run_id,
                    &runs::RunEnd {
                        state: "lost",
                        note: Some(&text),
                        used_requests: Some(0),
                        ..runs::RunEnd::default()
                    },
                )?;
                Err(e)
            }
        }
    }

    pub(crate) fn dispatch(&mut self, bot: &Bot, now: i64) -> Result<()> {
        for task in tasks::list_in(&self.conn, &bot.id, &[TaskState::Queued])? {
            if task.next_attempt_at_ms.is_some_and(|at| at > now) {
                continue;
            }
            match self.dependencies(&task)? {
                Deps::Wait => continue,
                Deps::Failed(reason) => {
                    tasks::fail(&self.conn, &task.id, TaskState::Queued, &reason)?;
                    let text = format!("Task \"{}\" cannot run: {reason}.", task.title);
                    events::append(
                        &self.conn,
                        &note(&bot.id, Some(&task.id), "task_failed", &text),
                    )?;
                    continue;
                }
                Deps::Ready => {}
            }
            if task.kind == "integration" {
                self.start_integration(bot, &task, now)?;
                continue;
            }
            if !self.worker_slot_free(bot)? || self.overlaps_active(bot, &task)? {
                continue;
            }
            if !self.budget_allows(bot, task.max_requests, now)? {
                return self.budget_blocked(bot);
            }
            if bot.cloud.backend == WorkerBackendKind::Orbd
                && let Some(day_cap) = bot.cloud.orbd.max_micro_usd_per_day
            {
                let spent = runs::cost_micro_usd_since(&self.conn, &bot.id, day_start(now))?;
                let task_cap = bot.cloud.orbd.max_micro_usd_per_task.unwrap_or(2_000_000);
                if spent.saturating_add(task_cap) > day_cap {
                    return self.usd_budget_blocked(bot, spent, day_cap);
                }
            }
            self.start_task(bot, &task, now)?;
        }
        Ok(())
    }

    fn worker_slot_free(&self, bot: &Bot) -> Result<bool> {
        let mine = runs::count_live(&self.conn, &bot.id, "worker")?;
        let all: u32 = runs::list_live(&self.conn)?
            .iter()
            .filter(|r| r.kind == "worker")
            .count() as u32;
        Ok(mine < bot.limits.max_concurrent_workers && all < self.cfg.max_global_workers)
    }

    /// A task waits while an active task of the same bot may write the same files.
    fn overlaps_active(&self, bot: &Bot, task: &Task) -> Result<bool> {
        let active = tasks::list_in(
            &self.conn,
            &bot.id,
            &[TaskState::Provisioning, TaskState::Running],
        )?;
        Ok(active
            .iter()
            .any(|other| scopes_overlap(&task.write_scope, &other.write_scope)))
    }

    fn dependencies(&self, task: &Task) -> Result<Deps> {
        let needed: Vec<&String> = task.depends_on.iter().chain(task.inputs.iter()).collect();
        for id in needed {
            let dep = tasks::get(&self.conn, id)?;
            match dep.state {
                TaskState::Failed | TaskState::Cancelled => {
                    return Ok(Deps::Failed(format!(
                        "it depends on task \"{}\", which {}",
                        dep.title,
                        dep.state.as_str()
                    )));
                }
                TaskState::Succeeded | TaskState::AwaitingApproval | TaskState::Publishing => {}
                _ => return Ok(Deps::Wait),
            }
            if task.inputs.contains(id) && dep.head_commit.is_none() {
                return Ok(Deps::Failed(format!(
                    "task \"{}\" produced no patch to combine",
                    dep.title
                )));
            }
        }
        Ok(Deps::Ready)
    }

    fn branch_for(bot: &Bot, task: &Task) -> String {
        format!("recode-bot/{}/{}", bot.id, task.id)
    }

    fn usd_budget_blocked(&self, bot: &Bot, spent: u64, day_cap: u64) -> Result<()> {
        let title = "Daily cloud USD limit reached";
        if inbox::has_pending(&self.conn, &bot.id, "budget", title)? {
            return Ok(());
        }
        inbox::create(
            &self.conn,
            &inbox::NewItem {
                bot_id: &bot.id,
                kind: "budget",
                title,
                why: &format!(
                    "The bot spent ${:.2} of its ${:.2} daily orbd USD cap (UTC). Raise the cap in Cloud Settings or wait until tomorrow.",
                    (spent as f64) / 1_000_000.0,
                    (day_cap as f64) / 1_000_000.0,
                ),
                recommendation: "Wait until UTC midnight or raise orbd.max_micro_usd_per_day.",
                ..inbox::NewItem::default()
            },
        )?;
        events::append(&self.conn, &note(&bot.id, None, "budget", title))?;
        Ok(())
    }

    /// Provision a worktree and start the worker (local jail or colocated `orbd`). Environment
    /// failures retry with backoff.
    fn start_task(&mut self, bot: &Bot, task: &Task, now: i64) -> Result<()> {
        tasks::transition(
            &self.conn,
            &task.id,
            TaskState::Queued,
            TaskState::Provisioning,
        )?;
        let attempt = task.attempt + 1;
        let branch = Self::branch_for(bot, task);
        let worktree = self.worktree_dir(&bot.id, &task.id);
        let project = Path::new(&bot.project_path);
        let start = match (task.base_commit.clone(), task.follows()) {
            (Some(base), _) => Ok(base),
            // A follow-up starts where its pull request was last pushed, on its own branch, so
            // a rejected attempt never ends up on the pull request.
            (None, Some(root)) => super::publish::follow_up_start(&self.conn, &bot.id, root),
            (None, None) => git::resolve_base(project, &bot.base_branch),
        };
        let provisioned = start.and_then(|base| {
            git::ensure_worktree(project, &worktree, &branch, &base).map(|()| base)
        });
        let base = match provisioned {
            Ok(base) => base,
            Err(e) => return self.provision_failed(bot, task, attempt, &e.to_string(), now),
        };
        tasks::set_workspace(&self.conn, &task.id, &base, &branch, attempt)?;
        let task = tasks::get(&self.conn, &task.id)?;
        let run_id = new_id("run_worker");
        let dir = self.task_dir(&bot.id, &task.id).join("runs").join(&run_id);
        std::fs::create_dir_all(&dir)?;
        let prompt = agent::worker_prompt(bot, &task);

        if bot.cloud.backend == WorkerBackendKind::Orbd {
            let key = submission_key(&bot.id, &task.id, attempt);
            runs::create_with_backend(
                &self.conn,
                &runs::NewRun {
                    bot_id: &bot.id,
                    task_id: Some(&task.id),
                    kind: "worker",
                    attempt,
                    dir: &dir.to_string_lossy(),
                    epoch: self.epoch,
                    cursor: 0,
                    reserved_requests: i64::from(task.max_requests),
                    deadline_at_ms: now + task.max_runtime_ms,
                },
                Some(&run_id),
                "orbd",
                Some(&key),
            )?;
            let req = WorkerRequest {
                submission_key: key,
                bot: bot.clone(),
                task: task.clone(),
                prompt,
                base_commit: base,
                branch: branch.clone(),
                worktree,
                run_dir: dir,
            };
            match self.orbd.submit(&req) {
                Ok(sub) => {
                    runs::mark_external_running(
                        &self.conn,
                        &run_id,
                        &sub.external_id,
                        sub.preview_url.as_deref(),
                    )?;
                    if let Some(url) = &sub.preview_url {
                        let mut outcomes = task.outcomes.clone();
                        outcomes.preview_url = Some(url.clone());
                        tasks::set_outcomes(&self.conn, &task.id, &outcomes)?;
                    }
                    self.report.started += 1;
                    tasks::transition(
                        &self.conn,
                        &task.id,
                        TaskState::Provisioning,
                        TaskState::Running,
                    )?;
                    let verb = if sub.reattached {
                        "Reattached to"
                    } else {
                        "Started"
                    };
                    let text = format!(
                        "{verb} orbd cloud worker {} for \"{}\" on branch {branch}.",
                        sub.external_id, task.title
                    );
                    events::append(
                        &self.conn,
                        &note(&bot.id, Some(&task.id), "task_started", &text),
                    )?;
                    return Ok(());
                }
                Err(e) => {
                    let msg = e.to_string();
                    runs::end(
                        &self.conn,
                        &run_id,
                        &runs::RunEnd {
                            state: "lost",
                            note: Some(&msg),
                            used_requests: Some(0),
                            ..runs::RunEnd::default()
                        },
                    )?;
                    return self.provision_failed(bot, &task, attempt, &msg, now);
                }
            }
        }

        let role = if task.mode == "investigate" {
            Role::Investigate
        } else {
            Role::Worker
        };
        let argv = agent::argv(
            &self.cfg.agent_bin,
            bot,
            role,
            self.cfg.isolation,
            &prompt,
            None,
            task.max_requests,
        );
        runs::create(
            &self.conn,
            &runs::NewRun {
                bot_id: &bot.id,
                task_id: Some(&task.id),
                kind: "worker",
                attempt,
                dir: &dir.to_string_lossy(),
                epoch: self.epoch,
                cursor: 0,
                reserved_requests: i64::from(task.max_requests),
                deadline_at_ms: now + task.max_runtime_ms,
            },
            Some(&run_id),
        )?;
        if let Err(e) = self.launch(&run_id, argv, &worktree, &dir) {
            return self.provision_failed(bot, &task, attempt, &e.to_string(), now);
        }
        tasks::transition(
            &self.conn,
            &task.id,
            TaskState::Provisioning,
            TaskState::Running,
        )?;
        let text = format!(
            "Started a worker for \"{}\" on branch {branch}.",
            task.title
        );
        events::append(
            &self.conn,
            &note(&bot.id, Some(&task.id), "task_started", &text),
        )?;
        Ok(())
    }

    fn provision_failed(
        &mut self,
        bot: &Bot,
        task: &Task,
        attempt: u32,
        reason: &str,
        now: i64,
    ) -> Result<()> {
        immediate(&mut self.conn, |tx| {
            if attempt < task.max_attempts {
                tasks::set_workspace_attempt(tx, &task.id, attempt)?;
                tasks::schedule_retry(tx, &task.id, Some(now + backoff(attempt)))?;
                tasks::transition(tx, &task.id, TaskState::Provisioning, TaskState::Queued)?;
                let text = format!(
                    "Could not prepare a workspace for \"{}\" ({reason}). Trying again (attempt {} of {}).",
                    task.title,
                    attempt + 1,
                    task.max_attempts
                );
                events::append(tx, &note(&bot.id, Some(&task.id), "task_retry", &text))?;
            } else {
                tasks::set_workspace_attempt(tx, &task.id, attempt)?;
                tasks::fail(tx, &task.id, TaskState::Provisioning, reason)?;
                let text = format!("Task \"{}\" failed: {reason}.", task.title);
                events::append(tx, &note(&bot.id, Some(&task.id), "task_failed", &text))?;
            }
            Ok(())
        })
    }

    /// Combine finished tasks on one branch with git, then verify the result.
    fn start_integration(&mut self, bot: &Bot, task: &Task, now: i64) -> Result<()> {
        tasks::transition(
            &self.conn,
            &task.id,
            TaskState::Queued,
            TaskState::Provisioning,
        )?;
        let project = Path::new(&bot.project_path);
        let branch = Self::branch_for(bot, task);
        let worktree = self.worktree_dir(&bot.id, &task.id);
        let base = match git::resolve_base(project, &bot.base_branch).and_then(|base| {
            git::ensure_worktree(project, &worktree, &branch, &base).map(|()| base)
        }) {
            Ok(base) => base,
            Err(e) => {
                return self.provision_failed(bot, task, task.attempt + 1, &e.to_string(), now);
            }
        };
        tasks::set_workspace(&self.conn, &task.id, &base, &branch, task.attempt + 1)?;
        for input in &task.inputs {
            let source = tasks::get(&self.conn, input)?;
            let Some(head) = &source.head_commit else {
                continue;
            };
            let conflicts =
                git::merge_into(&worktree, head, &format!("Combine \"{}\"", source.title))?;
            if !conflicts.is_empty() {
                return self.integration_conflict(bot, task, &source, &conflicts);
            }
        }
        let head = git::rev_parse(&worktree, "HEAD")?;
        let patch = git::patch(&worktree, &base, &head)?;
        let path = self
            .task_dir(&bot.id, &task.id)
            .join("artifacts")
            .join("integration-patch.diff");
        let owner = Owner {
            bot_id: &bot.id,
            task_id: Some(&task.id),
            run_id: None,
        };
        artifacts::write(&self.conn, owner, "patch", &patch.stat, &path, &patch.text)?;
        let mut outcomes = task.outcomes.clone();
        outcomes.patch_prepared = !patch.files.is_empty();
        tasks::set_patch(
            &self.conn,
            &task.id,
            Some(&head),
            Some(&patch.sha256),
            &patch.files,
        )?;
        tasks::set_outcomes(&self.conn, &task.id, &outcomes)?;
        if bot.verify_command.trim().is_empty() {
            tasks::transition(
                &self.conn,
                &task.id,
                TaskState::Provisioning,
                TaskState::Reviewing,
            )?;
            let text = format!(
                "Combined {} tasks into \"{}\". No verification command is set.",
                task.inputs.len(),
                task.title
            );
            events::append(
                &self.conn,
                &note(&bot.id, Some(&task.id), "worker_result", &text),
            )?;
            return Ok(());
        }
        tasks::transition(
            &self.conn,
            &task.id,
            TaskState::Provisioning,
            TaskState::Verifying,
        )?;
        self.start_verify(bot, &task.id, now)
    }

    fn integration_conflict(
        &mut self,
        bot: &Bot,
        task: &Task,
        source: &Task,
        files: &[String],
    ) -> Result<()> {
        let text = format!(
            "\"{}\" conflicts with the tasks before it in {}. The combined branch was not made.",
            source.title,
            files.join(", ")
        );
        immediate(&mut self.conn, |tx| {
            tasks::transition(tx, &task.id, TaskState::Provisioning, TaskState::Blocked)?;
            tasks::set_failure(tx, &task.id, Some(&text))?;
            inbox::create(
                tx,
                &inbox::NewItem {
                    bot_id: &bot.id,
                    task_id: Some(&task.id),
                    kind: "blocker",
                    title: &format!("Conflict while combining \"{}\"", task.title),
                    why: &text,
                    recommendation: "Ask the bot to redo one of the tasks on top of the other, or cancel one.",
                    evidence: serde_json::json!({"files": files, "task": source.id}),
                    ..inbox::NewItem::default()
                },
            )?;
            events::append(tx, &note(&bot.id, Some(&task.id), "conflict", &text))?;
            Ok(())
        })
    }

    /// Run the bot's verification command in the task's worktree, inside the jail.
    pub(crate) fn start_verify(&mut self, bot: &Bot, task_id: &str, now: i64) -> Result<()> {
        let worktree = self.worktree_dir(&bot.id, task_id);
        let command: Vec<OsString> = vec![
            "/bin/sh".into(),
            "-c".into(),
            bot.verify_command.clone().into(),
        ];
        let argv = match self.cfg.isolation {
            Isolation::Jail => recode_ffi::wrap_jail(&self.cfg.agent_bin, &worktree, &command)
                .map_err(|e| {
                    BotsError::Environment(format!("the sandbox jail could not start: {e}"))
                })?,
            Isolation::WorktreeOnly => command,
        };
        let run_id = new_id("run_verify");
        let dir: PathBuf = self.task_dir(&bot.id, task_id).join("runs").join(&run_id);
        std::fs::create_dir_all(&dir)?;
        runs::create(
            &self.conn,
            &runs::NewRun {
                bot_id: &bot.id,
                task_id: Some(task_id),
                kind: "verify",
                attempt: 1,
                dir: &dir.to_string_lossy(),
                epoch: self.epoch,
                cursor: 0,
                reserved_requests: 0,
                deadline_at_ms: now + bot.limits.max_verify_runtime_ms,
            },
            Some(&run_id),
        )?;
        self.launch(&run_id, argv, &worktree, &dir)
    }
}

enum Deps {
    Ready,
    Wait,
    Failed(String),
}

/// The literal part of a glob before its first wildcard.
fn literal_prefix(glob: &str) -> &str {
    let end = glob.find(['*', '?', '[', '{']).unwrap_or(glob.len());
    &glob[..end]
}

/// Whether two write scopes may touch the same file. Conservative: an empty scope means "any
/// file", and two globs overlap when one's literal prefix starts with the other's.
pub(crate) fn scopes_overlap(a: &[String], b: &[String]) -> bool {
    if a.is_empty() || b.is_empty() {
        return true;
    }
    a.iter().any(|x| {
        b.iter().any(|y| {
            let (px, py) = (literal_prefix(x), literal_prefix(y));
            px.starts_with(py) || py.starts_with(px)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn scope_overlap_is_conservative() {
        assert!(scopes_overlap(&[], &v(&["src/**"])));
        assert!(scopes_overlap(&v(&["src/**"]), &v(&["src/lib.rs"])));
        assert!(!scopes_overlap(&v(&["docs/**"]), &v(&["src/**"])));
        assert!(!scopes_overlap(&v(&["README.md"]), &v(&["CHANGELOG.md"])));
    }
}
