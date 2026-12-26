//! Shared IPC, event, telemetry, and Proof Card contract for Recodeing Walk Away runs.
//!
//! Pure data types and deterministic helpers with no I/O or clocks. All crates (`recode-store`,
//! `recode-press`, `recode-server`, `orbd`, and front-end clients) speak `recode-walkaway@v1`.

use serde::{Deserialize, Serialize};

/// Wire contract version for Walk Away run events and API payloads.
pub const WALKAWAY_CONTRACT: &str = "recode-walkaway@v1";

/// Wire contract version for Pressings Proof Cards.
pub const PROOF_CARD_CONTRACT: &str = "recode-proof-card@v1";

/// Curated allowlist for the `Docs & Registries` egress profile.
pub const DOCS_AND_REGISTRIES_ALLOWLIST: &[&str] = &[
    "docs.rs",
    "crates.io",
    "static.crates.io",
    "index.crates.io",
    "registry.npmjs.org",
    "pypi.org",
    "files.pythonhosted.org",
    "github.com",
    "api.github.com",
    "raw.githubusercontent.com",
    "developer.apple.com",
    "developer.mozilla.org",
];

/// Lifecycle state of an unattended Walk Away worktree run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WalkAwayRunState {
    /// Actively executing inside an isolated Git worktree.
    Running,
    /// Halted cleanly by `recode-kernel` before exceeding the hard spend ceiling.
    FuseBlown,
    /// Hydrated from a `recode-store` checkpoint after a cap bump and running again.
    Resumed,
    /// Finished normally; Proof Card and finish-line diff are ready.
    Completed,
    /// Stopped on an error or fail-closed containment fault.
    Failed,
    /// Stopped explicitly by the operator.
    Cancelled,
}

impl WalkAwayRunState {
    /// Canonical uppercase wire/database spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "RUNNING",
            Self::FuseBlown => "FUSE_BLOWN",
            Self::Resumed => "RESUMED",
            Self::Completed => "COMPLETED",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
        }
    }

    /// Parse a stored state name.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "RUNNING" => Some(Self::Running),
            "FUSE_BLOWN" => Some(Self::FuseBlown),
            "RESUMED" => Some(Self::Resumed),
            "COMPLETED" => Some(Self::Completed),
            "FAILED" => Some(Self::Failed),
            "CANCELLED" => Some(Self::Cancelled),
            _ => None,
        }
    }

    /// Whether the run is actively executing right now.
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Resumed)
    }
}

/// Network egress containment profile enforced by `orbd`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressProfile {
    /// Zero outbound internet access; every external request is denied fail-closed.
    #[default]
    Offline,
    /// Curated documentation hosts and package registries only.
    DocsRegistries,
    /// Project-configured host allowlist (`.recode/egress.json` or settings).
    ProjectAllowlist,
    /// Explicit user-supplied list of bare host suffixes.
    Custom,
}

impl EgressProfile {
    /// Canonical wire/database name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::DocsRegistries => "docs_registries",
            Self::ProjectAllowlist => "project_allowlist",
            Self::Custom => "custom",
        }
    }

    /// Display label for the Walk Away composer and badges.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Offline => "Offline",
            Self::DocsRegistries => "Docs & Registries",
            Self::ProjectAllowlist => "Project Allowlist",
            Self::Custom => "Custom",
        }
    }

    /// Parse a profile name from UI/CLI/database input.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "offline" => Some(Self::Offline),
            "docs_registries" | "docs-registries" | "docs & registries" | "docs" => {
                Some(Self::DocsRegistries)
            }
            "project_allowlist" | "project-allowlist" | "project allowlist" | "project" => {
                Some(Self::ProjectAllowlist)
            }
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    /// Built-in bare host suffixes allowed by this profile before project/custom additions.
    pub fn default_allowlist(self) -> Vec<String> {
        match self {
            Self::DocsRegistries => DOCS_AND_REGISTRIES_ALLOWLIST
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            Self::Offline | Self::ProjectAllowlist | Self::Custom => Vec::new(),
        }
    }
}

