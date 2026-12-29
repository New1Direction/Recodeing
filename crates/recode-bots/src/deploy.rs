//! Deployment adapters and live health verification for the 3-tier Release Controller.
//!
//! Ships first-class Vercel staged-production deployments (`vercel deploy --prod --skip-domain`
//! followed by `vercel promote` / `vercel rollback`) plus an operator-configured command adapter.
//! Deploy tokens are always read from host environment variables by name, never stored in SQLite.

use crate::cloud_model::{DeliveryConfig, DeployAdapterKind};
use crate::error::{BotsError, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Request to build an immutable staged production deployment before promoting live traffic.
#[derive(Clone, Debug)]
pub struct StageRequest {
    pub worktree: PathBuf,
    pub commit: String,
    pub config: DeliveryConfig,
}

/// Result of staging a deployment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageResult {
    pub deployment_id: String,
    pub staged_url: String,
    pub previous_deployment_id: Option<String>,
}

/// Result of promoting a staged deployment to live production.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromoteResult {
    pub production_url: String,
}

/// Result of probing an HTTP(S) endpoint for post-stage or post-promote health.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResult {
    pub url: String,
    pub ok: bool,
    pub status_code: Option<u16>,
    pub detail: String,
}

/// Deployment target abstraction (Vercel, custom command, or test fixture).
pub trait DeployAdapter: Send + Sync {
    fn stage(&self, req: &StageRequest) -> Result<StageResult>;
    fn promote(&self, deployment_id: &str, config: &DeliveryConfig) -> Result<PromoteResult>;
    fn current_live(&self, config: &DeliveryConfig) -> Result<Option<String>>;
    fn rollback(&self, previous_deployment_id: &str, config: &DeliveryConfig) -> Result<()>;
}

/// HTTP health check abstraction (real `curl` probe in production; injectable in tests).
pub trait HealthChecker: Send + Sync {
    fn check(&self, base_url: &str, path: &str, expect: Option<&str>) -> HealthResult;
}

/// Build the full URL to probe from a base URL and relative path.
pub fn join_health_url(base_url: &str, path: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let rel = if path.trim().is_empty() {
        "/"
    } else if path.starts_with('/') {
        path.trim()
    } else {
        "/"
    };
    format!("{base}{rel}")
}

/// Live HTTP health checker using `curl` with bounded timeouts (zero extra crate dependencies).
#[derive(Clone, Debug, Default)]
pub struct CurlHealthChecker;

impl HealthChecker for CurlHealthChecker {
    fn check(&self, base_url: &str, path: &str, expect: Option<&str>) -> HealthResult {
        let url = join_health_url(base_url, path);
        let output = recode_tape::checkout::curl_command()
            .args([
                "-sS",
                "-L",
                "--max-time",
                "15",
                "--connect-timeout",
                "5",
                "-w",
                "\n__RECODE_HTTP_STATUS__:%{http_code}",
                &url,
            ])
            .stdin(Stdio::null())
            .output();
        let Ok(out) = output else {
            return HealthResult {
                url,
                ok: false,
                status_code: None,
                detail: "could not execute curl for health check".into(),
            };
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let (body, status_code) = match stdout.rsplit_once("\n__RECODE_HTTP_STATUS__:") {
            Some((body, code)) => (body, code.trim().parse::<u16>().ok()),
            None => (stdout.as_ref(), None),
        };
        if !out.status.success() {
            return HealthResult {
                url,
                ok: false,
                status_code,
                detail: format!("curl failed: {}", stderr.trim()),
            };
        }
        let code = status_code.unwrap_or(0);
        if !(200..300).contains(&code) {
            return HealthResult {
                url,
                ok: false,
                status_code,
                detail: format!("expected HTTP 2xx, got {code}"),
            };
        }
        if let Some(needle) = expect.map(str::trim).filter(|s| !s.is_empty())
            && !body.contains(needle)
        {
            return HealthResult {
                url,
                ok: false,
                status_code,
                detail: format!("HTTP {code} body did not contain expected marker `{needle}`"),
            };
        }
        HealthResult {
            url,
            ok: true,
            status_code,
            detail: format!("HTTP {code} healthy"),
        }
    }
}

/// Default production dispatcher routing between `VercelAdapter` and `CommandAdapter`.
#[derive(Clone, Debug, Default)]
pub struct StandardDeployAdapter;

impl DeployAdapter for StandardDeployAdapter {
    fn stage(&self, req: &StageRequest) -> Result<StageResult> {
        match req.config.adapter {
            DeployAdapterKind::Vercel => VercelAdapter.stage(req),
            DeployAdapterKind::Command => CommandAdapter.stage(req),
            DeployAdapterKind::None => Err(BotsError::Invalid(
                "no deploy adapter is configured for this bot".into(),
            )),
        }
    }

    fn promote(&self, deployment_id: &str, config: &DeliveryConfig) -> Result<PromoteResult> {
        match config.adapter {
            DeployAdapterKind::Vercel => VercelAdapter.promote(deployment_id, config),
            DeployAdapterKind::Command => CommandAdapter.promote(deployment_id, config),
            DeployAdapterKind::None => Err(BotsError::Invalid(
                "no deploy adapter is configured for this bot".into(),
            )),
        }
    }

