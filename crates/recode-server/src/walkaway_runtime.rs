//! Persistent Walk Away manager lifecycle: store hydration, queries, batch/race launch,
//! and execution completion state transitions.

use super::egress_proxy::EgressProxyHandle;
use super::exec::{FixtureConfig, compute_climb_score, execute_run};
use super::git::{WorktreeDiffSummary, collect_worktree_diff, provision_worktree, prune_worktree};
use super::handle::{
    LaunchWalkAwayRequest, RaceArmSpec, RunExecutionOutcome, RunMutableState, WalkAwayRunDetail,
    WalkAwayRunHandle, WalkAwayRunView, build_effective_allowlist, hydrate_handle_from_stored,
    new_id, now_ms,
};
use super::provider_detect::{ProviderDetectionReport, detect_local_providers};
use recode_core::walkaway::{
    EgressAuditEntry, EgressProfile, PolicyVerdict, ProofCardPayload, RunEvent, WalkAwayRunState,
    deterministic_branch_name, deterministic_run_title,
};
use recode_gate::Approvals;
use recode_kernel::budget::{Budget, Limits};
use recode_press::proof_card::render_proof_card_html;
use recode_press::proof_png::render_proof_card_png;
use recode_store::Store;
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::broadcast;

/// Central manager for Walk Away runs, persistent `recode-store` state, `Press`, and live SSE bus.
pub struct WalkAwayManager {
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) store: Mutex<Option<Store>>,
    pub(crate) runs: RwLock<HashMap<String, Arc<WalkAwayRunHandle>>>,
    pub(crate) events_tx: broadcast::Sender<RunEvent>,
    detection_cache: Mutex<Option<ProviderDetectionReport>>,
}

impl Default for WalkAwayManager {
    fn default() -> Self {
        let data_dir = recode_core::paths::Dirs::from_env().ok().map(|d| d.data);
        Self::open(data_dir)
    }
}

impl WalkAwayManager {
    /// Open a Walk Away manager backed by `<data_dir>/walkaway.db` and hydrate persisted runs.
    pub fn open(data_dir: Option<PathBuf>) -> Self {
        let (events_tx, _) = broadcast::channel(4_096);
        let store = data_dir.as_deref().and_then(|dir| {
            let _ = std::fs::create_dir_all(dir);
            Store::open(dir.join("walkaway.db")).ok()
        });

        let mgr = Self {
            data_dir,
            store: Mutex::new(store),
            runs: RwLock::new(HashMap::new()),
            events_tx,
            detection_cache: Mutex::new(None),
        };
        mgr.hydrate_from_store();
        mgr
    }

    /// Subscribe to the live `RunEvent` broadcast stream.
    pub fn subscribe(&self) -> broadcast::Receiver<RunEvent> {
        self.events_tx.subscribe()
    }

    /// Detect local `claude` / `codex` / `opencode` CLIs & auth (cached unless `refresh` is true).
    pub fn detect_providers(&self, refresh: bool) -> ProviderDetectionReport {
        if !refresh {
            let guard = self
                .detection_cache
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(cached) = guard.as_ref() {
                return cached.clone();
            }
        }
        let fresh = detect_local_providers();
        let mut guard = self
            .detection_cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        *guard = Some(fresh.clone());
        fresh
    }

    /// Restore persisted runs, checkpoints, audit history, and kernel budgets after relaunch.
    fn hydrate_from_store(&self) {
        let stored_runs = {
            let guard = self
                .store
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let Some(store) = guard.as_ref() else {
                return;
            };
            store
                .list_walkaway_runs(None, false, 200)
                .unwrap_or_default()
        };

        let mut hydrated = HashMap::new();
        for run in stored_runs {
            let events = {
                let guard = self
                    .store
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                guard
                    .as_ref()
                    .and_then(|s| s.list_walkaway_events(&run.id, 0, 1000).ok())
                    .unwrap_or_default()
            };
            let handle = hydrate_handle_from_stored(run, &events);
            hydrated.insert(handle.id.clone(), Arc::new(handle));
        }

        let mut map = self
            .runs
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        *map = hydrated;
    }

