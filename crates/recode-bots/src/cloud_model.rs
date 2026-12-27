//! Cloud execution, 3-tier delivery, release records, and push notification models.
//!
//! Stored inside `bots.cloud_json`, `bot_releases`, and `bot_notifications`. All secrets stay in
//! host environment variables referenced by name (`*_env`), never serialized into SQLite.

use crate::error::{BotsError, Result};
use crate::model::{Bot, Task};
use serde::{Deserialize, Serialize};

/// How a bot's workers execute tasks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerBackendKind {
    /// Local worktree + Recodeing sandbox jail (supports existing local CLIs/subscriptions).
    #[default]
    Local,
    /// Colocated `orbd` Linux Docker + nftables sandbox with hard USD caps and Portal previews.
    Orbd,
}

impl WorkerBackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Orbd => "orbd",
        }
    }
}

/// The cap of a worker whose bot sets none, where one is needed. A lower daily cap takes its place.
pub const DEFAULT_WORKER_CAP_MICRO_USD: u64 = 2_000_000;

/// Settings for executing a bot's workers inside colocated `orbd`. The two spend caps hold for
/// workers on either backend.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrbdConfig {
    /// Path to `orbd` host home containing `host.db`. Falls back to `ORBD_HOME` or `~/.orbd`.
    pub home: Option<String>,
    /// Optional registered `orbd` project alias (for example `repo.ing`).
    pub project: Option<String>,
    /// Optional existing orb name; when empty, one is provisioned deterministically per task.
    pub orb: Option<String>,
    /// Spend cap per worker attempt, in micro-USD (`1_000_000` = $1.00). A local worker is given
    /// it as its spend ceiling.
    pub max_micro_usd_per_task: Option<u64>,
    /// Daily spend cap across this bot's workers, in micro-USD. The lead agent's runs are not
    /// counted.
    pub max_micro_usd_per_day: Option<u64>,
    /// Allowed HTTPS host suffixes through `orbd`'s auditing egress proxy.
    pub allow_egress: Vec<String>,
    /// Optional service name inside the orb to expose via an authenticated Portal preview link.
    pub portal_service: Option<String>,
    /// Base URL for Portal preview links (for example `https://cloudbox.tail.ts.net:7900`).
    pub portal_base_url: Option<String>,
    /// `orbd` coding engine (`orbd` default, or `claude-code`).
    pub engine: Option<String>,
}

/// What happens after the lead agent accepts a verified change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryMode {
    /// Push branch and open a pull request (existing behavior).
    #[default]
    PrOnly,
    /// No PR: serialize through release queue, build a staged production deploy, verify staged
    /// health, then ask for 1-tap Promote from phone/dashboard.
    StagedPromote,
    /// No PR: serialize through release queue, build staged deploy, verify staged health, promote
    /// to live production, verify live health, and auto-rollback on live health failure.
    AutoDeploy,
}

impl DeliveryMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PrOnly => "pr_only",
            Self::StagedPromote => "staged_promote",
            Self::AutoDeploy => "auto_deploy",
        }
    }
}

/// Deployment backend used by the release controller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeployAdapterKind {
    #[default]
    None,
    /// Vercel CLI staged production deploy (`vercel deploy --prod --skip-domain` -> `vercel promote`).
    Vercel,
    /// Operator-configured stage/promote/rollback commands returning structured JSON.
    Command,
}

impl DeployAdapterKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Vercel => "vercel",
            Self::Command => "command",
        }
    }
}

/// Per-bot production delivery rules. Enforced deterministically by the controller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeliveryConfig {
    pub mode: DeliveryMode,
    pub adapter: DeployAdapterKind,
    /// Optional Vercel project name or ID.
    pub vercel_project: Option<String>,
    /// Optional Vercel team/scope slug.
    pub vercel_scope: Option<String>,
    /// Environment variable name holding the deploy token (for example `VERCEL_TOKEN`).
    pub token_env: Option<String>,
    /// Operator-configured stage command (only used when `adapter == Command`).
    pub stage_command: Option<String>,
    /// Operator-configured promote command (only used when `adapter == Command`).
    pub promote_command: Option<String>,
    /// Operator-configured rollback command (only used when `adapter == Command`).
    pub rollback_command: Option<String>,
    /// Live production URL to probe after promotion (for example `https://example.com`).
    pub production_url: Option<String>,
    /// Path appended to staged & live URLs during health verification (defaults to `/`).
    pub health_path: Option<String>,
    /// Optional substring required in the health response body.
    pub health_expect: Option<String>,
    /// Automatically restore `previous_deployment_id` when live health check fails.
    pub auto_rollback: bool,
    /// Path globs that force `PrOnly` even when `mode` is `StagedPromote` or `AutoDeploy`.
    pub protected_globs: Vec<String>,
}