    fn current_live(&self, config: &DeliveryConfig) -> Result<Option<String>> {
        match config.adapter {
            DeployAdapterKind::Vercel => VercelAdapter.current_live(config),
            DeployAdapterKind::Command => CommandAdapter.current_live(config),
            DeployAdapterKind::None => Ok(None),
        }
    }

    fn rollback(&self, previous_deployment_id: &str, config: &DeliveryConfig) -> Result<()> {
        match config.adapter {
            DeployAdapterKind::Vercel => VercelAdapter.rollback(previous_deployment_id, config),
            DeployAdapterKind::Command => CommandAdapter.rollback(previous_deployment_id, config),
            DeployAdapterKind::None => Err(BotsError::Invalid(
                "no deploy adapter is configured for this bot".into(),
            )),
        }
    }
}

/// Vercel CLI adapter using immutable staged production deploys (`--prod --skip-domain` -> `promote`).
#[derive(Clone, Debug, Default)]
pub struct VercelAdapter;

impl VercelAdapter {
    fn resolve_token(config: &DeliveryConfig) -> Result<Option<String>> {
        let Some(env_name) = config
            .token_env
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        let val = std::env::var(env_name).map_err(|_| {
            BotsError::Denied(format!(
                "deploy token environment variable `{env_name}` is not set on this host"
            ))
        })?;
        if val.trim().is_empty() {
            return Err(BotsError::Denied(format!(
                "deploy token environment variable `{env_name}` is empty"
            )));
        }
        Ok(Some(val))
    }

    fn run_vercel(cwd: Option<&Path>, args: &[String], config: &DeliveryConfig) -> Result<String> {
        let token = Self::resolve_token(config)?;
        let mut cmd = Command::new("vercel");
        cmd.args(args)
            .stdin(Stdio::null())
            .env("NO_COLOR", "1")
            .env("CI", "1")
            .env("NODE_DISABLE_COMPILE_CACHE", "1")
            .env_remove("NODE_COMPILE_CACHE")
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH");
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        if let Some(scope) = config
            .vercel_scope
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cmd.args(["--scope", scope]);
        }
        if let Some(tok) = &token {
            cmd.args(["--token", tok]);
        }
        let out = cmd
            .output()
            .map_err(|e| BotsError::Process(format!("could not run vercel CLI: {e}")))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if !out.status.success() {
            let clean_err = crate::store::clean(if stderr.trim().is_empty() {
                stdout.trim()
            } else {
                stderr.trim()
            });
            return Err(BotsError::Process(format!("vercel failed: {clean_err}")));
        }
        Ok(stdout)
    }

    /// Parse the staged HTTPS deployment URL from `vercel deploy` output.
    pub fn parse_deploy_url(output: &str) -> Option<String> {
        output
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| line.starts_with("https://"))
            .map(str::to_owned)
    }

    /// Parse the first HTTPS deployment URL or ID from `vercel ls --prod` output.
    pub fn parse_live_deployment(output: &str) -> Option<String> {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(output.trim())
            && let Some(first) = val
                .get("deployments")
                .and_then(|d| d.as_array())
                .and_then(|arr| arr.first())
            && let Some(id) = first
                .get("uid")
                .or_else(|| first.get("url"))
                .and_then(|v| v.as_str())
        {
            return Some(id.to_owned());
        }
        output
            .lines()
            .flat_map(|line| line.split_whitespace())
            .find(|tok| tok.starts_with("https://") || tok.starts_with("dpl_"))
            .map(str::to_owned)
    }
}

impl DeployAdapter for VercelAdapter {
    fn stage(&self, req: &StageRequest) -> Result<StageResult> {
        let previous = self.current_live(&req.config).ok().flatten();
        let mut args: Vec<String> = vec![
            "deploy".into(),
            "--prod".into(),
            "--skip-domain".into(),
            "--yes".into(),
        ];
        if let Some(proj) = req
            .config
            .vercel_project
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push("--name".into());
            args.push(proj.to_owned());
        }
        let stdout = Self::run_vercel(Some(&req.worktree), &args, &req.config)?;
        let staged_url = Self::parse_deploy_url(&stdout).ok_or_else(|| {
            BotsError::Process("vercel deploy did not print a staged https:// URL".into())
        })?;
        // Resolve immutable deployment uid when `vercel inspect --format json` succeeds;
        // otherwise fall back to the immutable deployment URL itself (which `vercel promote` accepts).
        let deployment_id = Self::run_vercel(
            Some(&req.worktree),
            &["inspect".into(), staged_url.clone(), "--json".into()],
            &req.config,
        )
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw.trim()).ok())
        .and_then(|v| {
            v.get("id")
                .or_else(|| v.get("uid"))
                .and_then(|s| s.as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| staged_url.clone());
        Ok(StageResult {
            deployment_id,
            staged_url,
            previous_deployment_id: previous,
        })
    }

    fn promote(&self, deployment_id: &str, config: &DeliveryConfig) -> Result<PromoteResult> {
        Self::run_vercel(
            None,
            &["promote".into(), deployment_id.to_owned(), "--yes".into()],
            config,
        )?;
        let production_url = config
            .production_url
            .clone()
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| deployment_id.to_owned());
        Ok(PromoteResult { production_url })
    }

    fn current_live(&self, config: &DeliveryConfig) -> Result<Option<String>> {
        let mut args: Vec<String> = vec!["ls".into()];
        if let Some(proj) = config
            .vercel_project
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push(proj.to_owned());
        }
        args.push("--prod".into());
        let out = Self::run_vercel(None, &args, config)?;
        Ok(Self::parse_live_deployment(&out))
    }

    fn rollback(&self, previous_deployment_id: &str, config: &DeliveryConfig) -> Result<()> {
        Self::run_vercel(
            None,
            &[
                "rollback".into(),
                previous_deployment_id.to_owned(),
                "--yes".into(),
            ],
            config,
        )?;
        Ok(())
    }
}