    /// List all active/recent Walk Away runs (most recently updated first).
    pub fn list_runs(&self) -> Vec<WalkAwayRunView> {
        let guard = self
            .runs
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut list: Vec<WalkAwayRunView> = guard.values().map(|h| h.view()).collect();
        list.sort_by(|a, b| {
            b.updated_ms
                .cmp(&a.updated_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        list
    }

    pub fn get_run(&self, run_id: &str) -> Option<WalkAwayRunDetail> {
        let handle = self.find_handle(run_id)?;
        Some(handle.detail())
    }

    pub fn get_audit(
        &self,
        run_id: &str,
        verdict_filter: Option<&str>,
    ) -> Option<Vec<EgressAuditEntry>> {
        let handle = self.find_handle(run_id)?;
        let inner = handle
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let filter = verdict_filter.map(|s| s.trim().to_ascii_uppercase());
        let out = inner
            .audit
            .iter()
            .filter(|e| match filter.as_deref() {
                None | Some("") | Some("ALL") => true,
                Some("ALLOWED") => e.verdict == PolicyVerdict::Allowed,
                Some("BLOCKED") => e.verdict == PolicyVerdict::Blocked,
                Some("GATED") => e.verdict == PolicyVerdict::Gated,
                _ => true,
            })
            .cloned()
            .collect();
        Some(out)
    }

    pub fn get_diff(&self, run_id: &str) -> Result<WorktreeDiffSummary, String> {
        let handle = self
            .find_handle(run_id)
            .ok_or_else(|| format!("unknown run `{run_id}`"))?;
        Ok(collect_worktree_diff(
            &handle.worktree_path,
            handle.base_commit.as_deref(),
        ))
    }

    pub fn get_proof_card(&self, run_id: &str) -> Option<ProofCardPayload> {
        let handle = self.find_handle(run_id)?;
        let inner = handle
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        inner.proof_card.clone()
    }

    pub fn render_proof_png(&self, run_id: &str) -> Result<Vec<u8>, String> {
        let card = self
            .get_proof_card(run_id)
            .ok_or_else(|| format!("proof card not ready for `{run_id}`"))?;
        Ok(render_proof_card_png(&card))
    }

    pub fn render_proof_html(&self, run_id: &str) -> Result<String, String> {
        let card = self
            .get_proof_card(run_id)
            .ok_or_else(|| format!("proof card not ready for `{run_id}`"))?;
        Ok(render_proof_card_html(&card))
    }

    /// Launch a single task, multi-task batch, or 2-model Climb Race Mode across isolated worktrees.
    pub async fn launch(
        self: &Arc<Self>,
        default_project_root: &Path,
        req: LaunchWalkAwayRequest,
    ) -> Result<Vec<WalkAwayRunView>, String> {
        let project_root = req
            .project_root
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| default_project_root.to_path_buf());

        let cap_micro_usd = req
            .spend_cap_micro_usd
            .or_else(|| {
                req.spend_cap_usd
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| (v * 1_000_000.0).round() as u64)
            })
            .unwrap_or(5_000_000);
        if cap_micro_usd == 0 {
            return Err("hard spend cap must be strictly greater than $0.00".to_string());
        }

        let profile = req
            .egress_profile
            .as_deref()
            .and_then(EgressProfile::parse)
            .unwrap_or(EgressProfile::Offline);

        let mut tasks: Vec<String> = req
            .tasks
            .iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        if tasks.is_empty() && !req.prompt.trim().is_empty() {
            tasks.push(req.prompt.trim().to_string());
        }
        if tasks.is_empty() {
            return Err("provide at least one task prompt to launch".to_string());
        }

        let detected = self.detect_providers(false);
        let default_provider = req
            .provider
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| detected.recommended_provider.clone());
        let default_model = req
            .model
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| detected.recommended_model.clone());

        let parsed_upstreams: HashMap<String, SocketAddr> = req
            .test_upstreams
            .iter()
            .filter_map(|(host, addr_str)| {
                Some((host.clone(), addr_str.parse::<SocketAddr>().ok()?))
            })
            .collect();