impl Default for DeliveryConfig {
    fn default() -> Self {
        Self {
            mode: DeliveryMode::PrOnly,
            adapter: DeployAdapterKind::None,
            vercel_project: None,
            vercel_scope: None,
            token_env: None,
            stage_command: None,
            promote_command: None,
            rollback_command: None,
            production_url: None,
            health_path: None,
            health_expect: None,
            auto_rollback: true,
            protected_globs: Vec::new(),
        }
    }
}

/// Push notification payload format.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyFormat {
    #[default]
    Ntfy,
    GenericJson,
    Discord,
    Slack,
}

/// Outbound push notifications so the operator can walk away and get alerted on their phone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifyConfig {
    /// Environment variable name holding the webhook/topic URL (for example `RECODE_NOTIFY_URL`).
    pub url_env: Option<String>,
    /// Optional environment variable name holding a Bearer token for the webhook.
    pub token_env: Option<String>,
    pub format: NotifyFormat,
    /// Optional clickable base URL of the cloud dashboard (for example `https://box.tail.ts.net`).
    pub dashboard_url: Option<String>,
}

/// Combined cloud execution, delivery, and notification config stored in `bots.cloud_json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudConfig {
    pub backend: WorkerBackendKind,
    pub orbd: OrbdConfig,
    pub delivery: DeliveryConfig,
    pub notify: NotifyConfig,
}

/// Validate an environment variable name (never a raw secret or URL).
pub fn valid_env_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_uppercase() || b == b'_')
}

/// Validate an HTTP(S) base URL (HTTPS required except loopback for tests).
pub fn valid_http_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    trimmed.starts_with("https://")
        || trimmed.starts_with("http://127.0.0.1")
        || trimmed.starts_with("http://localhost")
}

impl CloudConfig {
    /// The most one worker attempt may cost, in micro-USD. `None` when nothing limits it: a local
    /// worker of a bot with no cap at all. With only a daily cap a worker still needs one of its
    /// own, or what it takes from the day could not be known.
    pub fn worker_cap_micro_usd(&self) -> Option<u64> {
        let needs_one =
            self.backend == WorkerBackendKind::Orbd || self.orbd.max_micro_usd_per_day.is_some();
        let default = match self.orbd.max_micro_usd_per_day {
            Some(day_cap) => day_cap.min(DEFAULT_WORKER_CAP_MICRO_USD),
            None => DEFAULT_WORKER_CAP_MICRO_USD,
        };
        self.orbd
            .max_micro_usd_per_task
            .or(needs_one.then_some(default))
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(cap) = self.orbd.max_micro_usd_per_task
            && cap == 0
        {
            return Err(BotsError::invalid(
                "orbd.max_micro_usd_per_task must be above zero",
            ));
        }
        if self.orbd.max_micro_usd_per_day == Some(0) {
            return Err(BotsError::invalid(
                "orbd.max_micro_usd_per_day must be above zero; pause the bot to stop its workers",
            ));
        }
        if let (Some(task_cap), Some(day_cap)) = (
            self.orbd.max_micro_usd_per_task,
            self.orbd.max_micro_usd_per_day,
        ) && day_cap < task_cap
        {
            return Err(BotsError::invalid(
                "orbd.max_micro_usd_per_day must cover at least one task",
            ));
        }
        if let Some(engine) = &self.orbd.engine
            && !matches!(engine.as_str(), "orbd" | "claude-code")
        {
            return Err(BotsError::invalid(format!(
                "unsupported orbd engine `{engine}` (expected `orbd` or `claude-code`)"
            )));
        }
        if let Some(base) = &self.orbd.portal_base_url
            && !base.trim().is_empty()
            && !valid_http_url(base)
        {
            return Err(BotsError::invalid(
                "orbd.portal_base_url must be an https:// URL (or loopback for local tests)",
            ));
        }
        for host in &self.orbd.allow_egress {
            let h = host.trim();
            if h.is_empty()
                || h.contains('/')
                || h.contains(':')
                || h.chars().any(char::is_whitespace)
            {
                return Err(BotsError::invalid(format!(
                    "invalid egress host `{host}` (use bare hostnames like registry.npmjs.org)"
                )));
            }
        }
        self.delivery.validate()?;
        self.notify.validate()?;
        Ok(())
    }
}

