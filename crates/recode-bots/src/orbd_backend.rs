//! `orbd` worker backend: executes bounded bot tasks inside colocated Linux Docker + nftables
//! Orbs with hard USD caps, egress allowlists, independent verification, and Portal previews.
//!
//! The submission key is the run's root goal in `orbd`. By it a controller finds the run that an
//! earlier one started and did not live to write down, instead of starting and billing a second.

use crate::backend::{BackendOutcome, BackendStatus, Submission, WorkerBackend, WorkerRequest};
use crate::error::{BotsError, Result};
use crate::model::{Bot, Run, Task};
use recode_core::dollars::{Digits, dollars, micro_usd};
use recode_ffi::ProcessOptions;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ORBD_CMD_TIMEOUT_MS: u64 = 120_000;

/// Minimal subprocess boundary for invoking `orbd` (injectable for deterministic offline tests).
pub trait OrbdExec: Send + Sync {
    fn run(&self, home: &Path, args: &[String]) -> Result<String>;
}

/// Real `orbd` CLI runner using `recode_ffi::run` with a scrubbed environment.
#[derive(Clone, Debug)]
pub struct ProcessOrbdExec {
    pub orbd_bin: Option<PathBuf>,
}

impl ProcessOrbdExec {
    pub fn beside(agent_bin: &Path) -> Self {
        let candidate = std::env::var_os("ORBD_BIN")
            .map(PathBuf::from)
            .or_else(|| agent_bin.parent().map(|dir| dir.join("orbd")));
        Self {
            orbd_bin: candidate,
        }
    }

    fn resolve_bin(&self) -> Result<PathBuf> {
        if let Some(path) = &self.orbd_bin
            && path.is_file()
        {
            return Ok(path.clone());
        }
        if let Some(env_bin) = std::env::var_os("ORBD_BIN").map(PathBuf::from)
            && env_bin.is_file()
        {
            return Ok(env_bin);
        }
        Ok(PathBuf::from("orbd"))
    }
}

impl OrbdExec for ProcessOrbdExec {
    fn run(&self, home: &Path, args: &[String]) -> Result<String> {
        let bin = self.resolve_bin()?;
        if !home.is_dir() || !home.join("host.db").is_file() {
            return Err(BotsError::Invalid(format!(
                "orbd home `{}` does not contain host.db (initialize with `orbd host init`)",
                home.display()
            )));
        }
        let mut argv: Vec<OsString> = vec![
            bin.into_os_string(),
            "host".into(),
            "--home".into(),
            home.as_os_str().to_os_string(),
        ];
        argv.extend(args.iter().map(OsString::from));
        let allowed = [
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "LANG",
            "LC_ALL",
            "TZ",
            "TMPDIR",
            "DOCKER_HOST",
        ];
        let mut env: Vec<(OsString, OsString)> = allowed
            .into_iter()
            .filter_map(|k| std::env::var_os(k).map(|v| (k.into(), v)))
            .collect();
        env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
        env.push(("NO_COLOR".into(), "1".into()));
        let opts = ProcessOptions {
            argv,
            env,
            cwd: home.to_path_buf(),
            timeout_ms: ORBD_CMD_TIMEOUT_MS,
        };
        let out = recode_ffi::run(&opts)
            .map_err(|e| BotsError::Process(format!("orbd command failed: {e}")))?;
        if out.timed_out {
            return Err(BotsError::Process("orbd command timed out".into()));
        }
        let stdout = out.stdout;
        let stderr = out.stderr;
        if out.exit_code != Some(0) {
            let msg = if stderr.trim().is_empty() {
                stdout.trim()
            } else {
                stderr.trim()
            };
            return Err(BotsError::Process(format!(
                "orbd {} exited {:?}: {msg}",
                args.first().map(String::as_str).unwrap_or(""),
                out.exit_code
            )));
        }
        Ok(stdout)
    }
}

/// `WorkerBackend` backed by a colocated `orbd` host.
pub struct OrbdBackend {
    exec: Arc<dyn OrbdExec>,
}

impl OrbdBackend {
    pub fn new(exec: Arc<dyn OrbdExec>) -> Self {
        Self { exec }
    }

    pub fn from_agent_bin(agent_bin: &Path) -> Self {
        Self::new(Arc::new(ProcessOrbdExec::beside(agent_bin)))
    }

