//! Serialized 3-tier no-PR Release Controller.
//!
//! Pipeline for accepted, verified tasks when `effective_delivery_mode` is `StagedPromote` or
//! `AutoDeploy`:
//!   `queued -> integrating (rebase/merge + re-verify if base moved) -> staging (deploy staged
//!   prod + staged health check) -> awaiting_promote (StagedPromote) | promoting (AutoDeploy) ->
//!   checking_health (live prod check) -> live` — or ownership-checked `rolling_back -> rolled_back`.

use super::Controller;
use crate::cloud_model::{DeliveryMode, Release, ReleaseState};
use crate::db::immediate;
use crate::deploy::StageRequest;
use crate::error::{BotsError, Result};
use crate::git;
use crate::model::{Bot, Task, TaskState};
use crate::store::notifications::{self, NewNotification};
use crate::store::{artifacts, events, inbox, releases, tasks};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The exact action payload a `promote_release` approval in `Needs you` is cryptographically bound to.
pub(crate) fn promote_action(release: &Release) -> serde_json::Value {
    serde_json::json!({
        "kind": "promote_release",
        "release": release.id,
        "task": release.task_id,
        "integrated_commit": release.integrated_commit,
        "deployment_id": release.deployment_id,
        "staged_url": release.staged_url,
    })
}

fn note(conn: &Connection, bot: &Bot, task_id: &str, kind: &str, text: &str) -> Result<()> {
    events::append(
        conn,
        &events::NewEvent {
            bot_id: &bot.id,
            task_id: Some(task_id),
            kind,
            actor: events::actor::CONTROLLER,
            text,
            data: None,
        },
    )?;
    Ok(())
}

fn push_alert(conn: &Connection, alert: NewNotification<'_>) {
    let _ = notifications::enqueue(conn, &alert);
}

impl Controller {
    fn release_worktree_dir(&self, bot_id: &str, release_id: &str) -> PathBuf {
        self.bot_dir(bot_id).join("releases").join(release_id)
    }

    /// Advance the bot's serialized release queue one step. At most one release per bot holds the
    /// active queue lock (`integrating | staging | promoting | checking_health | rolling_back`).
    pub(crate) fn advance_releases(&mut self, bot: &Bot, now: i64) -> Result<()> {
        // 1. Handle any in-flight active release first (serializes merges/promotions per project).
        let active = releases::list_in(
            &self.conn,
            &bot.id,
            &[
                ReleaseState::RollingBack,
                ReleaseState::CheckingHealth,
                ReleaseState::Promoting,
                ReleaseState::Staging,
                ReleaseState::Integrating,
            ],
        )?;
        if let Some(rel) = active.into_iter().next() {
            return self.step_release(bot, &rel, now);
        }
        // 2. No active release holds the queue lock; admit the next queued release FIFO.
        let queued = releases::list_in(&self.conn, &bot.id, &[ReleaseState::Queued])?;
        if let Some(rel) = queued.into_iter().next() {
            releases::transition(
                &self.conn,
                &rel.id,
                ReleaseState::Queued,
                ReleaseState::Integrating,
            )?;
            let updated = releases::get(&self.conn, &rel.id)?;
            return self.step_release(bot, &updated, now);
        }
        Ok(())
    }

    fn step_release(&mut self, bot: &Bot, rel: &Release, now: i64) -> Result<()> {
        match rel.state {
            ReleaseState::Integrating => self.integrate_release(bot, rel, now),
            ReleaseState::Staging => self.stage_release(bot, rel),
            ReleaseState::Promoting => self.promote_release_step(bot, rel, now),
            ReleaseState::CheckingHealth => self.check_live_health(bot, rel, now),
            ReleaseState::RollingBack => self.rollback_release_step(bot, rel, now),
            _ => Ok(()),
        }
    }