        let batch_id = (tasks.len() > 1).then(|| new_id("batch"));
        let mut launched = Vec::new();

        for task_prompt in tasks {
            if req.race_mode {
                let race_id = new_id("race");
                let arms = if req.race_arms.len() >= 2 {
                    req.race_arms[..2].to_vec()
                } else {
                    vec![
                        RaceArmSpec {
                            provider: default_provider.clone(),
                            model: default_model.clone(),
                            fixture: req.fixture.clone(),
                        },
                        RaceArmSpec {
                            provider: if default_provider == "claude" {
                                "codex".to_string()
                            } else {
                                "claude".to_string()
                            },
                            model: if default_provider == "claude" {
                                "gpt-5.2-codex".to_string()
                            } else {
                                "claude-sonnet-4-5".to_string()
                            },
                            fixture: req.fixture.clone(),
                        },
                    ]
                };
                for arm in arms {
                    let view = self
                        .spawn_single_run(
                            &project_root,
                            task_prompt.clone(),
                            arm.provider,
                            arm.model,
                            cap_micro_usd,
                            profile,
                            req.custom_allowlist.clone(),
                            batch_id.clone(),
                            Some(race_id.clone()),
                            arm.fixture,
                            parsed_upstreams.clone(),
                        )
                        .await?;
                    launched.push(view);
                }
            } else {
                let view = self
                    .spawn_single_run(
                        &project_root,
                        task_prompt,
                        default_provider.clone(),
                        default_model.clone(),
                        cap_micro_usd,
                        profile,
                        req.custom_allowlist.clone(),
                        batch_id.clone(),
                        None,
                        req.fixture.clone(),
                        parsed_upstreams.clone(),
                    )
                    .await?;
                launched.push(view);
            }
        }
        Ok(launched)
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_single_run(
        self: &Arc<Self>,
        project_root: &Path,
        prompt: String,
        provider: String,
        model: String,
        cap_micro_usd: u64,
        profile: EgressProfile,
        custom_allowlist: Vec<String>,
        batch_id: Option<String>,
        race_id: Option<String>,
        fixture: Option<FixtureConfig>,
        test_upstreams: HashMap<String, SocketAddr>,
    ) -> Result<WalkAwayRunView, String> {
        let run_id = new_id("wa");
        let title = deterministic_run_title(&prompt);
        let branch_hint = deterministic_branch_name(&prompt, &run_id);

        let limits = Limits::new(10_000, 16_384)
            .and_then(|l| l.with_spend_ceiling(Some(cap_micro_usd)))
            .map_err(|_| "recode-kernel refused invalid spend cap limits".to_string())?;
        let budget = Budget::new(limits);
        let provisioned = provision_worktree(project_root, &branch_hint, &run_id)?;
        let now = now_ms();
        let initial_allowlist = build_effective_allowlist(profile, &custom_allowlist);

        let handle = Arc::new(WalkAwayRunHandle {
            id: run_id.clone(),
            batch_id,
            race_id,
            project_root: project_root.to_path_buf(),
            title,
            prompt,
            provider,
            model,
            branch: provisioned.branch.clone(),
            worktree_path: provisioned.worktree_path.clone(),
            base_commit: provisioned.base_commit.clone(),
            egress_profile: profile,
            created_ms: now,
            budget: Mutex::new(budget),
            gate_approvals: Mutex::new(Approvals::default()),
            seq: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
            inner: Mutex::new(RunMutableState {
                state: WalkAwayRunState::Running,
                last_tool_call: None,
                spend_ticks: VecDeque::from([0]),
                transcript: VecDeque::new(),
                transcript_bytes: 0,
                audit: VecDeque::new(),
                egress_allowed: 0,
                egress_blocked: 0,
                gate_blocked: 0,
                egress_allowlist: initial_allowlist,
                checkpoint: None,
                proof_card: None,
                race: None,
                tests_passed: 0,
                tests_failed: 0,
                tests_status: "pending".to_string(),
                climb_score: None,
                error_message: None,
                updated_ms: now,
                proxy: None,
                fixture: fixture.clone(),
                test_upstreams: test_upstreams.clone(),
            }),
        });

        let proxy = match self
            .start_proxy_for_handle(&handle, &custom_allowlist, &[], &test_upstreams)
            .await
        {
            Ok(p) => p,
            Err(err) => {
                let _ = prune_worktree(
                    project_root,
                    &provisioned.worktree_path,
                    &provisioned.branch,
                    true,
                );
                return Err(format!(
                    "fail-closed: could not start orbd egress proxy: {err}"
                ));
            }
        };

        {
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            inner.proxy = Some(proxy.clone());
        }
        {
            let mut runs = self
                .runs
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            runs.insert(run_id.clone(), handle.clone());
        }

        self.persist_run(&handle, false);
        self.record_and_emit(RunEvent::StateChanged {
            run_id,
            seq: handle.next_seq(),
            timestamp_ms: now,
            from: None,
            to: WalkAwayRunState::Running,
            reason: None,
        });

        let view = handle.view();
        self.spawn_execution_task(handle, proxy, fixture);
        Ok(view)
    }