/// Normalize and validate a bare host suffix for egress allowlisting.
pub fn normalize_host_pattern(raw: &str) -> Option<String> {
    let clean = raw
        .trim()
        .trim_start_matches("*.")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if clean.is_empty()
        || clean.len() > 253
        || clean.contains('/')
        || clean.contains(':')
        || clean.contains('@')
        || clean.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(clean)
}

/// True when `host` matches any bare host suffix in `allowlist` on an exact or dot boundary.
pub fn host_matches_allowlist(allowlist: &[String], host: &str) -> bool {
    let target = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if target.is_empty() {
        return false;
    }
    allowlist.iter().any(|entry| {
        let Some(pat) = normalize_host_pattern(entry) else {
            return false;
        };
        target == pat || (target.len() > pat.len() && target.ends_with(&format!(".{pat}")))
    })
}

/// Policy verdict recorded for each intercepted egress request or gated tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PolicyVerdict {
    /// Permitted by policy or an explicit scoped override.
    Allowed,
    /// Denied by `orbd` egress containment policy.
    Blocked,
    /// Clipped or denied by `recode-gate` command/filesystem policy.
    Gated,
}

/// Scope of an operator override on a blocked egress host or gated action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverrideScope {
    /// Permit exactly one matching attempt, then re-lock automatically.
    AllowOnce,
    /// Permit matching attempts for the remainder of this run only.
    AllowForRun,
}

impl OverrideScope {
    /// Canonical wire/database spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AllowOnce => "allow_once",
            Self::AllowForRun => "allow_for_run",
        }
    }

    /// Parse a scope name.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "allow_once" | "once" => Some(Self::AllowOnce),
            "allow_for_run" | "run" | "for_run" => Some(Self::AllowForRun),
            _ => None,
        }
    }
}

/// Live spend fuse telemetry derived authoritatively from `recode-kernel::budget::Budget`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpendFuseState {
    /// Measured spend in micro-dollars. `None` when unknown (never fabricated as zero).
    pub spent_micro_usd: Option<u64>,
    /// Authoritative hard spend cap in micro-dollars enforced by `recode-kernel`.
    pub cap_micro_usd: u64,
    /// Worst-case cost currently reserved by in-flight requests.
    pub in_flight_estimate_micro_usd: u64,
    /// Remaining headroom under `cap_micro_usd`, if measured spend is known.
    pub remaining_micro_usd: Option<u64>,
    /// Observed burn rate in micro-dollars per minute, if elapsed time and spend are known.
    pub burn_rate_micro_usd_per_min: Option<u64>,
    /// Whether the kernel spend fuse is currently tripped.
    pub tripped: bool,
    /// Authoritative reason from `recode-kernel` when tripped (e.g. `spend_limit`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trip_reason: Option<String>,
    /// Last completed tool call before halt or latest step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool_call: Option<String>,
    /// Bounded history of measured spend ticks in micro-dollars for the UI burn sparkline.
    #[serde(default)]
    pub spend_ticks_micro_usd: Vec<u64>,
}

/// One intercepted network egress request (`orbd`) or tool action (`recode-gate`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgressAuditEntry {
    /// Unique entry identifier.
    pub id: String,
    /// Run identifier.
    pub run_id: String,
    /// Monotonic per-run event sequence number.
    pub seq: u64,
    /// Unix epoch timestamp in milliseconds.
    pub timestamp_ms: u64,
    /// Subsystem that emitted the verdict (`"orbd"` or `"recode-gate"`).
    pub source: String,
    /// Hostname (for `orbd`) or tool/target (for `recode-gate`).
    pub target: String,
    /// HTTP method (`CONNECT`/`GET`) or command summary.
    pub method: String,
    /// Target TCP port when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Policy verdict (`ALLOWED`, `BLOCKED`, `GATED`).
    pub verdict: PolicyVerdict,
    /// Human-readable reason or rule identifier.
    pub reason: String,
    /// Scoped override that authorized this entry, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_scope: Option<OverrideScope>,
}