    /// Step 1: Integrate `source_commit` with current `base_branch` head; if base moved, re-run
    /// `verify_command` on the combined commit before staging!
    fn integrate_release(&mut self, bot: &Bot, rel: &Release, _now: i64) -> Result<()> {
        let task = tasks::get(&self.conn, &rel.task_id)?;
        let project = Path::new(&bot.project_path);
        let current_base = git::resolve_base(project, &bot.base_branch)?;
        let wt = self.release_worktree_dir(&bot.id, &rel.id);

        let integrated_commit = if current_base == rel.base_commit {
            // Base did not move since worker verification: check out the verified commit directly.
            git::prepare_detached_worktree(project, &wt, &rel.source_commit)?;
            rel.source_commit.clone()
        } else {
            let conflicts = git::merge_conflicts(project, &current_base, &rel.source_commit)?;
            if !conflicts.is_empty() {
                return self.fail_release(
                    bot,
                    &task,
                    rel,
                    ReleaseState::Integrating,
                    &format!(
                        "{} moved and conflicts with \"{}\" in {}",
                        bot.base_branch,
                        task.title,
                        conflicts.join(", ")
                    ),
                );
            }
            git::prepare_detached_worktree(project, &wt, &current_base)?;
            let merge_conflicts = git::merge_into(
                project,
                &wt,
                &rel.source_commit,
                &format!("Release {}\n\nTask {}", task.title, task.id),
            )?;
            if !merge_conflicts.is_empty() {
                return self.fail_release(
                    bot,
                    &task,
                    rel,
                    ReleaseState::Integrating,
                    &format!(
                        "merge conflict combining \"{}\" onto {} in {}",
                        task.title,
                        bot.base_branch,
                        merge_conflicts.join(", ")
                    ),
                );
            }
            let combined = git::rev_parse_in(project, &wt, "HEAD")?;
            // Critical safety invariant: base moved, so re-verify on the combined revision!
            if !bot.verify_command.trim().is_empty() {
                let verify_out = run_release_verify(&wt, &bot.verify_command)?;
                let art_path = self
                    .task_dir(&bot.id, &task.id)
                    .join("artifacts")
                    .join(format!("{}-reverify.log", rel.id));
                let _ = artifacts::write(
                    &self.conn,
                    artifacts::Owner {
                        bot_id: &bot.id,
                        task_id: Some(&task.id),
                        run_id: None,
                    },
                    "verification",
                    if verify_out.0 {
                        "Re-verify on integrated head passed"
                    } else {
                        "Re-verify on integrated head failed"
                    },
                    &art_path,
                    &crate::store::clean(&verify_out.1),
                );
                if !verify_out.0 {
                    let _ = git::remove_worktree(project, &wt);
                    return self.fail_release(
                        bot,
                        &task,
                        rel,
                        ReleaseState::Integrating,
                        "checks failed after rebasing/merging onto the latest base branch",
                    );
                }
            }
            combined
        };

        releases::set_integrated(&self.conn, &rel.id, &integrated_commit)?;
        releases::transition(
            &self.conn,
            &rel.id,
            ReleaseState::Integrating,
            ReleaseState::Staging,
        )?;
        let updated = releases::get(&self.conn, &rel.id)?;
        self.stage_release(bot, &updated)
    }