impl DeliveryConfig {
    pub fn validate(&self) -> Result<()> {
        if let Some(env_name) = &self.token_env
            && !env_name.trim().is_empty()
            && !valid_env_name(env_name.trim())
        {
            return Err(BotsError::invalid(
                "delivery.token_env must be an uppercase environment variable name (e.g. VERCEL_TOKEN)",
            ));
        }
        if let Some(url) = &self.production_url
            && !url.trim().is_empty()
            && !valid_http_url(url)
        {
            return Err(BotsError::invalid(
                "delivery.production_url must be an https:// URL (or loopback for tests)",
            ));
        }
        if let Some(path) = &self.health_path
            && !path.trim().is_empty()
            && (!path.starts_with('/') || path.chars().any(char::is_whitespace))
        {
            return Err(BotsError::invalid(
                "delivery.health_path must start with `/` and contain no spaces",
            ));
        }
        for glob in &self.protected_globs {
            globset::Glob::new(glob)
                .map_err(|e| BotsError::invalid(format!("protected glob `{glob}`: {e}")))?;
        }
        if self.mode != DeliveryMode::PrOnly && self.adapter == DeployAdapterKind::None {
            return Err(BotsError::invalid(
                "non-PR delivery requires a deploy adapter (`vercel` or `command`)",
            ));
        }
        if self.adapter == DeployAdapterKind::Command
            && self
                .stage_command
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
        {
            return Err(BotsError::invalid(
                "command deploy adapter requires delivery.stage_command",
            ));
        }
        Ok(())
    }
}

impl NotifyConfig {
    pub fn validate(&self) -> Result<()> {
        if let Some(env_name) = &self.url_env
            && !env_name.trim().is_empty()
            && !valid_env_name(env_name.trim())
        {
            return Err(BotsError::invalid(
                "notify.url_env must be an uppercase environment variable name (e.g. RECODE_NOTIFY_URL)",
            ));
        }
        if let Some(env_name) = &self.token_env
            && !env_name.trim().is_empty()
            && !valid_env_name(env_name.trim())
        {
            return Err(BotsError::invalid(
                "notify.token_env must be an uppercase environment variable name",
            ));
        }
        if let Some(url) = &self.dashboard_url
            && !url.trim().is_empty()
            && !valid_http_url(url)
        {
            return Err(BotsError::invalid(
                "notify.dashboard_url must be an https:// URL (or loopback for tests)",
            ));
        }
        Ok(())
    }
}

/// Lifecycle state of one release managed by the serialized release controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseState {
    Queued,
    Integrating,
    Staging,
    AwaitingPromote,
    Promoting,
    CheckingHealth,
    Live,
    RollingBack,
    RolledBack,
    Failed,
    Cancelled,
}

impl ReleaseState {
    pub const ALL: [Self; 11] = [
        Self::Queued,
        Self::Integrating,
        Self::Staging,
        Self::AwaitingPromote,
        Self::Promoting,
        Self::CheckingHealth,
        Self::Live,
        Self::RollingBack,
        Self::RolledBack,
        Self::Failed,
        Self::Cancelled,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Integrating => "integrating",
            Self::Staging => "staging",
            Self::AwaitingPromote => "awaiting_promote",
            Self::Promoting => "promoting",
            Self::CheckingHealth => "checking_health",
            Self::Live => "live",
            Self::RollingBack => "rolling_back",
            Self::RolledBack => "rolled_back",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| BotsError::invalid(format!("unknown release state `{s}`")))
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::RolledBack | Self::Failed | Self::Cancelled)
    }

    /// States that occupy the bot's single-slot serialized release queue.
    pub fn holds_queue_lock(self) -> bool {
        matches!(
            self,
            Self::Integrating
                | Self::Staging
                | Self::Promoting
                | Self::CheckingHealth
                | Self::RollingBack
        )
    }

    pub fn can_move_to(self, next: Self) -> bool {
        use ReleaseState::*;
        if self == next {
            return false;
        }
        match self {
            Queued => matches!(next, Integrating | Failed | Cancelled),
            Integrating => matches!(next, Staging | Failed | Cancelled),
            Staging => matches!(next, AwaitingPromote | Promoting | Failed | Cancelled),
            AwaitingPromote => matches!(next, Promoting | Cancelled | Failed),
            // Back to waiting when the base branch cannot be moved yet.
            Promoting => matches!(
                next,
                AwaitingPromote | CheckingHealth | Live | RollingBack | Failed
            ),
            CheckingHealth => matches!(next, Live | RollingBack | Failed),
            Live => matches!(next, RollingBack),
            RollingBack => matches!(next, RolledBack | Failed),
            RolledBack | Failed | Cancelled => false,
        }
    }
}

