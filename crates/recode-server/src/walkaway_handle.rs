//! Live run handle, wire views, bounded ring buffer state, and `recode-store` hydration
//! for Walk Away runs.

use super::check::Checked;
use super::egress_proxy::EgressProxyHandle;
use super::exec::FixtureConfig;
use recode_core::walkaway::{
    EgressAuditEntry, EgressProfile, ProofCardPayload, RaceComparisonPayload, RunCheckpoint,
    RunEvent, SpendFuseState, WALKAWAY_CONTRACT, WalkAwayRunState, normalize_host_pattern,
};
use recode_gate::Approvals;
use recode_kernel::budget::{Budget, BudgetCheckpoint, FuseStatus, FuseTripReason, Limits};
use recode_store::StoredWalkAwayRun;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// Bounded per-run in-memory transcript line cap (P4 bounded ring buffer).
pub const MAX_RING_LINES: usize = 2_000;
/// Bounded per-run in-memory transcript byte cap (256 KiB).
pub const MAX_RING_BYTES: usize = 256 * 1024;
/// Bounded per-run in-memory audit log cap (full history stays append-only in `recode-store`).
pub const MAX_AUDIT_ENTRIES: usize = 2_000;
pub(crate) const MAX_SPEND_TICKS: usize = 48;

/// One timestamped output line stored in a run's bounded ring buffer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TranscriptLine {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub stream: String,
    pub text: String,
}

/// Specification of one arm in a 2-model Climb Race Mode launch.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RaceArmSpec {
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub fixture: Option<FixtureConfig>,
}

/// Request payload for `POST /api/walkaway/launch`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct LaunchWalkAwayRequest {
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub tasks: Vec<String>,
    #[serde(default)]
    pub spend_cap_micro_usd: Option<u64>,
    #[serde(default)]
    pub spend_cap_usd: Option<f64>,
    #[serde(default)]
    pub egress_profile: Option<String>,
    #[serde(default)]
    pub custom_allowlist: Vec<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub race_mode: bool,
    #[serde(default)]
    pub race_arms: Vec<RaceArmSpec>,
    #[serde(default)]
    pub fixture: Option<FixtureConfig>,
    #[serde(default)]
    pub test_upstreams: HashMap<String, String>,
    #[serde(default)]
    pub project_root: Option<String>,
}

/// Summary view of a Walk Away run returned by API endpoints.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WalkAwayRunView {
    pub contract: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub race_id: Option<String>,
    pub title: String,
    pub prompt: String,
    pub provider: String,
    pub model: String,
    pub branch: String,
    pub worktree_path: String,
    pub state: WalkAwayRunState,
    pub fuse: SpendFuseState,
    pub egress_profile: EgressProfile,
    pub egress_allowlist: Vec<String>,
    pub egress_allowed: u64,
    pub egress_blocked: u64,
    pub gate_blocked: u64,
    pub proxy_alive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool_call: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<RunCheckpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof_card: Option<ProofCardPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub race: Option<RaceComparisonPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub transcript_lines: usize,
    pub audit_count: usize,
}

/// Detailed run payload including bounded transcript ring buffer and audit stream.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WalkAwayRunDetail {
    pub run: WalkAwayRunView,
    pub transcript: Vec<TranscriptLine>,
    pub audit: Vec<EgressAuditEntry>,
}

/// Outcome returned by `walkaway_exec::execute_run`.
pub enum RunExecutionOutcome {
    Completed {
        tests_passed: u32,
        tests_failed: u32,
        tests_status: String,
        climb_score_override: Option<f64>,
        checked: Checked,
    },
    FuseBlown {
        fuse: Box<SpendFuseState>,
        checkpoint: Box<RunCheckpoint>,
        reason: String,
    },
    Failed(String),
    Cancelled,
}