    /// Step 2: Build an immutable staged production deploy and verify staged health BEFORE prod.
    fn stage_release(&mut self, bot: &Bot, rel: &Release) -> Result<()> {
        let task = tasks::get(&self.conn, &rel.task_id)?;
        let wt = self.release_worktree_dir(&bot.id, &rel.id);
        let commit = rel
            .integrated_commit
            .clone()
            .unwrap_or_else(|| rel.source_commit.clone());
        // What the deployer uploads leaves this computer here, long before anything is pushed.
        if let Err(refused) = git::ready_to_upload(Path::new(&bot.project_path), &wt, &commit) {
            let reason = match &refused {
                BotsError::Outgoing(refused) => refused.reason(),
                other => other.to_string(),
            };
            let reason = format!("nothing was uploaded, because {reason}");
            return self.fail_release(bot, &task, rel, ReleaseState::Staging, &reason);
        }
        let staged = match self.deployer.stage(&StageRequest {
            worktree: wt,
            commit: commit.clone(),
            config: bot.cloud.delivery.clone(),
        }) {
            Ok(s) => s,
            Err(e) => {
                return self.fail_release(
                    bot,
                    &task,
                    rel,
                    ReleaseState::Staging,
                    &format!("staging deployment failed: {e}"),
                );
            }
        };

        let health_path = bot.cloud.delivery.health_path.as_deref().unwrap_or("/");
        let health_expect = bot.cloud.delivery.health_expect.as_deref();
        let staged_health = self
            .health
            .check(&staged.staged_url, health_path, health_expect);
        let health_json = serde_json::json!({ "staged": staged_health });
        releases::set_staged(
            &self.conn,
            &rel.id,
            &staged.deployment_id,
            &staged.staged_url,
            staged.previous_deployment_id.as_deref(),
            &health_json,
        )?;
        if !staged_health.ok {
            return self.fail_release(
                bot,
                &task,
                rel,
                ReleaseState::Staging,
                &format!(
                    "staged health check failed for {}: {}",
                    staged.staged_url, staged_health.detail
                ),
            );
        }

        let mut outcomes = task.outcomes.clone();
        outcomes.release_id = Some(rel.id.clone());
        outcomes.staged_url = Some(staged.staged_url.clone());
        outcomes.preview_url = Some(staged.staged_url.clone());
        tasks::set_outcomes(&self.conn, &task.id, &outcomes)?;

        let updated = releases::get(&self.conn, &rel.id)?;
        match rel.delivery_mode {
            DeliveryMode::AutoDeploy => {
                releases::transition(
                    &self.conn,
                    &rel.id,
                    ReleaseState::Staging,
                    ReleaseState::Promoting,
                )?;
                note(
                    &self.conn,
                    bot,
                    &task.id,
                    "release_staged",
                    &format!(
                        "Staged \"{}\" at {} (health passed). Promoting to production.",
                        task.title, staged.staged_url
                    ),
                )?;
                Ok(())
            }
            DeliveryMode::StagedPromote | DeliveryMode::PrOnly => {
                releases::transition(
                    &self.conn,
                    &rel.id,
                    ReleaseState::Staging,
                    ReleaseState::AwaitingPromote,
                )?;
                let action = promote_action(&updated);
                inbox::create(
                    &self.conn,
                    &inbox::NewItem {
                        bot_id: &bot.id,
                        task_id: Some(&task.id),
                        kind: "promote_release",
                        title: &format!("Ship \"{}\" to production?", task.title),
                        why: &format!(
                            "Staged build passed health check ({}) on commit {}. Preview: {}",
                            staged_health.detail,
                            &commit[..commit.len().min(8)],
                            staged.staged_url
                        ),
                        recommendation: "Open the preview link, then tap Approve to promote live.",
                        alternatives: vec!["Reject".into()],
                        target: serde_json::json!({
                            "release_id": updated.id,
                            "staged_url": staged.staged_url,
                            "production_url": bot.cloud.delivery.production_url,
                            "commit": commit,
                        }),
                        action: Some(action),
                        evidence: serde_json::json!({
                            "release_id": updated.id,
                            "staged_url": staged.staged_url,
                            "staged_health": staged_health,
                            "files": task.changed_files,
                        }),
                        after_text: "Pushes the verified commit to the base branch, promotes this exact staged build, and runs live production health checks with automatic rollback on failure.",
                    },
                )?;
                note(
                    &self.conn,
                    bot,
                    &task.id,
                    "release_staged",
                    &format!(
                        "Staged preview for \"{}\" is ready at {}. Tap Promote in Needs you to ship.",
                        task.title, staged.staged_url
                    ),
                )?;
                push_alert(
                    &self.conn,
                    NewNotification {
                        bot_id: &bot.id,
                        task_id: Some(&task.id),
                        event_kind: "release_staged",
                        dedupe_key: &format!("release_staged:{}", updated.id),
                        title: &format!("Preview ready: {}", task.title),
                        body: "Staged build passed health checks. Open preview and tap Promote to ship live.",
                        url: Some(&staged.staged_url),
                    },
                );
                Ok(())
            }
        }
    }