/// Deterministic checkpoint flushed to `recode-store` on fuse trip or halt for clean resume.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCheckpoint {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take_id: Option<String>,
    pub worktree_path: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    pub spent_micro_usd: u64,
    pub cap_micro_usd: u64,
    pub completed_requests: u32,
    pub failed_requests: u32,
    pub requested_output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool_call: Option<String>,
    pub transcript_len: usize,
    pub saved_ms: u64,
}

/// What the project's tests said of an arm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArmCheck {
    Passed,
    Failed,
    /// They did not run, or did not end. Never taken for either of the others.
    #[default]
    Unknown,
}

impl ArmCheck {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Unknown => "not tested",
        }
    }
}

/// The result of tests as one line. Counts only where they are known.
pub fn tests_line(status: &str, passed: u32, failed: u32) -> String {
    if passed == 0 && failed == 0 {
        status.to_string()
    } else {
        format!("{status} ({passed} passed / {failed} failed)")
    }
}

/// One model arm inside a 2-model Race Mode comparison scored by Climb.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClimbArmScore {
    pub run_id: String,
    pub provider: String,
    pub model: String,
    pub branch: String,
    pub worktree_path: String,
    /// Numeric Climb / Uphill score (0..=100) when evaluated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub climb_score: Option<f64>,
    pub tests_passed: u32,
    pub tests_failed: u32,
    /// What decides first. The counts above are zero where only this is known.
    #[serde(default)]
    pub check: ArmCheck,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_command: Option<String>,
    /// Why there is no result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_note: Option<String>,
    pub duration_ms: u64,
    pub spent_micro_usd: Option<u64>,
    pub diff_files: u64,
    pub diff_added: u64,
    pub diff_removed: u64,
    pub egress_allowed: u64,
    pub egress_blocked: u64,
    pub winner: bool,
}

impl ClimbArmScore {
    /// What the tests said, with the reason when they said nothing.
    pub fn tests_line(&self) -> String {
        let line = tests_line(self.check.as_str(), self.tests_passed, self.tests_failed);
        match &self.check_note {
            Some(note) => format!("{line}: {note}"),
            None => line,
        }
    }

    /// The mark of the arm that won. One that nothing tested does not look like one that passed.
    pub fn crown(&self) -> &'static str {
        match self.check {
            _ if !self.winner => "",
            ArmCheck::Unknown => "WINNER, UNTESTED",
            _ => "WINNER",
        }
    }
}

/// Side-by-side Climb Race Mode comparison attached to Proof Cards.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RaceComparisonPayload {
    pub race_id: String,
    pub arms: Vec<ClimbArmScore>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_delta_micro_usd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_delta_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner_run_id: Option<String>,
    #[serde(default)]
    pub discarded_run_ids: Vec<String>,
}

/// Verified visual Proof Card assembled on run completion or fuse halt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProofCardPayload {
    pub contract: String,
    pub run_id: String,
    pub title: String,
    pub branch: String,
    pub provider: String,
    pub model: String,
    pub state: WalkAwayRunState,
    /// `"ui_pressing"` when a visual Pressing preview exists, else `"diff_summary"`.
    pub preview_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressing_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressing_url: Option<String>,
    #[serde(default)]
    pub changed_files: Vec<String>,
    pub diff_added: u64,
    pub diff_removed: u64,
    pub diff_excerpt: String,
    pub spent_micro_usd: Option<u64>,
    pub cap_micro_usd: u64,
    pub duration_ms: u64,
    pub tests_passed: u32,
    pub tests_failed: u32,
    pub tests_status: String,
    pub egress_allowed: u64,
    pub egress_blocked: u64,
    pub gate_blocked: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub race: Option<RaceComparisonPayload>,
    pub generated_ms: u64,
}