pub(crate) struct RunMutableState {
    pub(crate) state: WalkAwayRunState,
    pub(crate) last_tool_call: Option<String>,
    pub(crate) spend_ticks: VecDeque<u64>,
    pub(crate) transcript: VecDeque<TranscriptLine>,
    pub(crate) transcript_bytes: usize,
    pub(crate) audit: VecDeque<EgressAuditEntry>,
    pub(crate) egress_allowed: u64,
    pub(crate) egress_blocked: u64,
    pub(crate) gate_blocked: u64,
    pub(crate) egress_allowlist: Vec<String>,
    pub(crate) checkpoint: Option<RunCheckpoint>,
    pub(crate) proof_card: Option<ProofCardPayload>,
    pub(crate) cached_png: Option<Vec<u8>>,
    pub(crate) race: Option<RaceComparisonPayload>,
    pub(crate) tests_passed: u32,
    pub(crate) tests_failed: u32,
    pub(crate) tests_status: String,
    pub(crate) climb_score: Option<f64>,
    pub(crate) checked: Checked,
    /// How long the agent worked, without the tests after it.
    pub(crate) worked_ms: Option<u64>,
    /// Whether the run has ended, for its race. Set before `state`, which changes only once the
    /// ending is saved.
    pub(crate) settled: bool,
    pub(crate) error_message: Option<String>,
    pub(crate) updated_ms: u64,
    pub(crate) proxy: Option<EgressProxyHandle>,
    pub(crate) fixture: Option<FixtureConfig>,
    pub(crate) test_upstreams: HashMap<String, SocketAddr>,
}

/// Shared live handle for a single Walk Away run.
pub struct WalkAwayRunHandle {
    pub id: String,
    pub batch_id: Option<String>,
    pub race_id: Option<String>,
    pub project_root: PathBuf,
    pub title: String,
    pub prompt: String,
    pub provider: String,
    pub model: String,
    pub branch: String,
    pub worktree_path: PathBuf,
    pub base_commit: Option<String>,
    pub egress_profile: EgressProfile,
    pub created_ms: u64,
    pub budget: Mutex<Budget>,
    pub gate_approvals: Mutex<Approvals>,
    pub(crate) seq: AtomicU64,
    pub(crate) cancelled: AtomicBool,
    pub(crate) inner: Mutex<RunMutableState>,
}

