//! Watching live runs: finished, gone, out of time, or no longer wanted.

use super::{Controller, ORBD_START_GRACE_MS, START_GRACE_MS};
use crate::error::Result;
use crate::model::{Bot, Run, TaskState};
use crate::proc;
use crate::store::{events, runs, tasks};
use std::path::PathBuf;

/// Why the controller stopped a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopReason {
    TimedOut,
    Cancelled,
}

impl StopReason {
    fn note(self) -> &'static str {
        match self {
            Self::TimedOut => "timed out",
            Self::Cancelled => "cancelled",
        }
    }
}

impl Controller {
    pub(crate) fn watch_runs(&mut self, now: i64) -> Result<()> {
        for run in runs::list_live(&self.conn)? {
            if let Err(e) = self.watch_run(&run, now) {
                self.report.errors.push(format!("run {}: {e}", run.id));
            }
        }
        Ok(())
    }

    fn watch_run(&mut self, run: &Run, now: i64) -> Result<()> {
        if run.backend == "orbd" {
            return self.watch_orbd_run(run, now);
        }
        let dir = PathBuf::from(&run.dir);
        if let Some(code) = proc::read_exit(&dir)? {
            return self.finish_run(run, code, now);
        }
        let pid = match run.pid {
            Some(pid) => Some(pid),
            None => proc::read_pid(&dir)?,
        };
        if let (Some(pid), "starting") = (pid, run.state.as_str()) {
            runs::mark_running(&self.conn, &run.id, pid)?;
        }
        let alive = pid.is_some_and(|pid| proc::is_alive(pid, &run.id));
        if !alive {
            // It may have finished between the two reads.
            if let Some(code) = proc::read_exit(&dir)? {
                return self.finish_run(run, code, now);
            }
            if run.state == "starting" && now - run.started_at_ms < START_GRACE_MS {
                return Ok(());
            }
            return self.lose_run(run, now);
        }
        runs::heartbeat(&self.conn, &run.id)?;
        if let Some(reason) = self.stop_reason(run, now)?
            && let Some(pid) = pid
        {
            self.stop_run(run, pid, reason, now)?;
        }
        Ok(())
    }

    fn watch_orbd_run(&mut self, run: &Run, now: i64) -> Result<()> {
        let bot = crate::store::bots::get(&self.conn, &run.bot_id)?;
        let attached = match run.external_id {
            Some(_) => Ok(false),
            None => self.attach_orbd_run(run, &bot),
        };
        if matches!(attached, Ok(true)) {
            // The next pass watches it, or stops it.
            return Ok(());
        }
        if let Some(reason) = self.stop_reason(run, now)? {
            let _ = self.orbd.cancel(run, &bot);
            self.report.stopped += 1;
            let ended = runs::end(
                &self.conn,
                &run.id,
                &runs::RunEnd {
                    state: "cancelled",
                    note: Some(reason.note()),
                    ..runs::RunEnd::default()
                },
            )?;
            if ended && reason == StopReason::TimedOut {
                self.after_timeout(run)?;
            }
            return Ok(());
        }
        attached?;
        if run.external_id.is_none() {
            if now - run.started_at_ms < ORBD_START_GRACE_MS {
                return Ok(());
            }
            return self.lose_run(run, now);
        }
        match self.orbd.poll(run, &bot)? {
            crate::backend::BackendStatus::Running {
                cost_micro_usd,
                preview_url,
                ..
            } => {
                runs::set_cloud_telemetry(
                    &self.conn,
                    &run.id,
                    cost_micro_usd,
                    preview_url.as_deref(),
                )?;
                if let (Some(task_id), Some(url)) = (&run.task_id, &preview_url)
                    && let Ok(task) = tasks::get(&self.conn, task_id)
                    && task.outcomes.preview_url.as_deref() != Some(url.as_str())
                {
                    let mut outcomes = task.outcomes;
                    outcomes.preview_url = Some(url.clone());
                    let _ = tasks::set_outcomes(&self.conn, task_id, &outcomes);
                }
                Ok(())
            }
            crate::backend::BackendStatus::Finished { cost_micro_usd, .. } => {
                runs::set_cloud_telemetry(&self.conn, &run.id, cost_micro_usd, None)?;
                let refreshed = runs::get(&self.conn, &run.id)?;
                self.finish_orbd_run(&refreshed, &bot, now)
            }
        }
    }

    /// Find a run on `orbd` whose id was not recorded: the controller that started it ended
    /// first, or is still at it. Returns whether it was found.
    fn attach_orbd_run(&mut self, run: &Run, bot: &Bot) -> Result<bool> {
        let Some(task_id) = &run.task_id else {
            return Ok(false);
        };
        let task = tasks::get(&self.conn, task_id)?;
        let Some(external_id) = self.orbd.find(run, bot, &task)? else {
            return Ok(false);
        };
        crate::db::immediate(&mut self.conn, |tx| {
            runs::mark_external_running(tx, &run.id, &external_id, None)?;
            if task.state == TaskState::Provisioning {
                tasks::transition(tx, task_id, TaskState::Provisioning, TaskState::Running)?;
            }
            events::append(
                tx,
                &events::NewEvent {
                    bot_id: &run.bot_id,
                    task_id: Some(task_id),
                    kind: "task_started",
                    actor: events::actor::CONTROLLER,
                    text: &format!(
                        "Found orbd cloud worker {external_id} for \"{}\" again.",
                        task.title
                    ),
                    ..events::NewEvent::default()
                },
            )?;
            Ok(true)
        })
    }