    /// Step 3: Push integrated commit to base branch and promote the exact staged deployment ID.
    fn promote_release_step(&mut self, bot: &Bot, rel: &Release, now: i64) -> Result<()> {
        let task = tasks::get(&self.conn, &rel.task_id)?;
        let Some(deployment_id) = rel.deployment_id.as_deref() else {
            return self.fail_release(
                bot,
                &task,
                rel,
                ReleaseState::Promoting,
                "release has no staged deployment_id to promote",
            );
        };
        let commit = rel
            .integrated_commit
            .as_deref()
            .unwrap_or(&rel.source_commit);
        let project = Path::new(&bot.project_path);
        let wt = self.release_worktree_dir(&bot.id, &rel.id);
        // The commit is in the project's repository, also when somebody has cleared the folder away.
        let from = if wt.exists() { wt.as_path() } else { project };
        if let Err(e) = git::advance_base_and_push(from, project, &bot.base_branch, commit) {
            if let BotsError::BaseInUse(why) = &e {
                return self.hold_release(bot, &task, rel, why, now);
            }
            return self.fail_release(
                bot,
                &task,
                rel,
                ReleaseState::Promoting,
                &format!("could not update {} before promoting: {e}", bot.base_branch),
            );
        }
        let promoted = match self.deployer.promote(deployment_id, &bot.cloud.delivery) {
            Ok(res) => res,
            Err(e) => {
                return self.fail_release(
                    bot,
                    &task,
                    rel,
                    ReleaseState::Promoting,
                    &format!("promotion failed: {e}"),
                );
            }
        };
        releases::transition(
            &self.conn,
            &rel.id,
            ReleaseState::Promoting,
            ReleaseState::CheckingHealth,
        )?;
        let _ = git::remove_worktree(project, &wt);
        // Probe live production health immediately in the same pass.
        let mut updated = releases::get(&self.conn, &rel.id)?;
        updated.production_url = Some(promoted.production_url);
        self.check_live_health(bot, &updated, now)
    }

    /// Step 4: Verify live production health; mark live or trigger ownership-checked rollback.
    fn check_live_health(&mut self, bot: &Bot, rel: &Release, now: i64) -> Result<()> {
        let task = tasks::get(&self.conn, &rel.task_id)?;
        let prod_url = rel
            .production_url
            .clone()
            .or_else(|| bot.cloud.delivery.production_url.clone())
            .or_else(|| rel.staged_url.clone())
            .unwrap_or_default();
        let health_path = bot.cloud.delivery.health_path.as_deref().unwrap_or("/");
        let health_expect = bot.cloud.delivery.health_expect.as_deref();
        let live_health = self.health.check(&prod_url, health_path, health_expect);
        let combined_health = serde_json::json!({
            "staged": rel.health.get("staged").cloned().unwrap_or(serde_json::Value::Null),
            "live": live_health,
        });
        if live_health.ok {
            let commit = rel
                .integrated_commit
                .clone()
                .unwrap_or_else(|| rel.source_commit.clone());
            let mut outcomes = task.outcomes.clone();
            outcomes.release_id = Some(rel.id.clone());
            outcomes.production_url = Some(prod_url.clone());
            outcomes.deployed_commit = Some(commit.clone());
            immediate(&mut self.conn, |tx| {
                releases::set_live(tx, &rel.id, &prod_url, &combined_health, now)?;
                tasks::set_outcomes(tx, &task.id, &outcomes)?;
                if task.state == TaskState::Publishing {
                    tasks::transition(tx, &task.id, TaskState::Publishing, TaskState::Succeeded)?;
                }
                note(
                    tx,
                    bot,
                    &task.id,
                    "release_live",
                    &format!(
                        "Live in production: \"{}\" is healthy at {} ({}, commit {}).",
                        task.title,
                        prod_url,
                        live_health.detail,
                        &commit[..commit.len().min(8)]
                    ),
                )
            })?;
            push_alert(
                &self.conn,
                NewNotification {
                    bot_id: &bot.id,
                    task_id: Some(&task.id),
                    event_kind: "release_live",
                    dedupe_key: &format!("release_live:{}", rel.id),
                    title: &format!("Live in prod: {}", task.title),
                    body: &format!("Verified healthy ({}) at {prod_url}", live_health.detail),
                    url: Some(&prod_url),
                },
            );
            return Ok(());
        }

        // Live health check FAILED!
        if bot.cloud.delivery.auto_rollback && rel.previous_deployment_id.is_some() {
            releases::transition(
                &self.conn,
                &rel.id,
                ReleaseState::CheckingHealth,
                ReleaseState::RollingBack,
            )?;
            let mut updated = releases::get(&self.conn, &rel.id)?;
            updated.health = combined_health;
            updated.failure = Some(format!(
                "live health check failed for {prod_url}: {}",
                live_health.detail
            ));
            return self.rollback_release_step(bot, &updated, now);
        }

        self.fail_release(
            bot,
            &task,
            rel,
            ReleaseState::CheckingHealth,
            &format!(
                "live health check failed for {prod_url} ({}) and no previous deployment was available for automatic rollback",
                live_health.detail
            ),
        )
    }