    pub(crate) async fn start_proxy_for_handle(
        self: &Arc<Self>,
        handle: &Arc<WalkAwayRunHandle>,
        custom_allowlist: &[String],
        initial_overrides: &[String],
        test_upstreams: &HashMap<String, SocketAddr>,
    ) -> Result<EgressProxyHandle, std::io::Error> {
        let mgr_weak = Arc::downgrade(self);
        let run_weak = Arc::downgrade(handle);
        let hook = Arc::new(move |entry: EgressAuditEntry, allowed: u64, blocked: u64| {
            if let (Some(mgr), Some(run)) = (mgr_weak.upgrade(), run_weak.upgrade()) {
                mgr.on_egress_audit(&run, entry, allowed, blocked);
            }
        });
        let proxy = EgressProxyHandle::start(
            handle.id.clone(),
            handle.egress_profile,
            custom_allowlist,
            initial_overrides,
            hook,
        )
        .await?;
        for (host, sock) in test_upstreams {
            proxy.register_test_upstream(host, *sock);
        }
        Ok(proxy)
    }

    pub(crate) fn spawn_execution_task(
        self: &Arc<Self>,
        handle: Arc<WalkAwayRunHandle>,
        proxy: EgressProxyHandle,
        fixture: Option<FixtureConfig>,
    ) {
        let mgr = self.clone();
        tokio::spawn(async move {
            let outcome = execute_run(mgr.clone(), handle.clone(), proxy, fixture).await;
            mgr.finish_execution(&handle, outcome);
        });
    }