/// Operator-configured custom deploy command adapter (structured JSON stdout).
#[derive(Clone, Debug, Default)]
pub struct CommandAdapter;

impl CommandAdapter {
    fn run_shell(cmd_str: &str, cwd: Option<&Path>, envs: &[(&str, &str)]) -> Result<String> {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", cmd_str]).stdin(Stdio::null());
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let out = cmd
            .output()
            .map_err(|e| BotsError::Process(format!("deploy command failed: {e}")))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if !out.status.success() {
            return Err(BotsError::Process(format!(
                "deploy command exited {:?}: {}",
                out.status.code(),
                crate::store::clean(if stderr.trim().is_empty() {
                    stdout.trim()
                } else {
                    stderr.trim()
                })
            )));
        }
        Ok(stdout)
    }
}

impl DeployAdapter for CommandAdapter {
    fn stage(&self, req: &StageRequest) -> Result<StageResult> {
        let script = req
            .config
            .stage_command
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| BotsError::Invalid("delivery.stage_command is not set".into()))?;
        let stdout = Self::run_shell(
            script,
            Some(&req.worktree),
            &[("RECODE_RELEASE_COMMIT", &req.commit)],
        )?;
        let val: serde_json::Value = serde_json::from_str(stdout.trim())
            .map_err(|e| BotsError::Process(format!("stage_command must output JSON: {e}")))?;
        let deployment_id = val
            .get("deployment_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| BotsError::Process("stage_command JSON missing deployment_id".into()))?
            .to_owned();
        let staged_url = val
            .get("staged_url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| BotsError::Process("stage_command JSON missing staged_url".into()))?
            .to_owned();
        let previous_deployment_id = val
            .get("previous_deployment_id")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        Ok(StageResult {
            deployment_id,
            staged_url,
            previous_deployment_id,
        })
    }

    fn promote(&self, deployment_id: &str, config: &DeliveryConfig) -> Result<PromoteResult> {
        let script = config
            .promote_command
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| BotsError::Invalid("delivery.promote_command is not set".into()))?;
        let stdout = Self::run_shell(script, None, &[("RECODE_DEPLOYMENT_ID", deployment_id)])?;
        let production_url = serde_json::from_str::<serde_json::Value>(stdout.trim())
            .ok()
            .and_then(|v| {
                v.get("production_url")
                    .and_then(|u| u.as_str())
                    .map(str::to_owned)
            })
            .or_else(|| config.production_url.clone())
            .unwrap_or_else(|| deployment_id.to_owned());
        Ok(PromoteResult { production_url })
    }

    fn current_live(&self, _config: &DeliveryConfig) -> Result<Option<String>> {
        Ok(None)
    }

    fn rollback(&self, previous_deployment_id: &str, config: &DeliveryConfig) -> Result<()> {
        let script = config
            .rollback_command
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| BotsError::Invalid("delivery.rollback_command is not set".into()))?;
        Self::run_shell(
            script,
            None,
            &[("RECODE_PREVIOUS_DEPLOYMENT_ID", previous_deployment_id)],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vercel_output_parsers_extract_urls_and_ids() {
        let deploy_out =
            "Vercel CLI 39.0\nInspect: https://vercel.com/x\nhttps://app-1a2b3c.vercel.app\n";
        assert_eq!(
            VercelAdapter::parse_deploy_url(deploy_out).as_deref(),
            Some("https://app-1a2b3c.vercel.app")
        );
        let ls_out = "Age  Deployment  Status\n2m  https://app-prev.vercel.app  Ready\n";
        assert_eq!(
            VercelAdapter::parse_live_deployment(ls_out).as_deref(),
            Some("https://app-prev.vercel.app")
        );
    }

    #[test]
    fn join_health_url_normalizes_slashes() {
        assert_eq!(
            join_health_url("https://example.com/", "/api/health"),
            "https://example.com/api/health"
        );
        assert_eq!(
            join_health_url("https://example.com", ""),
            "https://example.com/"
        );
    }
}
