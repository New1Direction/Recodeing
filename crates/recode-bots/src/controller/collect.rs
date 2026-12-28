//! Turning finished runs into state. Each collector closes the run and applies its effects in
//! one transaction, so a crash leaves either both or neither.

use super::{Controller, LEAD_MAX_ATTEMPTS};
use crate::actions;
use crate::agent::{self, Output};
use crate::db::immediate;
use crate::error::{BotsError, Result};
use crate::git;
use crate::model::{Bot, Run, Task, TaskState};
use crate::proc;
use crate::store::artifacts::{self, Owner};
use crate::store::{bots, clean, events, inbox, runs, tasks};
use std::path::{Path, PathBuf};

const MAX_STDOUT: usize = 4 * 1024 * 1024;
const MAX_LOG: usize = 256 * 1024;

fn run_end<'a>(code: i64, output: Option<&Output>, note: Option<&'a str>) -> runs::RunEnd<'a> {
    let usage = output.and_then(|o| o.usage.as_ref());
    // `recode` counts the requests that were answered. A run that an error cut short may have sent
    // one more, so its reservation stays.
    let all_answered = output.is_some_and(|o| o.ok || o.code.is_some());
    runs::RunEnd {
        state: "exited",
        exit_code: Some(code),
        used_requests: usage.filter(|_| all_answered).and_then(|u| u.requests),
        usage: usage.and_then(|u| serde_json::to_value(u).ok()),
        cost_micro_usd: usage.and_then(|u| u.spent_micro_usd),
        note,
    }
}

