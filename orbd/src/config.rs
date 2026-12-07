//! Project configuration: `.agents/orbd.toml` in the project repository.
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub hooks: Hooks,
    #[serde(default)]
    pub services: BTreeMap<String, ServiceSpec>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Hooks {
    #[serde(default = "HookCfg::setup_default")]
    pub setup: HookCfg,
    #[serde(default = "HookCfg::resume_default")]
    pub resume: HookCfg,
}

impl Default for Hooks {
    fn default() -> Self {
        Self {
            setup: HookCfg::setup_default(),
            resume: HookCfg::resume_default(),
        }
    }
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct HookCfg {
    pub timeout_secs: f64,
    /// When true, failure of a present hook fails provisioning/activation closed.
    #[serde(default = "yes")]
    pub required: bool,
}

impl HookCfg {
    // Amp stops setup after 20 minutes; resume should be short.
    fn setup_default() -> Self {
        Self {
            timeout_secs: 1200.0,
            required: true,
        }
    }
    fn resume_default() -> Self {
        Self {
            timeout_secs: 60.0,
            required: true,
        }
    }
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RestartPolicy {
    Always,
    #[default]
    OnFailure,
    Never,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ServiceSpec {
    pub command: String,
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Fixed port; otherwise one is allocated once and persisted.
    pub port: Option<u16>,
    /// HTTP path; 2xx/3xx = healthy. Without it, an accepting port = healthy.
    pub health: Option<String>,
    #[serde(default)]
    pub restart: RestartPolicy,
    #[serde(default = "default_max_restarts")]
    pub max_restarts: u32,
    /// Required services gate activation and task dispatch.
    #[serde(default = "yes")]
    pub required: bool,
    #[serde(default = "default_startup")]
    pub startup_timeout_secs: f64,
    #[serde(default = "default_interval")]
    pub health_interval_ms: u64,
    #[serde(default = "default_threshold")]
    pub unhealthy_threshold: u32,
    #[serde(default = "default_grace")]
    pub stop_grace_ms: u64,
}

fn default_max_restarts() -> u32 {
    5
}
fn default_startup() -> f64 {
    30.0
}
fn default_interval() -> u64 {
    1000
}
fn default_threshold() -> u32 {
    3
}
fn default_grace() -> u64 {
    3000
}

pub const RESERVED_ENV: &[&str] = &["PORT", "ORB_ID", "ORB_SERVICE", "ORB_ACTIVATION_EPOCH"];

pub fn validate_service_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !ok {
        bail!(
            "invalid service name {name:?}: lowercase letters, digits, hyphens; start alphanumeric; max 32"
        );
    }
    Ok(())
}

impl Config {
    pub fn path(project: &Path) -> std::path::PathBuf {
        project.join(".agents/orbd.toml")
    }

    pub fn load(project: &Path) -> Result<Self> {
        let path = Self::path(project);
        let cfg: Config = if path.exists() {
            let txt = std::fs::read_to_string(&path)?;
            toml::from_str(&txt).with_context(|| format!("parse {}", path.display()))?
        } else {
            Config::default()
        };
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {
        for (name, s) in &self.services {
            validate_service_name(name)?;
            if s.command.trim().is_empty() {
                bail!("service {name}: empty command");
            }
            for k in s.env.keys() {
                if RESERVED_ENV.contains(&k.as_str()) {
                    bail!("service {name}: env {k} is managed by orbd");
                }
            }
            if let Some(h) = &s.health
                && !h.starts_with('/')
            {
                bail!("service {name}: health must be a path starting with /");
            }
            if let Some(cwd) = &s.cwd
                && (Path::new(cwd).is_absolute() || cwd.split('/').any(|c| c == ".."))
            {
                bail!("service {name}: cwd must be relative to the project root");
            }
        }
        for h in [&self.hooks.setup, &self.hooks.resume] {
            if h.timeout_secs.is_nan() || h.timeout_secs <= 0.0 {
                bail!("hook timeout must be positive");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_services_and_rejects_bad_config() {
        let cfg: Config = toml::from_str(
            r#"
            [hooks.resume]
            timeout_secs = 5
            [services.web]
            command = "bun run server.ts"
            cwd = "app"
            env = { MODE = "dev" }
            health = "/healthz"
            restart = "always"
            "#,
        )
        .unwrap();
        cfg.validate().unwrap();
        let web = &cfg.services["web"];
        assert_eq!(web.restart, RestartPolicy::Always);
        assert!(web.required);
        assert_eq!(cfg.hooks.resume.timeout_secs, 5.0);
        assert_eq!(cfg.hooks.setup.timeout_secs, 1200.0);

        for bad in [
            "[services.Web]\ncommand='x'",
            "[services.web]\ncommand='x'\nenv={PORT='1'}",
            "[services.web]\ncommand='x'\ncwd='../out'",
            "[services.web]\ncommand='x'\nhealth='healthz'",
            "[services.web]\ncommand='x'\nrestart='sometimes'",
            "[services.web]\ncommand='x'\nbogus=1",
        ] {
            let parsed: Result<Config> = toml::from_str(bad).map_err(Into::into);
            assert!(
                parsed.and_then(|c| c.validate()).is_err(),
                "accepted: {bad}"
            );
        }
    }
}