    /// Step 5: Ownership-checked rollback. Refuses to clobber a newer successful deployment.
    fn rollback_release_step(&mut self, bot: &Bot, rel: &Release, now: i64) -> Result<()> {
        let task = tasks::get(&self.conn, &rel.task_id)?;
        let Some(prev_id) = rel.previous_deployment_id.as_deref() else {
            return self.fail_release(
                bot,
                &task,
                rel,
                ReleaseState::RollingBack,
                "cannot roll back: no previous_deployment_id was recorded",
            );
        };
        // Ownership check: verify this release STILL owns production before restoring previous.
        if let Some(current_live) = self.deployer.current_live(&bot.cloud.delivery)?
            && let Some(ours) = rel.deployment_id.as_deref()
            && current_live != ours
        {
            return self.fail_release(
                bot,
                &task,
                rel,
                ReleaseState::RollingBack,
                &format!(
                    "refused rollback because production is now owned by a newer deployment ({current_live}, not {ours})"
                ),
            );
        }
        if let Err(e) = self.deployer.rollback(prev_id, &bot.cloud.delivery) {
            return self.fail_release(
                bot,
                &task,
                rel,
                ReleaseState::RollingBack,
                &format!("rollback to {prev_id} failed: {e}"),
            );
        }
        let reason = rel
            .failure
            .clone()
            .unwrap_or_else(|| "rolled back to previous deployment".to_owned());
        let prod_url = rel
            .production_url
            .as_deref()
            .or(bot.cloud.delivery.production_url.as_deref())
            .unwrap_or("");
        let recovery_health = if !prod_url.is_empty() {
            let path = bot.cloud.delivery.health_path.as_deref().unwrap_or("/");
            Some(
                self.health
                    .check(prod_url, path, bot.cloud.delivery.health_expect.as_deref()),
            )
        } else {
            None
        };
        let health = serde_json::json!({
            "prior": rel.health,
            "after_rollback": recovery_health,
        });
        immediate(&mut self.conn, |tx| {
            releases::set_rolled_back(tx, &rel.id, &reason, &health, now)?;
            if task.state == TaskState::Publishing {
                tasks::transition(tx, &task.id, TaskState::Publishing, TaskState::Blocked)?;
            }
            tasks::set_failure(tx, &task.id, Some(&reason))?;
            note(
                tx,
                bot,
                &task.id,
                "release_rolled_back",
                &format!(
                    "Rolled back \"{}\" to previous deployment {prev_id}: {reason}.",
                    task.title
                ),
            )?;
            inbox::create(
                tx,
                &inbox::NewItem {
                    bot_id: &bot.id,
                    task_id: Some(&task.id),
                    kind: "blocker",
                    title: &format!("Release rolled back: {}", task.title),
                    why: &format!("Restored previous deployment {prev_id}. Cause: {reason}"),
                    recommendation: "Inspect the health check failure and fix before re-deploying.",
                    ..inbox::NewItem::default()
                },
            )?;
            Ok(())
        })?;
        push_alert(
            &self.conn,
            NewNotification {
                bot_id: &bot.id,
                task_id: Some(&task.id),
                event_kind: "release_rolled_back",
                dedupe_key: &format!("release_rolled_back:{}", rel.id),
                title: &format!("Rolled back: {}", task.title),
                body: &format!("Restored {prev_id}. {reason}"),
                url: bot.cloud.delivery.production_url.as_deref(),
            },
        );
        Ok(())
    }