fn event<'a>(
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
    pub(crate) fn finish_run(&mut self, run: &Run, code: i64, now: i64) -> Result<()> {
        self.report.collected += 1;
        self.children.remove(&run.id);
        let dir = PathBuf::from(&run.dir);
        match run.kind.as_str() {
            "lead" => {
                let stdout = proc::read_capped(&dir.join("stdout"), MAX_STDOUT)?;
                self.collect_lead(run, code, agent::parse_output(&stdout))
            }
            "worker" => {
                let stdout = proc::read_capped(&dir.join("stdout"), MAX_STDOUT)?;
                self.collect_worker(run, code, agent::parse_output(&stdout), now)
            }
            "verify" => self.collect_verify(run, code),
            other => Err(BotsError::invalid(format!("unknown run kind `{other}`"))),
        }
    }

    fn collect_lead(&mut self, run: &Run, code: i64, output: Option<Output>) -> Result<()> {
        let bot = bots::get(&self.conn, &run.bot_id)?;
        let parsed = match &output {
            None => Err(format!(
                "the lead agent exited with code {code} without a result"
            )),
            Some(o) if !o.ok => Err(format!("the lead agent failed: {}", o.error_text())),
            Some(o) => actions::extract(&o.text).map_err(|e| e.to_string()),
        };
        let actions = match parsed {
            Ok(actions) => actions,
            Err(reason) => {
                let end = run_end(code, output.as_ref(), Some(&reason));
                if runs::end(&self.conn, &run.id, &end)? {
                    self.lead_failed(run, &reason)?;
                }
                return Ok(());
            }
        };
        let text = output.as_ref().map(|o| o.text.as_str()).unwrap_or_default();
        let reply = match &actions {
            Some(a) if !a.reply.trim().is_empty() => a.reply.trim().to_owned(),
            _ => actions::strip_block(text),
        };
        let end = run_end(code, output.as_ref(), None);
        immediate(&mut self.conn, |tx| {
            if !runs::end(tx, &run.id, &end)? {
                return Ok(());
            }
            if !reply.is_empty() {
                events::append(
                    tx,
                    &events::NewEvent {
                        actor: events::actor::BOT,
                        ..event(&bot.id, None, "bot_message", &reply)
                    },
                )?;
            }
            let created = match actions {
                Some(actions) => super::apply::apply(tx, &bot, &actions)?,
                None => Vec::new(),
            };
            // A Slack thread or Linear issue read in this wake follows the work it started.
            let said = (!reply.is_empty()).then_some(reply.as_str());
            crate::store::links::note_wake(
                tx,
                &bot.id,
                bot.lead_cursor,
                run.cursor,
                &created,
                said,
            )?;
            bots::set_lead_cursor(tx, &bot.id, run.cursor)
        })
    }

    /// A lead run failed. Retry with backoff (the wake logic waits), or give up after
    /// [`LEAD_MAX_ATTEMPTS`] and ask you.
    pub(crate) fn lead_failed(&mut self, run: &Run, reason: &str) -> Result<()> {
        let bot = bots::get(&self.conn, &run.bot_id)?;
        let attempts = runs::failed_lead_attempts(&self.conn, &bot.id, bot.lead_cursor)?;
        immediate(&mut self.conn, |tx| {
            if attempts < LEAD_MAX_ATTEMPTS {
                let text = format!("The lead agent failed ({reason}). Trying again shortly.");
                events::append(tx, &event(&bot.id, None, "lead_retry", &text))?;
                return Ok(());
            }
            let text = format!(
                "The bot could not respond after {attempts} attempts: {reason}. Send a message to try again."
            );
            crate::store::links::note_wake(
                tx,
                &bot.id,
                bot.lead_cursor,
                run.cursor,
                &[],
                Some(
                    "The bot could not respond to this. Someone needs to look at it in Recodeing.",
                ),
            )?;
            bots::set_lead_cursor(tx, &bot.id, run.cursor)?;
            events::append(tx, &event(&bot.id, None, "lead_failed", &text))?;
            let title = "The bot could not respond";
            if !inbox::has_pending(tx, &bot.id, "blocker", title)? {
                inbox::create(
                    tx,
                    &inbox::NewItem {
                        bot_id: &bot.id,
                        kind: "blocker",
                        title,
                        why: &text,
                        recommendation: "Check the model settings and sign-in, then send the bot a message.",
                        ..inbox::NewItem::default()
                    },
                )?;
            }
            Ok(())
        })
    }

    fn collect_worker(
        &mut self,
        run: &Run,
        code: i64,
        output: Option<Output>,
        now: i64,
    ) -> Result<()> {
        let task_id = run
            .task_id
            .clone()
            .ok_or_else(|| BotsError::invalid("worker run without task"))?;
        let task = tasks::get(&self.conn, &task_id)?;
        let bot = bots::get(&self.conn, &run.bot_id)?;
        if task.state != TaskState::Running {
            runs::end(
                &self.conn,
                &run.id,
                &run_end(code, output.as_ref(), Some("task no longer running")),
            )?;
            return Ok(());
        }
        self.save_worker_logs(run, &task, output.as_ref())?;
        let failure = match &output {
            None => Some(format!(
                "the worker exited with code {code} without a result"
            )),
            Some(o) if !o.ok => Some(format!("the worker reported an error: {}", o.error_text())),
            Some(_) if code != 0 => Some(format!("the worker exited with code {code}")),
            Some(_) => None,
        };
        if task.mode == "investigate" {
            let report = output.as_ref().map(|o| clean(&o.text)).unwrap_or_default();
            let end = run_end(code, output.as_ref(), None);
            return match failure {
                Some(reason) => immediate(&mut self.conn, |tx| {
                    if !runs::end(tx, &run.id, &end)? {
                        return Ok(());
                    }
                    tasks::fail(tx, &task.id, TaskState::Running, &reason)?;
                    let text = format!("Investigation \"{}\" failed: {reason}.", task.title);
                    events::append(tx, &event(&bot.id, Some(&task.id), "task_failed", &text))?;
                    Ok(())
                }),
                None => {
                    let mut outcomes = task.outcomes.clone();
                    outcomes.investigation_report = Some(report);
                    immediate(&mut self.conn, |tx| {
                        if !runs::end(tx, &run.id, &end)? {
                            return Ok(());
                        }
                        tasks::set_outcomes(tx, &task.id, &outcomes)?;
                        tasks::transition(tx, &task.id, TaskState::Running, TaskState::Reviewing)?;
                        let text = format!(
                            "Investigation \"{}\" finished with a read-only report ready for review.",
                            task.title
                        );
                        events::append(
                            tx,
                            &event(&bot.id, Some(&task.id), "worker_result", &text),
                        )?;
                        Ok(())
                    })
                }
            };
        }
        let result = match failure {
            Some(reason) => Err(reason),
            None => self
                .capture_patch(&bot, &task, run)
                .map_err(|e| e.to_string()),
        };
        let end = run_end(code, output.as_ref(), None);
        match result {
            Err(reason) => immediate(&mut self.conn, |tx| {
                if !runs::end(tx, &run.id, &end)? {
                    return Ok(());
                }
                tasks::fail(tx, &task.id, TaskState::Running, &reason)?;
                let text = format!("Task \"{}\" failed: {reason}.", task.title);
                events::append(tx, &event(&bot.id, Some(&task.id), "task_failed", &text))?;
                Ok(())
            }),
            Ok(capture) => self.record_capture(&bot, &task, run, &end, capture, now),
        }
    }

    fn save_worker_logs(&mut self, run: &Run, task: &Task, output: Option<&Output>) -> Result<()> {
        let owner = Owner {
            bot_id: &run.bot_id,
            task_id: Some(&task.id),
            run_id: Some(&run.id),
        };
        let art = self.task_dir(&run.bot_id, &task.id).join("artifacts");
        if let Some(o) = output.filter(|o| !o.text.trim().is_empty()) {
            let path = art.join(format!("{}-summary.md", run.id));
            artifacts::write(
                &self.conn,
                owner,
                "summary",
                "Worker summary",
                &path,
                &clean(&o.text),
            )?;
        }
        let stderr = proc::read_capped(&Path::new(&run.dir).join("stderr"), 64 * 1024)?;
        if !stderr.trim().is_empty() {
            let path = art.join(format!("{}-stderr.log", run.id));
            artifacts::write(
                &self.conn,
                owner,
                "stderr",
                "Worker errors",
                &path,
                &clean(&stderr),
            )?;
        }
        Ok(())
    }

    /// Commit everything in `worktree`. When that is refused, a note beside it keeps [`Controller::sweep_worktrees`]
    /// from removing the only copy of the work, also after a restart.
    fn commit_or_keep(&self, bot: &Bot, task: &Task, worktree: &Path, message: &str) -> Result<()> {
        let note = self.kept_note(&bot.id, &task.id);
        let project = Path::new(&bot.project_path);
        let Err(refused) = git::commit_all(project, worktree, message) else {
            return match std::fs::remove_file(&note) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
                _ => Ok(()),
            };
        };
        std::fs::write(&note, refused.to_string())?;
        Err(BotsError::Kept {
            why: refused.to_string(),
            folder: worktree.display().to_string(),
        })
    }

    /// Commit what the worker changed and check it against the task's limits.
    fn capture_patch(&mut self, bot: &Bot, task: &Task, run: &Run) -> Result<Capture> {
        let project = Path::new(&bot.project_path);
        let worktree = self.worktree_dir(&bot.id, &task.id);
        let base = task
            .base_commit
            .clone()
            .ok_or_else(|| BotsError::invalid("task has no base commit"))?;
        let message = format!("{}\n\nRecodeing bot task {}", task.title, task.id);
        self.commit_or_keep(bot, task, &worktree, &message)?;
        let head = git::rev_parse_in(project, &worktree, "HEAD")?;
        if head == base {
            return Ok(Capture::default());
        }
        let patch = git::patch(project, &worktree, &base, &head)?;
        if clean(&patch.text) != patch.text {
            return Err(BotsError::Denied(
                "the patch contains text that looks like a secret; it was not kept".into(),
            ));
        }
        let path = self
            .task_dir(&bot.id, &task.id)
            .join("artifacts")
            .join(format!("{}-patch.diff", run.id));
        let owner = Owner {
            bot_id: &bot.id,
            task_id: Some(&task.id),
            run_id: Some(&run.id),
        };
        artifacts::write(&self.conn, owner, "patch", &patch.stat, &path, &patch.text)?;
        let outside = outside_scope(&task.write_scope, &patch.files)?;
        if !outside.is_empty() {
            return Err(BotsError::Denied(format!(
                "the worker changed files outside its write scope: {}",
                outside.join(", ")
            )));
        }
        let conflicts = self.sibling_conflicts(bot, task, &head, &patch.files)?;
        Ok(Capture {
            head: Some(head),
            sha256: Some(patch.sha256),
            files: patch.files,
            conflicts,
        })
    }

    fn record_capture(
        &mut self,
        bot: &Bot,
        task: &Task,
        run: &Run,
        end: &runs::RunEnd<'_>,
        capture: Capture,
        now: i64,
    ) -> Result<()> {
        let has_patch = capture.head.is_some();
        let verify = has_patch && !bot.verify_command.trim().is_empty();
        let mut outcomes = task.outcomes.clone();
        outcomes.patch_prepared = has_patch;
        outcomes.checks_passed = None;
        outcomes.reviewed = false;
        outcomes.approved = false;
        immediate(&mut self.conn, |tx| {
            if !runs::end(tx, &run.id, end)? {
                return Ok(());
            }
            tasks::set_patch(
                tx,
                &task.id,
                capture.head.as_deref(),
                capture.sha256.as_deref(),
                &capture.files,
            )?;
            tasks::set_outcomes(tx, &task.id, &outcomes)?;
            if verify {
                tasks::transition(tx, &task.id, TaskState::Running, TaskState::Verifying)?;
            } else {
                tasks::transition(tx, &task.id, TaskState::Running, TaskState::Reviewing)?;
                let text = if has_patch {
                    format!(
                        "Task \"{}\" is ready for review: {}. No verification command is set, so checks were not run.",
                        task.title,
                        super::files_changed(capture.files.len())
                    )
                } else {
                    format!(
                        "Task \"{}\" finished without changing any files.",
                        task.title
                    )
                };
                events::append(tx, &event(&bot.id, Some(&task.id), "worker_result", &text))?;
            }
            for (other, files) in &capture.conflicts {
                let text = format!(
                    "Task \"{}\" and task {other} both change {} and do not merge cleanly. Sequence them or integrate them.",
                    task.title,
                    files.join(", ")
                );
                events::append(tx, &event(&bot.id, Some(&task.id), "conflict", &text))?;
            }
            Ok(())
        })?;
        if verify && let Err(e) = self.start_verify(bot, &task.id, now) {
            {
                let reason = format!("verification could not start: {e}");
                tasks::fail(&self.conn, &task.id, TaskState::Verifying, &reason)?;
                let text = format!("Task \"{}\" failed: {reason}.", task.title);
                events::append(
                    &self.conn,
                    &event(&bot.id, Some(&task.id), "task_failed", &text),
                )?;
            }
        }
        Ok(())
    }

    /// Other open tasks of the bot whose patches touch the same files and do not merge with
    /// `head`.
    fn sibling_conflicts(
        &self,
        bot: &Bot,
        task: &Task,
        head: &str,
        files: &[String],
    ) -> Result<Vec<(String, Vec<String>)>> {
        let project = Path::new(&bot.project_path);
        let mut found = Vec::new();
        for other in tasks::list(&self.conn, &bot.id)? {
            if other.id == task.id || other.state.is_terminal() || other.kind != "change" {
                continue;
            }
            let Some(other_head) = &other.head_commit else {
                continue;
            };
            if !other.changed_files.iter().any(|f| files.contains(f)) {
                continue;
            }
            let conflicts = git::merge_conflicts(project, head, other_head)?;
            if !conflicts.is_empty() {
                found.push((other.id.clone(), conflicts));
            }
        }
        Ok(found)
    }

    pub(crate) fn collect_verify(&mut self, run: &Run, code: i64) -> Result<()> {
        let task_id = run
            .task_id
            .clone()
            .ok_or_else(|| BotsError::invalid("verify run without task"))?;
        let task = tasks::get(&self.conn, &task_id)?;
        let bot = bots::get(&self.conn, &run.bot_id)?;
        let end = runs::RunEnd {
            state: "exited",
            exit_code: Some(code),
            used_requests: Some(0),
            cost_micro_usd: Some(0),
            ..runs::RunEnd::default()
        };
        if task.state != TaskState::Verifying {
            runs::end(&self.conn, &run.id, &end)?;
            return Ok(());
        }
        let dir = Path::new(&run.dir);
        let log = format!(
            "$ {}\nexit code {code}\n\n{}\n{}",
            bot.verify_command,
            proc::read_capped(&dir.join("stdout"), MAX_LOG)?,
            proc::read_capped(&dir.join("stderr"), MAX_LOG)?
        );
        let path = self
            .task_dir(&bot.id, &task.id)
            .join("artifacts")
            .join(format!("{}-verification.log", run.id));
        let owner = Owner {
            bot_id: &bot.id,
            task_id: Some(&task.id),
            run_id: Some(&run.id),
        };
        let passed = code == 0;
        let label = if passed {
            "Checks passed"
        } else {
            "Checks failed"
        };
        artifacts::write(
            &self.conn,
            owner,
            "verification",
            label,
            &path,
            &clean(&log),
        )?;
        let _ = git::clean_worktree(
            Path::new(&bot.project_path),
            &self.worktree_dir(&bot.id, &task.id),
        );
        let mut outcomes = task.outcomes.clone();
        outcomes.checks_passed = Some(passed);
        immediate(&mut self.conn, |tx| {
            if !runs::end(tx, &run.id, &end)? {
                return Ok(());
            }
            tasks::set_outcomes(tx, &task.id, &outcomes)?;
            tasks::transition(tx, &task.id, TaskState::Verifying, TaskState::Reviewing)?;
            let text = format!(
                "Task \"{}\" is ready for review: {}, checks {}.",
                task.title,
                super::files_changed(task.changed_files.len()),
                if passed { "passed" } else { "FAILED" }
            );
            events::append(
                tx,
                &events::NewEvent {
                    data: Some(serde_json::json!({"checks_passed": passed, "exit_code": code})),
                    ..event(&bot.id, Some(&task.id), "worker_result", &text)
                },
            )?;
            Ok(())
        })
    }

    /// Collect artifacts, verified diff, spend, and preview URL from a completed `orbd` worker.
    pub(crate) fn finish_orbd_run(&mut self, run: &Run, bot: &Bot, now: i64) -> Result<()> {
        self.report.collected += 1;
        let task_id = run
            .task_id
            .clone()
            .ok_or_else(|| BotsError::invalid("orbd worker run without task"))?;
        let task = tasks::get(&self.conn, &task_id)?;
        let outcome = self.orbd.collect(run, bot, &task)?;
        runs::set_cloud_telemetry(
            &self.conn,
            &run.id,
            outcome.cost_micro_usd,
            outcome.preview_url.as_deref(),
        )?;
        let owner = Owner {
            bot_id: &bot.id,
            task_id: Some(&task.id),
            run_id: Some(&run.id),
        };
        let art = self.task_dir(&bot.id, &task.id).join("artifacts");
        if !outcome.summary.trim().is_empty() {
            let path = art.join(format!("{}-summary.md", run.id));
            let _ = artifacts::write(
                &self.conn,
                owner,
                "summary",
                "orbd worker summary",
                &path,
                &clean(&outcome.summary),
            );
        }
        if let Some(receipt) = &outcome.receipt_json {
            let path = art.join(format!("{}-receipt.json", run.id));
            let _ = artifacts::write(
                &self.conn,
                owner,
                "verification",
                "orbd completion receipt",
                &path,
                &clean(receipt),
            );
        }
        let end = runs::RunEnd {
            state: "exited",
            exit_code: Some(if outcome.ok { 0 } else { 1 }),
            used_requests: outcome.used_requests,
            usage: Some(outcome.usage.clone()),
            cost_micro_usd: outcome.cost_micro_usd,
            note: outcome.error.as_deref(),
        };
        if task.state != TaskState::Running {
            runs::end(&self.conn, &run.id, &end)?;
            return Ok(());
        }
        if !outcome.ok {
            let reason = outcome
                .error
                .clone()
                .unwrap_or_else(|| "orbd worker failed".to_owned());
            return immediate(&mut self.conn, |tx| {
                if !runs::end(tx, &run.id, &end)? {
                    return Ok(());
                }
                tasks::fail(tx, &task.id, TaskState::Running, &reason)?;
                let text = format!("Cloud task \"{}\" failed: {reason}.", task.title);
                events::append(tx, &event(&bot.id, Some(&task.id), "task_failed", &text))?;
                Ok(())
            });
        }
        if task.mode == "investigate" {
            let mut outcomes = task.outcomes.clone();
            outcomes.cost_micro_usd = outcome.cost_micro_usd.and_then(|c| u64::try_from(c).ok());
            outcomes.preview_url = outcome.preview_url.clone().or(outcomes.preview_url);
            outcomes.investigation_report = Some(clean(&outcome.summary));
            return immediate(&mut self.conn, |tx| {
                if !runs::end(tx, &run.id, &end)? {
                    return Ok(());
                }
                tasks::set_outcomes(tx, &task.id, &outcomes)?;
                tasks::transition(tx, &task.id, TaskState::Running, TaskState::Reviewing)?;
                let text = format!(
                    "Cloud investigation \"{}\" finished and is ready for review.",
                    task.title
                );
                events::append(tx, &event(&bot.id, Some(&task.id), "worker_result", &text))?;
                Ok(())
            });
        }
        if let Some(diff) = &outcome.diff {
            let worktree = self.worktree_dir(&bot.id, &task.id);
            if let Err(e) = git::apply_patch(Path::new(&bot.project_path), &worktree, diff) {
                let reason = format!("could not apply orbd verified diff locally: {e}");
                return immediate(&mut self.conn, |tx| {
                    if !runs::end(tx, &run.id, &end)? {
                        return Ok(());
                    }
                    tasks::fail(tx, &task.id, TaskState::Running, &reason)?;
                    events::append(
                        tx,
                        &event(
                            &bot.id,
                            Some(&task.id),
                            "task_failed",
                            &format!("Cloud task \"{}\" failed: {reason}.", task.title),
                        ),
                    )?;
                    Ok(())
                });
            }
        }
        let capture = match self.capture_patch(bot, &task, run) {
            Ok(c) => c,
            Err(e) => {
                let reason = e.to_string();
                return immediate(&mut self.conn, |tx| {
                    if !runs::end(tx, &run.id, &end)? {
                        return Ok(());
                    }
                    tasks::fail(tx, &task.id, TaskState::Running, &reason)?;
                    events::append(
                        tx,
                        &event(
                            &bot.id,
                            Some(&task.id),
                            "task_failed",
                            &format!("Cloud task \"{}\" failed: {reason}.", task.title),
                        ),
                    )?;
                    Ok(())
                });
            }
        };
        // `orbd` already ran independent fresh-sandbox verification when `checks_passed` is Some.
        if outcome.checks_passed.is_some() {
            let mut outcomes = task.outcomes.clone();
            outcomes.patch_prepared = capture.head.is_some();
            outcomes.checks_passed = outcome.checks_passed;
            outcomes.reviewed = false;
            outcomes.approved = false;
            outcomes.cost_micro_usd = outcome.cost_micro_usd.and_then(|c| u64::try_from(c).ok());
            outcomes.preview_url = outcome.preview_url.clone().or(outcomes.preview_url);
            return immediate(&mut self.conn, |tx| {
                if !runs::end(tx, &run.id, &end)? {
                    return Ok(());
                }
                tasks::set_patch(
                    tx,
                    &task.id,
                    capture.head.as_deref(),
                    capture.sha256.as_deref(),
                    &capture.files,
                )?;
                tasks::set_outcomes(tx, &task.id, &outcomes)?;
                tasks::transition(tx, &task.id, TaskState::Running, TaskState::Reviewing)?;
                let text = format!(
                    "Cloud task \"{}\" is ready for review: {}, checks {}.",
                    task.title,
                    super::files_changed(capture.files.len()),
                    if outcome.checks_passed == Some(true) {
                        "passed in orbd"
                    } else {
                        "FAILED"
                    }
                );
                events::append(tx, &event(&bot.id, Some(&task.id), "worker_result", &text))?;
                Ok(())
            });
        }
        self.record_capture(bot, &task, run, &end, capture, now)
    }
}