    fn finish_execution(
        self: &Arc<Self>,
        handle: &Arc<WalkAwayRunHandle>,
        outcome: RunExecutionOutcome,
    ) {
        let prev_state = {
            let inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            inner.state
        };

        match outcome {
            RunExecutionOutcome::FuseBlown {
                fuse,
                checkpoint,
                reason,
            } => {
                let fuse = *fuse;
                let checkpoint = *checkpoint;
                {
                    let mut inner = handle
                        .inner
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    inner.state = WalkAwayRunState::FuseBlown;
                    inner.checkpoint = Some(checkpoint.clone());
                    inner.updated_ms = now_ms();
                }
                self.record_and_emit(RunEvent::CheckpointSaved {
                    run_id: handle.id.clone(),
                    seq: handle.next_seq(),
                    timestamp_ms: now_ms(),
                    checkpoint: checkpoint.clone(),
                });
                self.record_and_emit(RunEvent::FuseTripped {
                    run_id: handle.id.clone(),
                    seq: handle.next_seq(),
                    timestamp_ms: now_ms(),
                    fuse,
                    checkpoint,
                });
                self.record_and_emit(RunEvent::StateChanged {
                    run_id: handle.id.clone(),
                    seq: handle.next_seq(),
                    timestamp_ms: now_ms(),
                    from: Some(prev_state),
                    to: WalkAwayRunState::FuseBlown,
                    reason: Some(reason),
                });
                self.assemble_and_publish_proof_card(handle);
                self.persist_run(handle, false);
            }
            RunExecutionOutcome::Completed {
                tests_passed,
                tests_failed,
                tests_status,
                climb_score_override,
            } => {
                let diff =
                    collect_worktree_diff(&handle.worktree_path, handle.base_commit.as_deref());
                let fuse = handle.snapshot_fuse(None);
                let duration_ms = now_ms().saturating_sub(handle.created_ms);
                let (egress_blocked, race_id) = {
                    let inner = handle
                        .inner
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    (inner.egress_blocked, handle.race_id.clone())
                };
                let score = compute_climb_score(
                    tests_passed,
                    tests_failed,
                    fuse.spent_micro_usd,
                    fuse.cap_micro_usd,
                    duration_ms,
                    diff.added,
                    diff.removed,
                    egress_blocked,
                    climb_score_override,
                );
                {
                    let mut inner = handle
                        .inner
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    inner.state = WalkAwayRunState::Completed;
                    inner.tests_passed = tests_passed;
                    inner.tests_failed = tests_failed;
                    inner.tests_status = tests_status;
                    inner.climb_score = Some(score);
                    inner.updated_ms = now_ms();
                }
                if let Some(rid) = race_id {
                    self.recompute_race_scores(&rid);
                }
                self.assemble_and_publish_proof_card(handle);
                self.record_and_emit(RunEvent::StateChanged {
                    run_id: handle.id.clone(),
                    seq: handle.next_seq(),
                    timestamp_ms: now_ms(),
                    from: Some(prev_state),
                    to: WalkAwayRunState::Completed,
                    reason: None,
                });
                self.persist_run(handle, false);
            }
            RunExecutionOutcome::Failed(err) => {
                {
                    let mut inner = handle
                        .inner
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    inner.state = WalkAwayRunState::Failed;
                    inner.error_message = Some(err.clone());
                    inner.updated_ms = now_ms();
                    if let Some(proxy) = inner.proxy.take() {
                        proxy.shutdown();
                    }
                }
                self.assemble_and_publish_proof_card(handle);
                self.record_and_emit(RunEvent::StateChanged {
                    run_id: handle.id.clone(),
                    seq: handle.next_seq(),
                    timestamp_ms: now_ms(),
                    from: Some(prev_state),
                    to: WalkAwayRunState::Failed,
                    reason: Some(err),
                });
                self.persist_run(handle, false);
            }
            RunExecutionOutcome::Cancelled => {
                {
                    let mut inner = handle
                        .inner
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    inner.state = WalkAwayRunState::Cancelled;
                    inner.updated_ms = now_ms();
                    if let Some(proxy) = inner.proxy.take() {
                        proxy.shutdown();
                    }
                }
                self.record_and_emit(RunEvent::StateChanged {
                    run_id: handle.id.clone(),
                    seq: handle.next_seq(),
                    timestamp_ms: now_ms(),
                    from: Some(prev_state),
                    to: WalkAwayRunState::Cancelled,
                    reason: Some("cancelled by operator".to_string()),
                });
                self.persist_run(handle, false);
            }
        }
    }

    pub(crate) fn record_and_emit(&self, event: RunEvent) {
        {
            let guard = self
                .store
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(store) = guard.as_ref() {
                let _ = store.append_walkaway_event(&event);
            }
        }
        let _ = self.events_tx.send(event);
    }

    pub(crate) fn persist_run(&self, handle: &WalkAwayRunHandle, archived: bool) {
        let stored = handle.to_stored(archived);
        let guard = self
            .store
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(store) = guard.as_ref() {
            let _ = store.upsert_walkaway_run(&stored);
        }
    }

    pub(crate) fn find_handle(&self, run_id: &str) -> Option<Arc<WalkAwayRunHandle>> {
        let guard = self
            .runs
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.get(run_id).cloned()
    }

    /// Cleanly shut down all active egress proxies on server shutdown.
    pub fn shutdown_all(&self) {
        let guard = self
            .runs
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        for handle in guard.values() {
            handle.cancel();
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(proxy) = inner.proxy.take() {
                proxy.shutdown();
            }
        }
    }
}