/// Append-only event emitted by Walk Away runs into `recode-store` and live UI streams.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunEvent {
    StateChanged {
        run_id: String,
        seq: u64,
        timestamp_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<WalkAwayRunState>,
        to: WalkAwayRunState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    SpendTick {
        run_id: String,
        seq: u64,
        timestamp_ms: u64,
        fuse: SpendFuseState,
    },
    FuseTripped {
        run_id: String,
        seq: u64,
        timestamp_ms: u64,
        fuse: SpendFuseState,
        checkpoint: RunCheckpoint,
    },
    CapBumped {
        run_id: String,
        seq: u64,
        timestamp_ms: u64,
        old_cap_micro_usd: u64,
        new_cap_micro_usd: u64,
        fuse: SpendFuseState,
    },
    EgressEvent {
        run_id: String,
        seq: u64,
        timestamp_ms: u64,
        entry: EgressAuditEntry,
        allowed_total: u64,
        blocked_total: u64,
    },
    GateEvent {
        run_id: String,
        seq: u64,
        timestamp_ms: u64,
        entry: EgressAuditEntry,
        gate_blocked_total: u64,
    },
    PolicyOverride {
        run_id: String,
        seq: u64,
        timestamp_ms: u64,
        source: String,
        target: String,
        scope: OverrideScope,
    },
    OutputChunk {
        run_id: String,
        seq: u64,
        timestamp_ms: u64,
        stream: String,
        text: String,
    },
    CheckpointSaved {
        run_id: String,
        seq: u64,
        timestamp_ms: u64,
        checkpoint: RunCheckpoint,
    },
    ProofCardReady {
        run_id: String,
        seq: u64,
        timestamp_ms: u64,
        proof_card: ProofCardPayload,
    },
    RaceScored {
        run_id: String,
        seq: u64,
        timestamp_ms: u64,
        race: RaceComparisonPayload,
    },
}

impl RunEvent {
    /// The run identifier this event belongs to.
    pub fn run_id(&self) -> &str {
        match self {
            Self::StateChanged { run_id, .. }
            | Self::SpendTick { run_id, .. }
            | Self::FuseTripped { run_id, .. }
            | Self::CapBumped { run_id, .. }
            | Self::EgressEvent { run_id, .. }
            | Self::GateEvent { run_id, .. }
            | Self::PolicyOverride { run_id, .. }
            | Self::OutputChunk { run_id, .. }
            | Self::CheckpointSaved { run_id, .. }
            | Self::ProofCardReady { run_id, .. }
            | Self::RaceScored { run_id, .. } => run_id,
        }
    }

    /// Monotonic per-run sequence number.
    pub fn seq(&self) -> u64 {
        match self {
            Self::StateChanged { seq, .. }
            | Self::SpendTick { seq, .. }
            | Self::FuseTripped { seq, .. }
            | Self::CapBumped { seq, .. }
            | Self::EgressEvent { seq, .. }
            | Self::GateEvent { seq, .. }
            | Self::PolicyOverride { seq, .. }
            | Self::OutputChunk { seq, .. }
            | Self::CheckpointSaved { seq, .. }
            | Self::ProofCardReady { seq, .. }
            | Self::RaceScored { seq, .. } => *seq,
        }
    }

    /// Event timestamp in milliseconds since Unix epoch.
    pub fn timestamp_ms(&self) -> u64 {
        match self {
            Self::StateChanged { timestamp_ms, .. }
            | Self::SpendTick { timestamp_ms, .. }
            | Self::FuseTripped { timestamp_ms, .. }
            | Self::CapBumped { timestamp_ms, .. }
            | Self::EgressEvent { timestamp_ms, .. }
            | Self::GateEvent { timestamp_ms, .. }
            | Self::PolicyOverride { timestamp_ms, .. }
            | Self::OutputChunk { timestamp_ms, .. }
            | Self::CheckpointSaved { timestamp_ms, .. }
            | Self::ProofCardReady { timestamp_ms, .. }
            | Self::RaceScored { timestamp_ms, .. } => *timestamp_ms,
        }
    }