/// One durable release record in `bot_releases`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub id: String,
    pub bot_id: String,
    pub task_id: String,
    pub state: ReleaseState,
    pub delivery_mode: DeliveryMode,
    pub target: String,
    pub base_commit: String,
    pub source_commit: String,
    pub integrated_commit: Option<String>,
    pub deployment_id: Option<String>,
    pub staged_url: Option<String>,
    pub production_url: Option<String>,
    pub previous_deployment_id: Option<String>,
    pub health: serde_json::Value,
    pub evidence: serde_json::Value,
    pub failure: Option<String>,
    pub attempts: u32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub promoted_at_ms: Option<i64>,
    pub rolled_back_at_ms: Option<i64>,
}

/// One queued or sent push notification in `bot_notifications`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub id: String,
    pub bot_id: String,
    pub task_id: Option<String>,
    pub event_kind: String,
    pub dedupe_key: String,
    pub title: String,
    pub body: String,
    pub url: Option<String>,
    pub state: String,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Compute the effective delivery mode for `task`, enforcing protected-path downgrades.
///
/// If ANY changed file matches `bot.cloud.delivery.protected_globs`, non-PR delivery is
/// automatically downgraded to `DeliveryMode::PrOnly` with an explanation naming the files.
pub fn effective_delivery_mode(bot: &Bot, task: &Task) -> Result<(DeliveryMode, Option<String>)> {
    let configured = bot.cloud.delivery.mode;
    if configured == DeliveryMode::PrOnly {
        return Ok((DeliveryMode::PrOnly, None));
    }
    let globs = &bot.cloud.delivery.protected_globs;
    if globs.is_empty() || task.changed_files.is_empty() {
        return Ok((configured, None));
    }
    let mut builder = globset::GlobSetBuilder::new();
    for pattern in globs {
        builder.add(
            globset::Glob::new(pattern)
                .map_err(|e| BotsError::invalid(format!("protected glob `{pattern}`: {e}")))?,
        );
    }
    let set = builder
        .build()
        .map_err(|e| BotsError::invalid(format!("protected globs: {e}")))?;
    let matched: Vec<&str> = task
        .changed_files
        .iter()
        .filter(|path| set.is_match(path.as_str()))
        .map(String::as_str)
        .collect();
    if matched.is_empty() {
        Ok((configured, None))
    } else {
        Ok((
            DeliveryMode::PrOnly,
            Some(format!(
                "downgraded to PR-only because protected paths were changed: {}",
                matched.join(", ")
            )),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BotLimits, BotModel, BotPolicy, BotState, Outcomes, TaskState};

    fn sample_bot(mode: DeliveryMode, protected: &[&str]) -> Bot {
        Bot {
            id: "bot_1".into(),
            name: "Keeper".into(),
            description: String::new(),
            owner: "local".into(),
            responsibility: "ship".into(),
            project_path: "/tmp".into(),
            repos: vec!["acme/app".into()],
            instructions: String::new(),
            success_criteria: String::new(),
            verify_command: "cargo test".into(),
            base_branch: "main".into(),
            model: BotModel::default(),
            policy: BotPolicy::default(),
            limits: BotLimits::default(),
            cloud: CloudConfig {
                delivery: DeliveryConfig {
                    mode,
                    adapter: if mode == DeliveryMode::PrOnly {
                        DeployAdapterKind::None
                    } else {
                        DeployAdapterKind::Vercel
                    },
                    protected_globs: protected.iter().map(|s| (*s).to_owned()).collect(),
                    ..DeliveryConfig::default()
                },
                ..CloudConfig::default()
            },
            state: BotState::Active,
            lead_cursor: 0,
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }

    fn sample_task(files: &[&str]) -> Task {
        Task {
            id: "task_1".into(),
            bot_id: "bot_1".into(),
            key: None,
            kind: "change".into(),
            mode: "change".into(),
            origin: "lead".into(),
            title: "Update UI".into(),
            objective: "Fix button".into(),
            acceptance: Vec::new(),
            context: String::new(),
            evidence: Vec::new(),
            write_scope: Vec::new(),
            depends_on: Vec::new(),
            inputs: Vec::new(),
            state: TaskState::Reviewing,
            outcomes: Outcomes::default(),
            base_commit: None,
            branch: None,
            head_commit: None,
            patch_sha256: None,
            changed_files: files.iter().map(|s| (*s).to_owned()).collect(),
            attempt: 1,
            max_attempts: 2,
            max_requests: 10,
            max_runtime_ms: 60_000,
            next_attempt_at_ms: None,
            failure: None,
            correlation: None,
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }

    #[test]
    fn protected_globs_force_pr_only_downgrade() {
        let bot = sample_bot(
            DeliveryMode::AutoDeploy,
            &["migrations/**", "solana/**", "auth/**"],
        );
        let ui_task = sample_task(&["src/components/Header.tsx"]);
        assert_eq!(
            effective_delivery_mode(&bot, &ui_task).unwrap(),
            (DeliveryMode::AutoDeploy, None)
        );
        let sensitive = sample_task(&["src/app.tsx", "solana/swap.rs"]);
        let (mode, reason) = effective_delivery_mode(&bot, &sensitive).unwrap();
        assert_eq!(mode, DeliveryMode::PrOnly);
        assert!(reason.unwrap().contains("solana/swap.rs"));
    }

    #[test]
    fn cloud_config_rejects_raw_secret_in_env_field_and_non_pr_without_adapter() {
        let mut cfg = CloudConfig::default();
        cfg.delivery.mode = DeliveryMode::AutoDeploy;
        assert!(cfg.validate().is_err());

        cfg.delivery.adapter = DeployAdapterKind::Vercel;
        cfg.delivery.token_env = Some("vercel_raw_secret_abc".into());
        assert!(cfg.validate().is_err());

        cfg.delivery.token_env = Some("VERCEL_TOKEN".into());
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn a_worker_has_a_cap_wherever_one_is_needed() {
        let cap = |backend, per_task, per_day| {
            CloudConfig {
                backend,
                orbd: OrbdConfig {
                    max_micro_usd_per_task: per_task,
                    max_micro_usd_per_day: per_day,
                    ..OrbdConfig::default()
                },
                ..CloudConfig::default()
            }
            .worker_cap_micro_usd()
        };
        let default = Some(DEFAULT_WORKER_CAP_MICRO_USD);
        for backend in [WorkerBackendKind::Local, WorkerBackendKind::Orbd] {
            assert_eq!(cap(backend, Some(7), None), Some(7));
            assert_eq!(cap(backend, Some(7), Some(9)), Some(7));
            assert_eq!(cap(backend, None, Some(9_000_000)), default);
        }
        // One that is lower than the default would otherwise never let a worker start.
        for backend in [WorkerBackendKind::Local, WorkerBackendKind::Orbd] {
            assert_eq!(cap(backend, None, Some(1_000_000)), Some(1_000_000));
        }
        assert_eq!(cap(WorkerBackendKind::Orbd, None, None), default);
        assert_eq!(cap(WorkerBackendKind::Local, None, None), None);
    }

    #[test]
    fn a_daily_cap_of_zero_is_refused_by_name() {
        let config = CloudConfig {
            orbd: OrbdConfig {
                max_micro_usd_per_day: Some(0),
                ..OrbdConfig::default()
            },
            ..CloudConfig::default()
        };
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("orbd.max_micro_usd_per_day"), "{error}");
    }

    #[test]
    fn release_state_machine_prevents_illegal_moves() {
        assert!(ReleaseState::Queued.can_move_to(ReleaseState::Integrating));
        assert!(!ReleaseState::Queued.can_move_to(ReleaseState::Live));
        assert!(ReleaseState::Live.can_move_to(ReleaseState::RollingBack));
        assert!(!ReleaseState::RolledBack.can_move_to(ReleaseState::Live));
    }
}