    fn resolve_home(&self, bot: &Bot) -> Result<PathBuf> {
        if let Some(home) = bot
            .cloud
            .orbd
            .home
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(PathBuf::from(home));
        }
        if let Some(env_home) = std::env::var_os("ORBD_HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(env_home));
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home).join(".orbd"));
        }
        Err(BotsError::Invalid(
            "orbd home is not set (configure bot.cloud.orbd.home or ORBD_HOME)".into(),
        ))
    }

    fn orb_name(&self, bot: &Bot, task: &Task) -> String {
        if let Some(orb) = bot
            .cloud
            .orbd
            .orb
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return orb.to_owned();
        }
        let short_bot: String = bot
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect();
        let short_task: String = task
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(10)
            .collect();
        format!("rbot-{short_bot}-{short_task}").to_ascii_lowercase()
    }

    /// The run in `orb` that `orbd` took under `submission_key`, if any. `orbd agent list` prints
    /// text for people: the id, the orb, then figures, without the key. So every run of the orb is
    /// asked for its status, the newest first. A list in JSON is understood too.
    fn find_existing_run(
        &self,
        home: &Path,
        orb: &str,
        submission_key: &str,
    ) -> Result<Option<String>> {
        let listed = self.exec.run(home, &["agent".into(), "list".into()])?;
        let is_ours = |run: &serde_json::Value| {
            run.get("root_goal_id").and_then(|key| key.as_str()) == Some(submission_key)
        };
        if let Ok(runs) = serde_json::from_str::<Vec<serde_json::Value>>(listed.trim()) {
            let ours = runs.into_iter().find(is_ours);
            return Ok(ours.and_then(|run| Some(run.get("id")?.as_str()?.to_owned())));
        }
        for line in listed.lines().rev() {
            let mut columns = line.split_whitespace();
            // The start of a goal may hold a line break, so not every line is a run.
            let Some(id) = columns.next().filter(|id| id.starts_with("run-")) else {
                continue;
            };
            if columns.next() == Some(orb) && is_ours(&self.status(home, id)?) {
                return Ok(Some(id.to_owned()));
            }
        }
        Ok(None)
    }

    /// What `orbd` says about one of its runs.
    fn status(&self, home: &Path, id: &str) -> Result<serde_json::Value> {
        let stdout = self
            .exec
            .run(home, &["agent".into(), "status".into(), id.into()])?;
        serde_json::from_str(stdout.trim())
            .map_err(|e| BotsError::Process(format!("invalid orbd status json: {e}")))
    }

    fn ensure_orb(&self, home: &Path, orb: &str, req: &WorkerRequest) -> Result<()> {
        let mut args: Vec<String> = vec!["create".into(), orb.into()];
        if let Some(project) = req
            .bot
            .cloud
            .orbd
            .project
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push("--project".into());
            args.push(project.into());
        } else {
            args.push("--repo".into());
            args.push(req.bot.project_path.clone());
            args.push("--ref".into());
            args.push(req.base_commit.clone());
            for host in &req.bot.cloud.orbd.allow_egress {
                args.push("--allow-egress".into());
                args.push(host.clone());
            }
        }
        match self.exec.run(home, &args) {
            Ok(_) => Ok(()),
            Err(BotsError::Process(msg))
                if msg.contains("already exists") || msg.contains("UNIQUE constraint") =>
            {
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    fn portal_url(&self, home: &Path, orb: &str, bot: &Bot) -> Option<String> {
        let service = bot
            .cloud
            .orbd
            .portal_service
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let base = bot
            .cloud
            .orbd
            .portal_base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let out = self
            .exec
            .run(
                home,
                &[
                    "portal".into(),
                    "url".into(),
                    orb.into(),
                    service.into(),
                    "--base".into(),
                    base.into(),
                ],
            )
            .ok()?;
        out.lines()
            .map(str::trim)
            .find(|l| l.starts_with("http://") || l.starts_with("https://"))
            .map(str::to_owned)
    }
}

fn usd_to_micro(usd: f64) -> Option<i64> {
    micro_usd(usd).and_then(|micro| i64::try_from(micro).ok())
}

/// What a run cost, from `orbd`'s usage figures. A model call whose answer was lost may still have
/// been billed, and `orbd` keeps the most it could cost apart, in `lost_cost_upper_usd`; it is
/// counted, as `orbd` counts it against the run's own cap. A figure that cannot be read makes the
/// whole cost unknown. An `orbd` too old to report lost calls has none to report.
fn run_cost(usage: &serde_json::Value) -> Option<i64> {
    let micro = |figure: &serde_json::Value| figure.as_f64().and_then(usd_to_micro);
    let answered = micro(usage.get("cost_usd")?)?;
    let lost = usage.get("lost_cost_upper_usd").map_or(Some(0), micro)?;
    answered.checked_add(lost)
}

fn parse_run_id(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Some(id) = val
            .get("run")
            .or_else(|| val.get("id"))
            .and_then(|v| v.as_str())
    {
        return Some(id.to_owned());
    }
    for line in trimmed.lines().rev() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("run:") {
            let id = rest.trim();
            if !id.is_empty() {
                return Some(id.to_owned());
            }
        }
        if let Some(token) = l.split_whitespace().find(|t| t.starts_with("run_")) {
            return Some(
                token
                    .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
                    .to_owned(),
            );
        }
    }
    trimmed
        .lines()
        .last()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains(' '))
        .map(str::to_owned)
}