/// What a worker left behind.
#[derive(Clone, Debug, Default)]
struct Capture {
    head: Option<String>,
    sha256: Option<String>,
    files: Vec<String>,
    conflicts: Vec<(String, Vec<String>)>,
}

/// Files that match none of `scope`'s globs. An empty scope allows everything.
pub(crate) fn outside_scope(scope: &[String], files: &[String]) -> Result<Vec<String>> {
    if scope.is_empty() {
        return Ok(Vec::new());
    }
    let mut builder = globset::GlobSetBuilder::new();
    for glob in scope {
        builder.add(
            globset::Glob::new(glob)
                .map_err(|e| BotsError::invalid(format!("write scope `{glob}`: {e}")))?,
        );
    }
    let set = builder
        .build()
        .map_err(|e| BotsError::invalid(format!("write scope: {e}")))?;
    Ok(files.iter().filter(|f| !set.is_match(f)).cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_cut_short_reports_its_cost_and_keeps_its_requests_reserved() {
        let recorded = |line: &str| {
            let end = run_end(1, agent::parse_output(line).as_ref(), None);
            (end.used_requests, end.cost_micro_usd)
        };
        let usage = r#""usage":{"requests":2,"spent_micro_usd":400}"#;
        assert_eq!(
            recorded(&format!(r#"{{"ok":true,{usage}}}"#)),
            (Some(2), Some(400))
        );
        assert_eq!(
            recorded(&format!(r#"{{"ok":false,"error":"stopped",{usage}}}"#)),
            (None, Some(400))
        );
        let refused = r#""code":"approval_unavailable","error":"refused""#;
        assert_eq!(
            recorded(&format!(r#"{{"ok":false,{refused},{usage}}}"#)),
            (Some(2), Some(400))
        );
        let unknown = r#""usage":{"requests":2,"spent_micro_usd":null}"#;
        assert_eq!(
            recorded(&format!(r#"{{"ok":false,"error":"lost",{unknown}}}"#)),
            (None, None)
        );
    }

    #[test]
    fn scope_check_finds_files_outside() {
        let scope = vec!["src/**".to_owned(), "README.md".to_owned()];
        let files = vec![
            "src/a.rs".to_owned(),
            "README.md".to_owned(),
            "Cargo.toml".to_owned(),
        ];
        assert_eq!(
            outside_scope(&scope, &files).unwrap(),
            vec!["Cargo.toml".to_owned()]
        );
        assert!(outside_scope(&[], &files).unwrap().is_empty());
    }
}