    fn stop_reason(&self, run: &Run, now: i64) -> Result<Option<StopReason>> {
        if now > run.deadline_at_ms {
            return Ok(Some(StopReason::TimedOut));
        }
        if let Some(task_id) = &run.task_id {
            let task = tasks::get(&self.conn, task_id)?;
            if task.state == TaskState::Cancelled {
                return Ok(Some(StopReason::Cancelled));
            }
        }
        let bot = crate::store::bots::get(&self.conn, &run.bot_id)?;
        if bot.state == crate::model::BotState::Archived {
            return Ok(Some(StopReason::Cancelled));
        }
        Ok(None)
    }

    /// Ask the process group to stop, close the run, and apply what that means for its task.
    fn stop_run(&mut self, run: &Run, pid: i64, reason: StopReason, now: i64) -> Result<()> {
        if let Err(e) = proc::signal_group(pid, false) {
            tracing::warn!(run = %run.id, error = %e, "could not signal run");
        }
        self.stopping.push((pid, run.id.clone(), now));
        self.report.stopped += 1;
        let ended = runs::end(
            &self.conn,
            &run.id,
            &runs::RunEnd {
                state: "cancelled",
                note: Some(reason.note()),
                ..runs::RunEnd::default()
            },
        )?;
        if ended && reason == StopReason::TimedOut {
            self.after_timeout(run)?;
        }
        Ok(())
    }

    /// Force process groups that ignored the stop request after the grace period.
    pub(crate) fn escalate_stops(&mut self, now: i64) {
        let grace = self.cfg.kill_grace_ms;
        self.stopping.retain(|(pid, token, at)| {
            if !proc::is_alive(*pid, token) {
                return false;
            }
            if now - at < grace {
                return true;
            }
            if let Err(e) = proc::signal_group(*pid, true) {
                tracing::warn!(pid, error = %e, "could not force-stop run");
            }
            false
        });
    }

    /// The process is gone without an exit status (killed, machine restarted). It is not
    /// started again silently: the task fails with the reason and the lead agent decides.
    fn lose_run(&mut self, run: &Run, now: i64) -> Result<()> {
        let timed_out = now > run.deadline_at_ms;
        let note = if timed_out {
            "timed out"
        } else {
            "the process ended without reporting a result"
        };
        let ended = runs::end(
            &self.conn,
            &run.id,
            &runs::RunEnd {
                state: "lost",
                note: Some(note),
                ..runs::RunEnd::default()
            },
        )?;
        if !ended {
            return Ok(());
        }
        if run.kind == "lead" {
            return self.lead_failed(run, note);
        }
        let Some(task_id) = &run.task_id else {
            return Ok(());
        };
        let task = tasks::get(&self.conn, task_id)?;
        let from = task.state;
        if waits_for_a_run(from) {
            let reason = format!("{} {note}", run_label(run));
            crate::db::immediate(&mut self.conn, |tx| {
                tasks::fail(tx, task_id, from, &reason)?;
                events::append(
                    tx,
                    &events::NewEvent {
                        bot_id: &run.bot_id,
                        task_id: Some(task_id),
                        kind: "task_failed",
                        actor: events::actor::CONTROLLER,
                        text: &format!("Task \"{}\" failed: {reason}.", task.title),
                        ..events::NewEvent::default()
                    },
                )?;
                Ok(())
            })?;
        }
        Ok(())
    }

    fn after_timeout(&mut self, run: &Run) -> Result<()> {
        if run.kind == "lead" {
            return self.lead_failed(run, "timed out");
        }
        let Some(task_id) = &run.task_id else {
            return Ok(());
        };
        let task = tasks::get(&self.conn, task_id)?;
        let from = task.state;
        if !waits_for_a_run(from) {
            return Ok(());
        }
        let reason = format!("{} timed out", run_label(run));
        crate::db::immediate(&mut self.conn, |tx| {
            tasks::fail(tx, task_id, from, &reason)?;
            events::append(
                tx,
                &events::NewEvent {
                    bot_id: &run.bot_id,
                    task_id: Some(task_id),
                    kind: "task_failed",
                    actor: events::actor::CONTROLLER,
                    text: &format!("Task \"{}\" failed: {reason}.", task.title),
                    ..events::NewEvent::default()
                },
            )?;
            Ok(())
        })
    }
}

/// Whether a task in this state is waiting for a run. It is still `Provisioning` when the
/// controller that started the run ended before it could say so.
fn waits_for_a_run(state: TaskState) -> bool {
    matches!(
        state,
        TaskState::Provisioning | TaskState::Running | TaskState::Verifying
    )
}

fn run_label(run: &Run) -> &'static str {
    match run.kind.as_str() {
        "worker" => "the worker",
        "verify" => "verification",
        _ => "the lead agent",
    }
}