impl WalkAwayRunHandle {
    pub(crate) fn lock_inner(&self) -> MutexGuard<'_, RunMutableState> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn completed_requests(&self) -> u32 {
        let guard = self
            .budget
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.usage().completed_requests
    }

    pub fn record_last_tool_call(&self, tool: &str) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        inner.last_tool_call = Some(tool.to_string());
        inner.updated_ms = now_ms();
    }

    pub fn record_spend_tick(&self) -> SpendFuseState {
        let (status, usage, ceiling) = {
            let guard = self
                .budget
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            (
                guard.fuse_status(),
                guard.usage(),
                guard.limits().spend_ceiling().unwrap_or(0),
            )
        };
        let now = now_ms();
        let (last_tool_call, ticks) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(spent) = usage.spent_micro_usd {
                if inner.spend_ticks.len() >= MAX_SPEND_TICKS {
                    inner.spend_ticks.pop_front();
                }
                inner.spend_ticks.push_back(spent);
                inner.updated_ms = now;
            }
            (
                inner.last_tool_call.clone(),
                inner.spend_ticks.iter().copied().collect::<Vec<_>>(),
            )
        };
        self.build_fuse_state(status, usage, ceiling, last_tool_call, ticks, None, now)
    }

    /// Derive `SpendFuseState` authoritatively from `recode-kernel::budget::Budget`.
    pub fn snapshot_fuse(&self, explicit_reason: Option<&str>) -> SpendFuseState {
        let (status, usage, ceiling) = {
            let guard = self
                .budget
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            (
                guard.fuse_status(),
                guard.usage(),
                guard.limits().spend_ceiling().unwrap_or(0),
            )
        };
        let (last_tool_call, ticks) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            (
                inner.last_tool_call.clone(),
                inner.spend_ticks.iter().copied().collect::<Vec<_>>(),
            )
        };
        self.build_fuse_state(
            status,
            usage,
            ceiling,
            last_tool_call,
            ticks,
            explicit_reason,
            now_ms(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_fuse_state(
        &self,
        status: FuseStatus,
        usage: recode_kernel::budget::Usage,
        ceiling: u64,
        last_tool_call: Option<String>,
        ticks: Vec<u64>,
        explicit_reason: Option<&str>,
        now: u64,
    ) -> SpendFuseState {
        let elapsed_ms = now.saturating_sub(self.created_ms).max(1_000);
        let burn_rate = usage.spent_micro_usd.map(|spent| {
            let per_min = (u128::from(spent) * 60_000) / u128::from(elapsed_ms);
            u64::try_from(per_min).unwrap_or(u64::MAX)
        });
        match status {
            FuseStatus::Armed {
                spent_micro_usd,
                ceiling_micro_usd,
                in_flight_estimate_micro_usd,
                remaining_micro_usd,
            } => SpendFuseState {
                spent_micro_usd: Some(spent_micro_usd),
                cap_micro_usd: ceiling_micro_usd,
                in_flight_estimate_micro_usd,
                remaining_micro_usd: Some(remaining_micro_usd),
                burn_rate_micro_usd_per_min: burn_rate,
                tripped: explicit_reason.is_some(),
                trip_reason: explicit_reason.map(str::to_string),
                last_tool_call,
                spend_ticks_micro_usd: ticks,
            },
            FuseStatus::Tripped {
                reason,
                spent_micro_usd,
                ceiling_micro_usd,
                in_flight_estimate_micro_usd,
            } => {
                let reason_str =
                    explicit_reason
                        .map(str::to_string)
                        .unwrap_or_else(|| match reason {
                            FuseTripReason::CeilingReached => "spend_limit".to_string(),
                            FuseTripReason::SpendUnknown => "spend_unknown".to_string(),
                        });
                SpendFuseState {
                    spent_micro_usd,
                    cap_micro_usd: ceiling_micro_usd,
                    in_flight_estimate_micro_usd,
                    remaining_micro_usd: spent_micro_usd
                        .map(|s| ceiling_micro_usd.saturating_sub(s)),
                    burn_rate_micro_usd_per_min: burn_rate,
                    tripped: true,
                    trip_reason: Some(reason_str),
                    last_tool_call,
                    spend_ticks_micro_usd: ticks,
                }
            }
            FuseStatus::Uncapped => SpendFuseState {
                spent_micro_usd: usage.spent_micro_usd,
                cap_micro_usd: ceiling,
                in_flight_estimate_micro_usd: usage.in_flight_estimate_micro_usd,
                remaining_micro_usd: None,
                burn_rate_micro_usd_per_min: burn_rate,
                tripped: explicit_reason.is_some(),
                trip_reason: explicit_reason.map(str::to_string),
                last_tool_call,
                spend_ticks_micro_usd: ticks,
            },
        }
    }

    /// Build a deterministic `RunCheckpoint` from settled kernel budget state.
    pub fn build_checkpoint(&self) -> RunCheckpoint {
        let (spent, cap, completed, failed, req_out) = {
            let guard = self
                .budget
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let usage = guard.usage();
            let cp = guard.checkpoint().ok();
            let spent = cp
                .and_then(|c| c.spent_micro_usd)
                .or(usage.spent_micro_usd)
                .unwrap_or(0);
            let cap = guard.limits().spend_ceiling().unwrap_or(0);
            (
                spent,
                cap,
                usage.completed_requests,
                usage.failed_requests,
                usage.requested_output_tokens,
            )
        };
        let (last_tool_call, transcript_len) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            (inner.last_tool_call.clone(), inner.transcript.len())
        };
        RunCheckpoint {
            run_id: self.id.clone(),
            take_id: None,
            worktree_path: self.worktree_path.to_string_lossy().to_string(),
            branch: self.branch.clone(),
            base_commit: self.base_commit.clone(),
            spent_micro_usd: spent,
            cap_micro_usd: cap,
            completed_requests: completed,
            failed_requests: failed,
            requested_output_tokens: req_out,
            last_tool_call,
            transcript_len,
            saved_ms: now_ms(),
        }
    }

    pub fn view(&self) -> WalkAwayRunView {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let state = inner.state;
        let trip_reason = (state == WalkAwayRunState::FuseBlown).then_some("spend_limit");
        let proxy_alive = inner
            .proxy
            .as_ref()
            .is_some_and(EgressProxyHandle::is_alive);
        let egress_allowlist = inner
            .proxy
            .as_ref()
            .map(EgressProxyHandle::active_allowlist)
            .unwrap_or_else(|| inner.egress_allowlist.clone());
        let (
            egress_allowed,
            egress_blocked,
            gate_blocked,
            last_tool_call,
            checkpoint,
            proof_card,
            race,
            error_message,
            updated_ms,
            transcript_lines,
            audit_count,
        ) = (
            inner.egress_allowed,
            inner.egress_blocked,
            inner.gate_blocked,
            inner.last_tool_call.clone(),
            inner.checkpoint.clone(),
            inner.proof_card.clone(),
            inner.race.clone(),
            inner.error_message.clone(),
            inner.updated_ms,
            inner.transcript.len(),
            inner.audit.len(),
        );
        drop(inner);

        let fuse = self.snapshot_fuse(trip_reason);
        WalkAwayRunView {
            contract: WALKAWAY_CONTRACT.to_string(),
            id: self.id.clone(),
            batch_id: self.batch_id.clone(),
            race_id: self.race_id.clone(),
            title: self.title.clone(),
            prompt: self.prompt.clone(),
            provider: self.provider.clone(),
            model: self.model.clone(),
            branch: self.branch.clone(),
            worktree_path: self.worktree_path.to_string_lossy().to_string(),
            state,
            fuse,
            egress_profile: self.egress_profile,
            egress_allowlist,
            egress_allowed,
            egress_blocked,
            gate_blocked,
            proxy_alive,
            last_tool_call,
            checkpoint,
            proof_card,
            race,
            error_message,
            created_ms: self.created_ms,
            updated_ms,
            transcript_lines,
            audit_count,
        }
    }

    pub fn detail(&self) -> WalkAwayRunDetail {
        let run = self.view();
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        WalkAwayRunDetail {
            run,
            transcript: inner.transcript.iter().cloned().collect(),
            audit: inner.audit.iter().cloned().collect(),
        }
    }

    pub fn to_stored(&self, archived: bool) -> StoredWalkAwayRun {
        let view = self.view();
        StoredWalkAwayRun {
            id: view.id,
            batch_id: view.batch_id,
            race_id: view.race_id,
            take_id: None,
            project_root: self.project_root.to_string_lossy().to_string(),
            title: view.title,
            prompt: view.prompt,
            provider: view.provider,
            model: view.model,
            branch: view.branch,
            worktree_path: view.worktree_path,
            base_commit: self.base_commit.clone(),
            isolated_worktree: true,
            state: view.state,
            spend_cap_micro_usd: view.fuse.cap_micro_usd,
            spent_micro_usd: view.fuse.spent_micro_usd,
            in_flight_estimate_micro_usd: view.fuse.in_flight_estimate_micro_usd,
            egress_profile: view.egress_profile,
            egress_allowlist: view.egress_allowlist,
            egress_allowed: view.egress_allowed,
            egress_blocked: view.egress_blocked,
            gate_blocked: view.gate_blocked,
            last_tool_call: view.last_tool_call,
            checkpoint: view.checkpoint,
            proof_card: view.proof_card,
            race: view.race,
            error_message: view.error_message,
            archived,
            created_ms: view.created_ms,
            updated_ms: view.updated_ms,
        }
    }
}