impl WorkerBackend for OrbdBackend {
    fn submit(&self, req: &WorkerRequest) -> Result<Submission> {
        let home = self.resolve_home(&req.bot)?;
        let orb = self.orb_name(&req.bot, &req.task);
        // No agent was started yet, so these failures are certain to have cost nothing.
        let not_started = |e: BotsError| BotsError::Environment(e.to_string());
        let existing = self
            .find_existing_run(&home, &orb, &req.submission_key)
            .map_err(not_started)?;
        if let Some(existing_id) = existing {
            let preview_url = self.portal_url(&home, &orb, &req.bot);
            return Ok(Submission {
                external_id: existing_id,
                reattached: true,
                preview_url,
            });
        }
        self.ensure_orb(&home, &orb, req).map_err(not_started)?;
        let model = req
            .bot
            .model
            .worker_model
            .as_deref()
            .or(req.bot.model.model.as_deref())
            .filter(|m| !m.trim().is_empty())
            .ok_or_else(|| {
                BotsError::Invalid(
                    "orbd backend requires a concrete bot model id (set bot.model.model or worker_model)".into(),
                )
            })?;
        let max_usd = req.spend_cap_micro_usd as f64 / 1_000_000.0;
        let deadline_secs = (req.task.max_runtime_ms / 1000).max(60);
        let kind = if req.task.mode == "investigate" {
            "investigate"
        } else {
            "change"
        };
        let mut args: Vec<String> = vec![
            "agent".into(),
            "start".into(),
            orb.clone(),
            "--goal".into(),
            req.prompt.clone(),
            "--model".into(),
            model.into(),
            "--kind".into(),
            kind.into(),
            "--root-goal".into(),
            req.submission_key.clone(),
            "--max-usd".into(),
            // To the micro-dollar, so that it is never rounded up past the cap.
            format!("{max_usd:.6}"),
            "--max-turns".into(),
            req.task.max_requests.to_string(),
            "--deadline-secs".into(),
            deadline_secs.to_string(),
            "--network".into(),
            "restricted".into(),
        ];
        if !req.bot.verify_command.trim().is_empty() {
            args.push("--verify".into());
            args.push(req.bot.verify_command.trim().to_owned());
        }
        if let Some(project) = req
            .bot
            .cloud
            .orbd
            .project
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push("--project".into());
            args.push(project.to_owned());
        }
        if let Some(engine) = req
            .bot
            .cloud
            .orbd
            .engine
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push("--engine".into());
            args.push(engine.to_owned());
        }
        if !req.bot.cloud.orbd.allow_egress.is_empty() {
            args.push("--allow-egress".into());
            args.push(req.bot.cloud.orbd.allow_egress.join(","));
        }
        if !req.task.write_scope.is_empty() {
            args.push("--require".into());
            args.push(req.task.write_scope.join(","));
        }
        if !req.bot.cloud.delivery.protected_globs.is_empty() {
            args.push("--protect".into());
            args.push(req.bot.cloud.delivery.protected_globs.join(","));
        }
        let stdout = self.exec.run(&home, &args)?;
        let external_id = parse_run_id(&stdout).ok_or_else(|| {
            BotsError::Process(format!("orbd agent start returned no run id: {stdout}"))
        })?;
        let preview_url = self.portal_url(&home, &orb, &req.bot);
        Ok(Submission {
            external_id,
            reattached: false,
            preview_url,
        })
    }

    fn find(&self, run: &Run, bot: &Bot, task: &Task) -> Result<Option<String>> {
        let Some(key) = &run.submission_key else {
            return Ok(None);
        };
        self.find_existing_run(&self.resolve_home(bot)?, &self.orb_name(bot, task), key)
    }

    fn poll(&self, run: &Run, bot: &Bot) -> Result<BackendStatus> {
        let home = self.resolve_home(bot)?;
        let ext = run
            .external_id
            .as_deref()
            .ok_or_else(|| BotsError::Invalid(format!("orbd run {} has no external_id", run.id)))?;
        let json = self.status(&home, ext)?;
        let state = json
            .get("state")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_owned();
        let reason = json
            .get("reason")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let usage = json.get("usage");
        let cost_micro_usd = usage.and_then(run_cost);
        let turns = usage.and_then(|u| u.get("turns")).and_then(|v| v.as_i64());
        let prompt_tokens = usage
            .and_then(|u| u.get("prompt_tokens"))
            .and_then(|v| v.as_i64());
        let completion_tokens = usage
            .and_then(|u| u.get("completion_tokens"))
            .and_then(|v| v.as_i64());
        let receipt_path = json
            .get("receipt")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let orb = json.get("orb").and_then(|v| v.as_str());
        let normalized = state.to_ascii_lowercase();
        match normalized.as_str() {
            "completed" | "succeeded" | "failed" | "cancelled" | "canceled" | "stopped"
            | "budget_exceeded" | "fuse_blown" => Ok(BackendStatus::Finished {
                ok: matches!(normalized.as_str(), "completed" | "succeeded"),
                state,
                reason,
                turns,
                prompt_tokens,
                completion_tokens,
                cost_micro_usd,
                receipt_path,
            }),
            _ => {
                let preview_url = run
                    .preview_url
                    .clone()
                    .or_else(|| orb.and_then(|o| self.portal_url(&home, o, bot)));
                Ok(BackendStatus::Running {
                    cost_micro_usd,
                    preview_url,
                    note: reason,
                })
            }
        }
    }

    fn cancel(&self, run: &Run, bot: &Bot) -> Result<()> {
        let home = self.resolve_home(bot)?;
        let Some(ext) = run.external_id.as_deref() else {
            return Ok(());
        };
        self.exec
            .run(&home, &["agent".into(), "cancel".into(), ext.into()])?;
        Ok(())
    }

    fn collect(&self, run: &Run, bot: &Bot, task: &Task) -> Result<BackendOutcome> {
        let home = self.resolve_home(bot)?;
        let ext = run
            .external_id
            .as_deref()
            .ok_or_else(|| BotsError::Invalid(format!("orbd run {} has no external_id", run.id)))?;
        let status = self.poll(run, bot)?;
        let (
            ok,
            state,
            reason,
            turns,
            prompt_tokens,
            completion_tokens,
            cost_micro_usd,
            receipt_path,
        ) = match status {
            BackendStatus::Finished {
                ok,
                state,
                reason,
                turns,
                prompt_tokens,
                completion_tokens,
                cost_micro_usd,
                receipt_path,
            } => (
                ok,
                state,
                reason,
                turns,
                prompt_tokens,
                completion_tokens,
                cost_micro_usd,
                receipt_path,
            ),
            BackendStatus::Running { .. } => {
                return Err(BotsError::Conflict(format!(
                    "orbd run {ext} is still running"
                )));
            }
        };
        let receipt_json = self
            .exec
            .run(&home, &["agent".into(), "receipt".into(), ext.into()])
            .ok()
            .or_else(|| {
                receipt_path
                    .as_deref()
                    .and_then(|p| std::fs::read_to_string(p).ok())
            });
        let diff = if ok && task.mode != "investigate" {
            self.exec
                .run(&home, &["agent".into(), "diff".into(), ext.into()])
                .ok()
                .filter(|d| !d.trim().is_empty())
        } else {
            None
        };
        let orb = self.orb_name(bot, task);
        let preview_url = run
            .preview_url
            .clone()
            .or_else(|| self.portal_url(&home, &orb, bot));
        let summary = if ok {
            let cost_str = cost_micro_usd
                .and_then(|cost| u64::try_from(cost).ok())
                .map(|cost| format!(" ({})", dollars(cost, Digits::Four)))
                .unwrap_or_default();
            format!(
                "orbd run {ext} finished ({state}){cost_str}.{}",
                reason
                    .as_deref()
                    .map(|r| format!(" {r}"))
                    .unwrap_or_default()
            )
        } else {
            reason
                .clone()
                .unwrap_or_else(|| format!("orbd run {ext} ended in state {state}"))
        };
        let checks_passed = if task.mode == "investigate" || bot.verify_command.trim().is_empty() {
            None
        } else {
            Some(ok)
        };
        Ok(BackendOutcome {
            ok,
            summary,
            diff,
            checks_passed,
            cost_micro_usd,
            used_requests: turns,
            usage: serde_json::json!({
                "backend": "orbd",
                "external_id": ext,
                "turns": turns,
                "input_tokens": prompt_tokens,
                "output_tokens": completion_tokens,
                "cost_micro_usd": cost_micro_usd,
            }),
            preview_url,
            receipt_json,
            error: if ok {
                None
            } else {
                Some(reason.unwrap_or(state))
            },
        })
    }
}

#[cfg(test)]
#[path = "orbd_backend_tests.rs"]
mod tests;