    /// Something in a folder of the person is in the way of the base branch. The staged build is as good as
    /// before, so the release waits for an approval, and nothing is lost by asking again.
    fn hold_release(
        &mut self,
        bot: &Bot,
        task: &Task,
        rel: &Release,
        why: &str,
        now: i64,
    ) -> Result<()> {
        let title = format!("Release waits for you: {}", task.title);
        let base = &bot.base_branch;
        immediate(&mut self.conn, |tx| {
            releases::transition(
                tx,
                &rel.id,
                ReleaseState::Promoting,
                ReleaseState::AwaitingPromote,
            )?;
            note(
                tx,
                bot,
                &task.id,
                "release_waiting",
                &format!("Release for \"{}\" waits: {why}.", task.title),
            )?;
            inbox::create(
                tx,
                &inbox::NewItem {
                    bot_id: &bot.id,
                    task_id: Some(&task.id),
                    kind: "promote_release",
                    title: &title,
                    why,
                    recommendation: &format!(
                        "Do that, then tap Approve: the same staged build goes on. Do not commit to {base} first, as this release does not fit on it then."
                    ),
                    alternatives: vec!["Reject".into()],
                    target: serde_json::json!({
                        "release_id": rel.id,
                        "staged_url": rel.staged_url,
                        "production_url": bot.cloud.delivery.production_url,
                        "commit": rel.integrated_commit,
                    }),
                    action: Some(promote_action(rel)),
                    after_text: "Pushes the verified commit to the base branch, promotes this exact staged build, and runs live production health checks with automatic rollback on failure.",
                    ..inbox::NewItem::default()
                },
            )?;
            Ok(())
        })?;
        push_alert(
            &self.conn,
            NewNotification {
                bot_id: &bot.id,
                task_id: Some(&task.id),
                event_kind: "release_waiting",
                // It can wait more than once, and each time is news.
                dedupe_key: &format!("release_waiting:{}:{now}", rel.id),
                title: &title,
                body: why,
                url: bot.cloud.notify.dashboard_url.as_deref(),
            },
        );
        Ok(())
    }

    fn fail_release(
        &mut self,
        bot: &Bot,
        task: &Task,
        rel: &Release,
        from: ReleaseState,
        reason: &str,
    ) -> Result<()> {
        let project = Path::new(&bot.project_path);
        let wt = self.release_worktree_dir(&bot.id, &rel.id);
        let _ = git::remove_worktree(project, &wt);
        immediate(&mut self.conn, |tx| {
            releases::fail(tx, &rel.id, from, reason)?;
            if task.state == TaskState::Publishing {
                tasks::transition(tx, &task.id, TaskState::Publishing, TaskState::Blocked)?;
            }
            tasks::set_failure(tx, &task.id, Some(reason))?;
            note(
                tx,
                bot,
                &task.id,
                "release_failed",
                &format!("Release for \"{}\" stopped: {reason}.", task.title),
            )?;
            inbox::create(
                tx,
                &inbox::NewItem {
                    bot_id: &bot.id,
                    task_id: Some(&task.id),
                    kind: "blocker",
                    title: &format!("Release failed: {}", task.title),
                    why: reason,
                    recommendation: "Inspect the failure, fix the issue, or open a PR instead.",
                    ..inbox::NewItem::default()
                },
            )?;
            Ok(())
        })?;
        push_alert(
            &self.conn,
            NewNotification {
                bot_id: &bot.id,
                task_id: Some(&task.id),
                event_kind: "release_failed",
                dedupe_key: &format!("release_failed:{}", rel.id),
                title: &format!("Release failed: {}", task.title),
                body: reason,
                url: bot.cloud.notify.dashboard_url.as_deref(),
            },
        );
        Ok(())
    }
}

/// Run the bot's verification command on the integrated release worktree when base moved.
fn run_release_verify(worktree: &Path, command: &str) -> Result<(bool, String)> {
    let out = Command::new("/bin/sh")
        .args(["-c", command])
        .current_dir(worktree)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| BotsError::Process(format!("re-verification command failed: {e}")))?;
    let log = format!(
        "$ {command}\nexit code {:?}\n\n{}\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((out.status.success(), log))
}