pub(crate) fn hydrate_handle_from_stored(
    run: StoredWalkAwayRun,
    events: &[recode_store::StoredWalkAwayEvent],
) -> WalkAwayRunHandle {
    let cap = run.spend_cap_micro_usd.max(1);
    let limits = Limits::new(10_000, 16_384)
        .and_then(|l| l.with_spend_ceiling(Some(cap)))
        .unwrap_or_else(|_| fallback_limits());
    let restored = if let Some(cp) = run.checkpoint.as_ref() {
        Budget::restore_checkpoint(BudgetCheckpoint {
            limits,
            completed: cp.completed_requests,
            failed: cp.failed_requests,
            requested_output: cp.requested_output_tokens,
            reserved_micro_usd: 0,
            spent_micro_usd: Some(cp.spent_micro_usd),
        })
        .unwrap_or_else(|_| Budget::new(limits))
    } else {
        Budget::restore_checkpoint(BudgetCheckpoint {
            limits,
            completed: 0,
            failed: 0,
            requested_output: 0,
            reserved_micro_usd: 0,
            spent_micro_usd: run.spent_micro_usd,
        })
        .unwrap_or_else(|_| Budget::new(limits))
    };

    let mut audit = VecDeque::new();
    let mut spend_ticks = VecDeque::new();
    let mut max_seq = 0u64;
    for ev in events {
        max_seq = max_seq.max(ev.seq);
        match &ev.event {
            RunEvent::EgressEvent { entry, .. } | RunEvent::GateEvent { entry, .. } => {
                if audit.len() >= MAX_AUDIT_ENTRIES {
                    audit.pop_front();
                }
                audit.push_back(entry.clone());
            }
            RunEvent::SpendTick { fuse, .. } => {
                if let Some(s) = fuse.spent_micro_usd {
                    if spend_ticks.len() >= MAX_SPEND_TICKS {
                        spend_ticks.pop_front();
                    }
                    spend_ticks.push_back(s);
                }
            }
            _ => {}
        }
    }
    if spend_ticks.is_empty()
        && let Some(s) = run.spent_micro_usd
    {
        spend_ticks.push_back(s);
    }

    // What a race found out about this run is in the comparison saved with it.
    let scored = run.race.as_ref().and_then(|race| {
        let mut arms = race.arms.iter();
        arms.find(|arm| arm.run_id == run.id).cloned()
    });

    WalkAwayRunHandle {
        id: run.id,
        batch_id: run.batch_id,
        race_id: run.race_id,
        project_root: PathBuf::from(run.project_root),
        title: run.title,
        prompt: run.prompt,
        provider: run.provider,
        model: run.model,
        branch: run.branch,
        worktree_path: PathBuf::from(run.worktree_path),
        base_commit: run.base_commit,
        egress_profile: run.egress_profile,
        created_ms: run.created_ms,
        budget: Mutex::new(restored),
        gate_approvals: Mutex::new(Approvals::default()),
        seq: AtomicU64::new(max_seq),
        cancelled: AtomicBool::new(false),
        inner: Mutex::new(RunMutableState {
            state: run.state,
            last_tool_call: run.last_tool_call,
            spend_ticks,
            transcript: VecDeque::new(),
            transcript_bytes: 0,
            audit,
            egress_allowed: run.egress_allowed,
            egress_blocked: run.egress_blocked,
            gate_blocked: run.gate_blocked,
            egress_allowlist: run.egress_allowlist,
            checkpoint: run.checkpoint,
            proof_card: run.proof_card,
            cached_png: None,
            race: run.race,
            tests_passed: scored.as_ref().map_or(0, |arm| arm.tests_passed),
            tests_failed: scored.as_ref().map_or(0, |arm| arm.tests_failed),
            tests_status: "restored".to_string(),
            climb_score: scored.as_ref().and_then(|arm| arm.climb_score),
            worked_ms: scored.as_ref().map(|arm| arm.duration_ms),
            checked: scored.map_or_else(Checked::default, |arm| Checked {
                check: arm.check,
                command: arm.check_command,
                note: arm.check_note,
                ..Checked::default()
            }),
            // Nothing runs after a restart until a person resumes it.
            settled: true,
            error_message: run.error_message,
            updated_ms: run.updated_ms,
            proxy: None,
            fixture: None,
            test_upstreams: HashMap::new(),
        }),
    }
}

pub(crate) fn fallback_limits() -> Limits {
    const FALLBACK: Limits = match Limits::new(10_000, 16_384) {
        Ok(l) => l,
        Err(_) => panic!("valid constant limits"),
    };
    FALLBACK
}

pub(crate) fn build_effective_allowlist(profile: EgressProfile, custom: &[String]) -> Vec<String> {
    let mut out = profile.default_allowlist();
    if !matches!(profile, EgressProfile::Offline) {
        for raw in custom {
            if let Some(norm) = normalize_host_pattern(raw)
                && !out.contains(&norm)
            {
                out.push(norm);
            }
        }
    }
    out
}

pub(crate) fn new_id(prefix: &str) -> String {
    let mut bytes = [0u8; 6];
    let _ = getrandom::fill(&mut bytes);
    format!("{prefix}-{}", hex::encode(bytes))
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
