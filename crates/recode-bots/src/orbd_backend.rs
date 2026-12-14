//! `orbd` worker backend: executes bounded bot tasks inside colocated Linux Docker + nftables
//! Orbs with hard USD caps, egress allowlists, independent verification, and Portal previews.
//!
//! Uses deterministic `root_goal_id == submission_key` matching so restarting the controller mid-
//! submit reattaches to the already-accepted `orbd` run instead of starting and billing a second.

use crate::backend::{BackendOutcome, BackendStatus, Submission, WorkerBackend, WorkerRequest};
use crate::error::{BotsError, Result};
use crate::model::{Bot, Run, Task};
use recode_ffi::ProcessOptions;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const DEFAULT_MAX_USD: f64 = 2.0;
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

    /// Look up an already-accepted run matching `submission_key` so retries never double-start.
    fn find_existing_run(&self, home: &Path, submission_key: &str) -> Result<Option<String>> {
        let out = self
            .exec
            .run(home, &["agent".into(), "list".into()])
            .unwrap_or_default();
        for line in out.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
                if let Some(arr) = val.as_array() {
                    for entry in arr {
                        if entry.get("root_goal_id").and_then(|v| v.as_str())
                            == Some(submission_key)
                            && let Some(id) = entry
                                .get("id")
                                .or_else(|| entry.get("run"))
                                .and_then(|v| v.as_str())
                        {
                            return Ok(Some(id.to_owned()));
                        }
                    }
                } else if val.get("root_goal_id").and_then(|v| v.as_str()) == Some(submission_key)
                    && let Some(id) = val
                        .get("id")
                        .or_else(|| val.get("run"))
                        .and_then(|v| v.as_str())
                {
                    return Ok(Some(id.to_owned()));
                }
            }
            if trimmed.contains(submission_key)
                && let Some(first) = trimmed.split_whitespace().next()
                && !first.is_empty()
            {
                return Ok(Some(first.to_owned()));
            }
        }
        Ok(None)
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
    if !usd.is_finite() || usd < 0.0 {
        return None;
    }
    Some((usd * 1_000_000.0).round() as i64)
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
        if let Some(existing_id) = self.find_existing_run(&home, &req.submission_key)? {
            let preview_url = self.portal_url(&home, &orb, &req.bot);
            return Ok(Submission {
                external_id: existing_id,
                reattached: true,
                preview_url,
            });
        }
        self.ensure_orb(&home, &orb, req)?;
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
        let max_usd = req
            .bot
            .cloud
            .orbd
            .max_micro_usd_per_task
            .map(|m| (m as f64) / 1_000_000.0)
            .unwrap_or(DEFAULT_MAX_USD);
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
            format!("{max_usd:.4}"),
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

    fn poll(&self, run: &Run, bot: &Bot) -> Result<BackendStatus> {
        let home = self.resolve_home(bot)?;
        let ext = run
            .external_id
            .as_deref()
            .ok_or_else(|| BotsError::Invalid(format!("orbd run {} has no external_id", run.id)))?;
        let stdout = self
            .exec
            .run(&home, &["agent".into(), "status".into(), ext.into()])?;
        let json: serde_json::Value = serde_json::from_str(stdout.trim())
            .map_err(|e| BotsError::Process(format!("invalid orbd status json: {e}")))?;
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
        let cost_micro_usd = usage
            .and_then(|u| u.get("cost_usd"))
            .and_then(|v| v.as_f64())
            .and_then(usd_to_micro);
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
                .map(|c| format!(" (${:.4})", (c as f64) / 1_000_000.0))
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
mod tests {
    use super::*;
    use crate::cloud_model::{CloudConfig, OrbdConfig, WorkerBackendKind};
    use crate::model::{BotLimits, BotModel, BotPolicy, BotState, Outcomes, TaskState};
    use std::sync::Mutex;

    struct FakeOrbdExec {
        calls: Mutex<Vec<Vec<String>>>,
        existing_list: String,
    }

    impl OrbdExec for FakeOrbdExec {
        fn run(&self, _home: &Path, args: &[String]) -> Result<String> {
            self.calls.lock().unwrap().push(args.to_vec());
            match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
                ["agent", "list"] => Ok(self.existing_list.clone()),
                ["create", ..] => Ok("created".into()),
                ["agent", "start", ..] => Ok("run_orbd_99\n".into()),
                ["agent", "status", id] => Ok(serde_json::json!({
                    "run": id,
                    "orb": "rbot-bot1-task1",
                    "state": "Completed",
                    "reason": "verified",
                    "usage": {
                        "turns": 4,
                        "prompt_tokens": 1200,
                        "completion_tokens": 300,
                        "cost_usd": 0.0425
                    },
                    "receipt": null
                })
                .to_string()),
                ["agent", "diff", _] => {
                    Ok("diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1 +1 @@\n-old\n+new\n".into())
                }
                ["agent", "receipt", _] => Ok("{\"verified\":true}".into()),
                ["portal", "url", ..] => Ok("https://box.tail.ts.net:7900/p/abc123\n".into()),
                ["agent", "cancel", _] => Ok("cancelled".into()),
                other => Err(BotsError::Process(format!("unexpected args: {other:?}"))),
            }
        }
    }

    fn sample_req(dir: &Path) -> WorkerRequest {
        let bot = Bot {
            id: "bot_1".into(),
            name: "CloudBot".into(),
            description: String::new(),
            owner: "local".into(),
            responsibility: "ship".into(),
            project_path: dir.display().to_string(),
            repos: vec!["acme/app".into()],
            instructions: String::new(),
            success_criteria: String::new(),
            verify_command: "cargo test".into(),
            base_branch: "main".into(),
            model: BotModel {
                model: Some("anthropic/claude-sonnet-4".into()),
                ..BotModel::default()
            },
            policy: BotPolicy::default(),
            limits: BotLimits::default(),
            cloud: CloudConfig {
                backend: WorkerBackendKind::Orbd,
                orbd: OrbdConfig {
                    home: Some(dir.display().to_string()),
                    max_micro_usd_per_task: Some(1_500_000),
                    allow_egress: vec!["registry.npmjs.org".into()],
                    portal_service: Some("web".into()),
                    portal_base_url: Some("https://box.tail.ts.net:7900".into()),
                    ..OrbdConfig::default()
                },
                ..CloudConfig::default()
            },
            state: BotState::Active,
            lead_cursor: 0,
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        let task = Task {
            id: "task_1".into(),
            bot_id: "bot_1".into(),
            key: None,
            kind: "change".into(),
            mode: "change".into(),
            origin: "lead".into(),
            title: "Fix header".into(),
            objective: "Update README".into(),
            acceptance: Vec::new(),
            context: String::new(),
            evidence: Vec::new(),
            write_scope: vec!["README.md".into()],
            depends_on: Vec::new(),
            inputs: Vec::new(),
            state: TaskState::Provisioning,
            outcomes: Outcomes::default(),
            base_commit: Some("abc123".into()),
            branch: Some("recode-bot/bot_1/task_1".into()),
            head_commit: None,
            patch_sha256: None,
            changed_files: Vec::new(),
            attempt: 1,
            max_attempts: 2,
            max_requests: 10,
            max_runtime_ms: 300_000,
            next_attempt_at_ms: None,
            failure: None,
            correlation: None,
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        WorkerRequest {
            submission_key: "rbot:bot_1:task_1:a1".into(),
            bot,
            task,
            prompt: "Update README".into(),
            base_commit: "abc123".into(),
            branch: "recode-bot/bot_1/task_1".into(),
            worktree: dir.to_path_buf(),
            run_dir: dir.to_path_buf(),
        }
    }

    #[test]
    fn submit_reattaches_when_submission_key_already_exists() {
        let dir = tempfile::tempdir().unwrap();
        let fake = Arc::new(FakeOrbdExec {
            calls: Mutex::new(Vec::new()),
            existing_list: serde_json::json!([
                {"id": "run_existing_77", "root_goal_id": "rbot:bot_1:task_1:a1"}
            ])
            .to_string(),
        });
        let backend = OrbdBackend::new(fake.clone());
        let req = sample_req(dir.path());
        let sub = backend.submit(&req).unwrap();
        assert_eq!(sub.external_id, "run_existing_77");
        assert!(sub.reattached);
        assert_eq!(
            sub.preview_url.as_deref(),
            Some("https://box.tail.ts.net:7900/p/abc123")
        );
        // Never invoked `agent start` — zero double-billing!
        let calls = fake.calls.lock().unwrap();
        assert!(
            !calls
                .iter()
                .any(|c| c.get(1).map(String::as_str) == Some("start"))
        );
    }

    #[test]
    fn submit_poll_and_collect_extracts_cost_diff_and_portal() {
        let dir = tempfile::tempdir().unwrap();
        let fake = Arc::new(FakeOrbdExec {
            calls: Mutex::new(Vec::new()),
            existing_list: "[]".into(),
        });
        let backend = OrbdBackend::new(fake);
        let req = sample_req(dir.path());
        let sub = backend.submit(&req).unwrap();
        assert_eq!(sub.external_id, "run_orbd_99");
        assert!(!sub.reattached);

        let run = Run {
            id: "run_worker_1".into(),
            bot_id: req.bot.id.clone(),
            task_id: Some(req.task.id.clone()),
            kind: "worker".into(),
            attempt: 1,
            dir: dir.path().display().to_string(),
            pid: None,
            state: "running".into(),
            exit_code: None,
            epoch: 1,
            cursor: 0,
            reserved_requests: 10,
            used_requests: None,
            usage: serde_json::json!({}),
            deadline_at_ms: 0,
            started_at_ms: 0,
            heartbeat_at_ms: 0,
            ended_at_ms: None,
            note: None,
            backend: "orbd".into(),
            external_id: Some(sub.external_id),
            submission_key: Some(req.submission_key),
            cost_micro_usd: None,
            preview_url: sub.preview_url,
        };
        let outcome = backend.collect(&run, &req.bot, &req.task).unwrap();
        assert!(outcome.ok);
        assert_eq!(outcome.cost_micro_usd, Some(42_500));
        assert_eq!(outcome.checks_passed, Some(true));
        assert!(outcome.diff.unwrap().contains("+new"));
        assert_eq!(
            outcome.preview_url.as_deref(),
            Some("https://box.tail.ts.net:7900/p/abc123")
        );
    }
}