    /// Short event kind name stored alongside JSON payloads in `recode-store`.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::StateChanged { .. } => "state_changed",
            Self::SpendTick { .. } => "spend_tick",
            Self::FuseTripped { .. } => "fuse_tripped",
            Self::CapBumped { .. } => "cap_bump",
            Self::EgressEvent { .. } => "egress_event",
            Self::GateEvent { .. } => "gate_event",
            Self::PolicyOverride { .. } => "policy_override",
            Self::OutputChunk { .. } => "output_chunk",
            Self::CheckpointSaved { .. } => "checkpoint_saved",
            Self::ProofCardReady { .. } => "proof_card_ready",
            Self::RaceScored { .. } => "race_scored",
        }
    }
}

/// Derive a deterministic, clean, zero-LLM sidebar title from a task prompt.
pub fn deterministic_run_title(prompt: &str) -> String {
    let first = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let cleaned: String = first
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "Walk Away Run".to_string();
    }
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(60).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Derive a deterministic Git branch name (`recode/<slug>-<suffix>`) from the task prompt and id
/// without calling any LLM.
pub fn deterministic_branch_name(prompt: &str, suffix: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in prompt.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            slug.push(lower);
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 32 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "task" } else { slug };
    let clean_suffix: String = suffix
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(10)
        .collect::<String>()
        .to_ascii_lowercase();
    let clean_suffix = if clean_suffix.is_empty() {
        "run".to_string()
    } else {
        clean_suffix
    };
    format!("recode/{slug}-{clean_suffix}")
}

/// Format micro-dollars into a USD string with exact cent precision (e.g. `$1.84`).
pub fn format_micro_usd(micro_usd: u64) -> String {
    let cents_total = micro_usd / 10_000;
    let dollars = cents_total / 100;
    let cents = cents_total % 100;
    format!("${dollars}.{cents:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_matching_enforces_exact_dot_boundaries() {
        let allow = vec![
            "crates.io".to_string(),
            "*.githubusercontent.com".to_string(),
            "docs.rs.".to_string(),
        ];
        assert!(host_matches_allowlist(&allow, "crates.io"));
        assert!(host_matches_allowlist(&allow, "static.crates.io"));
        assert!(host_matches_allowlist(&allow, "raw.githubusercontent.com"));
        assert!(host_matches_allowlist(&allow, "DOCS.RS"));
        assert!(!host_matches_allowlist(&allow, "evilcrates.io"));
        assert!(!host_matches_allowlist(&allow, "crates.io.attacker.test"));
        assert!(!host_matches_allowlist(&[], "crates.io"));
    }

    #[test]
    fn deterministic_naming_never_returns_empty_or_invalid_branch() {
        assert_eq!(
            deterministic_branch_name("Fix OAuth refresh race in auth.rs!", "WA_01ab"),
            "recode/fix-oauth-refresh-race-in-auth-r-wa01ab"
        );
        assert_eq!(deterministic_branch_name("   ", ""), "recode/task-run");
        assert_eq!(
            deterministic_run_title("\n  Add spend fuse HUD \nsecond line"),
            "Add spend fuse HUD"
        );
    }

    #[test]
    fn run_events_round_trip_through_json() {
        let fuse = SpendFuseState {
            spent_micro_usd: Some(1_840_000),
            cap_micro_usd: 5_000_000,
            in_flight_estimate_micro_usd: 50_000,
            remaining_micro_usd: Some(3_110_000),
            burn_rate_micro_usd_per_min: Some(420_000),
            tripped: false,
            trip_reason: None,
            last_tool_call: Some("edit_file".to_string()),
            spend_ticks_micro_usd: vec![500_000, 1_200_000, 1_840_000],
        };
        let event = RunEvent::SpendTick {
            run_id: "wa-1234".into(),
            seq: 7,
            timestamp_ms: 1_700_000_000_000,
            fuse,
        };
        let raw = serde_json::to_string(&event).unwrap();
        let parsed: RunEvent = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, event);
        assert_eq!(parsed.kind(), "spend_tick");
        assert_eq!(parsed.seq(), 7);
        assert_eq!(format_micro_usd(1_840_000), "$1.84");
        assert_eq!(format_micro_usd(100_000), "$0.10");
    }
}
