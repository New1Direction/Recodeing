//! Persistent Walk Away manager lifecycle: batch store hydration, parallel worktree launch,
//! group-commit persistence, shared `Press` handle, and non-blocking execution completion.

use super::check::Checked;
use super::claim::{Hold, read_runs};
use super::cli::agent_command;
use super::egress_proxy::EgressProxyHandle;
use super::exec::{FixtureConfig, compute_climb_score, execute_run};
use super::git::{
    RepoContext, collect_worktree_diff, provision_worktree_in_repo, prune_worktree,
    resolve_repo_context,
};
use super::handle::{
    LaunchWalkAwayRequest, RaceArmSpec, RunExecutionOutcome, RunMutableState, WalkAwayRunDetail,
    WalkAwayRunHandle, WalkAwayRunView, build_effective_allowlist, new_id, now_ms,
};
use super::level::Level;
use super::ops::most_here;
use super::persist::{Seen, WalkAwayPersister};
use crate::provider_detect::Detector;
use futures_util::future::try_join_all;
use recode_core::dollars::micro_usd;
use recode_core::walkaway::{
    ArmCheck, EgressAuditEntry, EgressProfile, RunEvent, WalkAwayRunState,
    deterministic_branch_name, deterministic_run_title,
};
use recode_gate::Approvals;
use recode_kernel::budget::{Budget, Limits};
use recode_press::Press;
use recode_store::Store;
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::broadcast;

/// What a run may spend when nobody says.
const DEFAULT_CAP_MICRO_USD: u64 = 5_000_000;

struct LaunchSpec {
    prompt: String,
    provider: String,
    model: String,
    batch_id: Option<String>,
    race_id: Option<String>,
    fixture: Option<FixtureConfig>,
}

/// The file of the saved runs, which all dashboards of a person share.
pub(crate) fn saved_runs_file(data_dir: &Path) -> PathBuf {
    data_dir.join("walkaway.db")
}

fn open_store(data_dir: &Path) -> Result<Store, String> {
    let file = saved_runs_file(data_dir);
    std::fs::create_dir_all(data_dir)
        .map_err(|error| error.to_string())
        .and_then(|()| Store::open(&file).map_err(|error| error.to_string()))
        .map_err(|why| format!("{}: {why}", file.display()))
}

/// Central manager for Walk Away runs, group-committed `recode-store`, shared `Press`, and SSE bus.
pub struct WalkAwayManager {
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) persister: Option<WalkAwayPersister>,
    /// Why the saved runs could not be opened. No run starts then, as nothing of it would be kept.
    pub(crate) store_error: Option<String>,
    pub(crate) press: Mutex<Option<Arc<Press>>>,
    pub(crate) runs: RwLock<HashMap<String, Arc<WalkAwayRunHandle>>>,
    pub(crate) events_tx: broadcast::Sender<RunEvent>,
    pub(crate) detector: Arc<Detector>,
    /// The `recode` program, which starts an arm's tests in the sandbox. Without it they do not run.
    pub(crate) launcher: Option<PathBuf>,
    pub(crate) race_lock: Mutex<()>,
}

impl Default for WalkAwayManager {
    fn default() -> Self {
        let data_dir = recode_core::paths::Dirs::from_env().ok().map(|d| d.data);
        Self::open(data_dir)
    }
}

impl WalkAwayManager {
    /// Open a Walk Away manager backed by `<data_dir>/walkaway.db` and hydrate persisted runs
    /// in a single batched snapshot read before handing `Store` to the group-commit writer.
    pub fn open(data_dir: Option<PathBuf>) -> Self {
        let (events_tx, _) = broadcast::channel(4_096);
        let (store, mut store_error) = match data_dir.as_deref().map(open_store) {
            Some(Ok(store)) => (Some(store), None),
            Some(Err(why)) => (None, Some(why)),
            None => (None, None),
        };

        let seen = Seen::default();
        let hydrated = store
            .as_ref()
            .zip(data_dir.as_deref())
            .map(|(store, data)| read_runs(store, data, &seen))
            .unwrap_or_default();
        let had_store = store.is_some();
        let persister = store.and_then(|store| WalkAwayPersister::start(store, seen));
        if had_store && persister.is_none() {
            store_error = Some("the thread that saves the runs could not be started".to_string());
        }

        Self {
            data_dir,
            persister,
            store_error,
            press: Mutex::new(None),
            runs: RwLock::new(hydrated),
            events_tx,
            detector: Arc::default(),
            launcher: None,
            race_lock: Mutex::new(()),
        }
    }

    /// Says why, when the saved runs could not be opened.
    pub(crate) fn check_store(&self) -> Result<(), String> {
        self.store_error.as_ref().map_or(Ok(()), |why| {
            Err(format!(
                "Walk Away cannot read or save its runs: {why}. Nothing was started. Restart the \
                 dashboard once that is fixed."
            ))
        })
    }

    /// Subscribe to the live `RunEvent` broadcast stream.
    pub fn subscribe(&self) -> broadcast::Receiver<RunEvent> {
        self.events_tx.subscribe()
    }

    /// List all active/recent Walk Away runs (most recently updated first).
    pub fn list_runs(&self) -> Vec<WalkAwayRunView> {
        let known: Vec<_> = {
            let runs = self.runs.read().unwrap_or_else(|p| p.into_inner());
            runs.values().cloned().collect()
        };
        let current = known.into_iter().filter_map(|run| self.current(run));
        let mut list: Vec<WalkAwayRunView> = current.map(|h| h.view()).collect();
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

    /// Launch a single task, multi-task batch, or 2-model Climb Race Mode across isolated
    /// worktrees provisioned in parallel with a single batched SQLite commit.
    pub(crate) async fn launch_at(
        self: &Arc<Self>,
        default_project_root: &Path,
        req: LaunchWalkAwayRequest,
        level: Option<Level>,
    ) -> Result<Vec<WalkAwayRunView>, String> {
        self.check_store()?;
        let project_root = req
            .project_root
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| default_project_root.to_path_buf());

        let cap_micro_usd = match (req.spend_cap_micro_usd, req.spend_cap_usd) {
            (Some(cap), _) => cap,
            // An amount that is no ceiling is refused below; it is not taken for "none was named".
            (None, Some(dollars)) => micro_usd(dollars).unwrap_or(0),
            (None, None) => DEFAULT_CAP_MICRO_USD,
        };
        if cap_micro_usd == 0 {
            return Err("hard spend cap must be strictly greater than $0.00".to_string());
        }
        let cap_micro_usd = most_here(cap_micro_usd)?;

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

        let detector = Arc::clone(&self.detector);
        let detected = tokio::task::spawn_blocking(move || detector.report(false))
            .await
            .map_err(|e| format!("provider detection task failed: {e}"))?;
        let default_provider = req
            .provider
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| detected.recommended_provider.clone());
        let default_model = req
            .model
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| detected.model_of(&default_provider));

        let parsed_upstreams: HashMap<String, SocketAddr> = req
            .test_upstreams
            .iter()
            .filter_map(|(host, addr_str)| {
                Some((host.clone(), addr_str.parse::<SocketAddr>().ok()?))
            })
            .collect();

        // Resolve repo root & base HEAD ONCE for the entire batch off the Tokio worker thread.
        let repo_root_for_ctx = project_root.clone();
        let repo_ctx = Arc::new(
            tokio::task::spawn_blocking(move || resolve_repo_context(&repo_root_for_ctx))
                .await
                .map_err(|e| format!("resolve repo task failed: {e}"))??,
        );

        let batch_id = (tasks.len() > 1).then(|| new_id("batch"));
        let mut specs: Vec<LaunchSpec> =
            Vec::with_capacity(tasks.len() * if req.race_mode { 2 } else { 1 });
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
                                recode_llm::offers::CODEX.default_model().to_string()
                            } else {
                                recode_llm::offers::CLAUDE_CODE.default_model().to_string()
                            },
                            fixture: req.fixture.clone(),
                        },
                    ]
                };
                for arm in arms {
                    specs.push(LaunchSpec {
                        prompt: task_prompt.clone(),
                        provider: arm.provider,
                        model: arm.model,
                        batch_id: batch_id.clone(),
                        race_id: Some(race_id.clone()),
                        fixture: arm.fixture,
                    });
                }
            } else {
                specs.push(LaunchSpec {
                    prompt: task_prompt,
                    provider: default_provider.clone(),
                    model: default_model.clone(),
                    batch_id: batch_id.clone(),
                    race_id: None,
                    fixture: req.fixture.clone(),
                });
            }
        }

        // Before anything is made for them.
        for spec in specs.iter().filter(|spec| spec.fixture.is_none()) {
            agent_command(&spec.provider, &spec.model, &spec.prompt, cap_micro_usd)?;
        }

        // Provision all worktrees concurrently in blocking pool (1 git spawn each, in parallel!).
        let custom_allowlist = Arc::new(req.custom_allowlist);
        let test_upstreams = Arc::new(parsed_upstreams);
        let futures = specs.into_iter().map(|spec| {
            let mgr = self.clone();
            let root = project_root.clone();
            let ctx = repo_ctx.clone();
            let allow = custom_allowlist.clone();
            let upstreams = test_upstreams.clone();
            async move {
                mgr.prepare_single_run(&root, ctx, spec, cap_micro_usd, profile, &allow, &upstreams)
                    .await
            }
        });
        let prepared = try_join_all(futures).await?;

        // Single durability barrier commit for the entire launched batch (1 fsync for 10 runs!).
        self.flush_persistence_async().await;

        let mut launched = Vec::with_capacity(prepared.len());
        for (handle, proxy, fixture, start_event, view, hold) in prepared {
            handle.lock_inner().level.clone_from(&level);
            let _ = self.events_tx.send(start_event);
            self.spawn_execution_task(handle, proxy, fixture, hold);
            launched.push(view);
        }
        Ok(launched)
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_single_run(
        self: &Arc<Self>,
        project_root: &Path,
        repo_ctx: Arc<RepoContext>,
        spec: LaunchSpec,
        cap_micro_usd: u64,
        profile: EgressProfile,
        custom_allowlist: &[String],
        test_upstreams: &HashMap<String, SocketAddr>,
    ) -> Result<
        (
            Arc<WalkAwayRunHandle>,
            EgressProxyHandle,
            Option<FixtureConfig>,
            RunEvent,
            WalkAwayRunView,
            Hold,
        ),
        String,
    > {
        let run_id = new_id("wa");
        let title = deterministic_run_title(&spec.prompt);
        let branch_hint = deterministic_branch_name(&spec.prompt, &run_id);

        let limits = Limits::new(10_000, 16_384)
            .and_then(|l| l.with_spend_ceiling(Some(cap_micro_usd)))
            .map_err(|_| "recode-kernel refused invalid spend cap limits".to_string())?;
        let budget = Budget::new(limits);
        // Before it is saved, so that no other dashboard takes it for one that was cut off.
        let claim = self
            .claim(&run_id)
            .map_err(|error| format!("the run cannot be kept from other dashboards: {error}"))?;

        let run_id_for_git = run_id.clone();
        let branch_for_git = branch_hint.clone();
        let provisioned = tokio::task::spawn_blocking(move || {
            provision_worktree_in_repo(&repo_ctx, &branch_for_git, &run_id_for_git)
        })
        .await
        .map_err(|e| format!("worktree task failed: {e}"))??;

        let now = now_ms();
        let initial_allowlist = build_effective_allowlist(profile, custom_allowlist);

        let handle = Arc::new(WalkAwayRunHandle {
            id: run_id.clone(),
            batch_id: spec.batch_id,
            race_id: spec.race_id,
            project_root: project_root.to_path_buf(),
            title,
            prompt: spec.prompt,
            provider: spec.provider,
            model: spec.model,
            branch: provisioned.branch.clone(),
            worktree_path: provisioned.worktree_path.clone(),
            base_commit: provisioned.base_commit.clone(),
            egress_profile: profile,
            created_ms: now,
            budget: Mutex::new(budget),
            gate_approvals: Mutex::new(Approvals::default()),
            seq: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
            is_of_another: false,
            inner: Mutex::new(RunMutableState {
                state: WalkAwayRunState::Running,
                level: None,
                last_tool_call: None,
                spend_ticks: VecDeque::new(),
                is_cost_open: true,
                transcript: VecDeque::new(),
                transcript_bytes: 0,
                audit: VecDeque::new(),
                egress_allowed: 0,
                egress_blocked: 0,
                gate_blocked: 0,
                egress_allowlist: initial_allowlist,
                checkpoint: None,
                proof_card: None,
                cached_png: None,
                race: None,
                tests_passed: 0,
                tests_failed: 0,
                tests_status: "pending".to_string(),
                climb_score: None,
                checked: Checked::default(),
                worked_ms: None,
                settled: false,
                claim: Some(claim),
                is_working: true,
                is_discarded: false,
                error_message: None,
                updated_ms: now,
                proxy: None,
                fixture: spec.fixture.clone(),
                test_upstreams: test_upstreams.clone(),
            }),
        });

        let hold = Hold::of_new(&handle);
        let proxy = match self
            .start_proxy_for_handle(&handle, custom_allowlist, &[], test_upstreams)
            .await
        {
            Ok(p) => p,
            Err(err) => {
                let root_c = project_root.to_path_buf();
                let wt_c = provisioned.worktree_path.clone();
                let br_c = provisioned.branch.clone();
                let removed = tokio::task::spawn_blocking(move || {
                    prune_worktree(&root_c, &wt_c, &br_c, true)
                })
                .await
                .unwrap_or_else(|error| Err(error.to_string()));
                let left = removed.err().map(|why| format!(". Also, {why}"));
                return Err(format!(
                    "fail-closed: could not start orbd egress proxy: {err}{}",
                    left.unwrap_or_default()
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
        let start_event = RunEvent::StateChanged {
            run_id,
            seq: handle.next_seq(),
            timestamp_ms: now,
            from: None,
            to: WalkAwayRunState::Running,
            reason: None,
        };
        self.enqueue_event(start_event.clone());
        let view = handle.view();
        Ok((handle, proxy, spec.fixture, start_event, view, hold))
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
        hold: Hold,
    ) {
        let mgr = self.clone();
        tokio::spawn(async move {
            let outcome = execute_run(mgr.clone(), handle.clone(), proxy, fixture).await;
            let mgr_finish = mgr.clone();
            let _ = tokio::task::spawn_blocking(move || {
                mgr_finish.finish_execution(&handle, outcome, hold);
            })
            .await;
        });
    }

    fn finish_execution(
        self: &Arc<Self>,
        handle: &Arc<WalkAwayRunHandle>,
        outcome: RunExecutionOutcome,
        hold: Hold,
    ) {
        let prev_state = {
            let inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            inner.state
        };
        // An agent that was at work has settled its cost. Without one, it cost nothing.
        handle.close_cost();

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
                    inner.checkpoint = Some(checkpoint.clone());
                    inner.updated_ms = now_ms();
                }
                let ev_cp = RunEvent::CheckpointSaved {
                    run_id: handle.id.clone(),
                    seq: handle.next_seq(),
                    timestamp_ms: now_ms(),
                    checkpoint: checkpoint.clone(),
                };
                let ev_fuse = RunEvent::FuseTripped {
                    run_id: handle.id.clone(),
                    seq: handle.next_seq(),
                    timestamp_ms: now_ms(),
                    fuse,
                    checkpoint,
                };
                let ev_state = RunEvent::StateChanged {
                    run_id: handle.id.clone(),
                    seq: handle.next_seq(),
                    timestamp_ms: now_ms(),
                    from: Some(prev_state),
                    to: WalkAwayRunState::FuseBlown,
                    reason: Some(reason),
                };
                self.enqueue_event(ev_cp.clone());
                self.enqueue_event(ev_fuse.clone());
                self.enqueue_event(ev_state.clone());
                self.publish_ending(handle, None, WalkAwayRunState::FuseBlown);
                self.save_ending(handle, hold, WalkAwayRunState::FuseBlown);
                let _ = self.events_tx.send(ev_cp);
                let _ = self.events_tx.send(ev_fuse);
                let _ = self.events_tx.send(ev_state);
            }
            RunExecutionOutcome::Completed {
                tests_passed,
                tests_failed,
                tests_status,
                climb_score_override,
                checked,
            } => {
                let diff =
                    collect_worktree_diff(&handle.worktree_path, handle.base_commit.as_deref());
                let fuse = handle.snapshot_fuse(None);
                let (egress_blocked, worked_ms) = {
                    let inner = handle.lock_inner();
                    (inner.egress_blocked, inner.worked_ms)
                };
                let duration_ms =
                    worked_ms.unwrap_or_else(|| now_ms().saturating_sub(handle.created_ms));
                // Where only the result is known, it counts as one test.
                let (passed, failed) = match checked.check {
                    _ if tests_passed + tests_failed > 0 => (tests_passed, tests_failed),
                    ArmCheck::Passed => (1, 0),
                    ArmCheck::Failed => (0, 1),
                    ArmCheck::Unknown => (0, 0),
                };
                let score = compute_climb_score(
                    passed,
                    failed,
                    fuse.spent_micro_usd,
                    fuse.cap_micro_usd,
                    duration_ms,
                    diff.added,
                    diff.removed,
                    egress_blocked,
                    climb_score_override,
                );
                let note = {
                    let mut inner = handle.lock_inner();
                    inner.tests_passed = tests_passed;
                    inner.tests_failed = tests_failed;
                    inner.tests_status = tests_status;
                    inner.climb_score = Some(score);
                    inner.checked = checked;
                    inner.updated_ms = now_ms();
                    inner.error_message.clone()
                };
                self.publish_ending(handle, Some(diff), WalkAwayRunState::Completed);
                let ev_state = RunEvent::StateChanged {
                    run_id: handle.id.clone(),
                    seq: handle.next_seq(),
                    timestamp_ms: now_ms(),
                    from: Some(prev_state),
                    to: WalkAwayRunState::Completed,
                    reason: note,
                };
                self.enqueue_event(ev_state.clone());
                self.save_ending(handle, hold, WalkAwayRunState::Completed);
                let _ = self.events_tx.send(ev_state);
            }
            RunExecutionOutcome::Failed(err) => {
                {
                    let mut inner = handle
                        .inner
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    inner.error_message = Some(err.clone());
                    inner.updated_ms = now_ms();
                    if let Some(proxy) = inner.proxy.take() {
                        proxy.shutdown();
                    }
                }
                self.publish_ending(handle, None, WalkAwayRunState::Failed);
                let ev_state = RunEvent::StateChanged {
                    run_id: handle.id.clone(),
                    seq: handle.next_seq(),
                    timestamp_ms: now_ms(),
                    from: Some(prev_state),
                    to: WalkAwayRunState::Failed,
                    reason: Some(err),
                };
                self.enqueue_event(ev_state.clone());
                self.save_ending(handle, hold, WalkAwayRunState::Failed);
                let _ = self.events_tx.send(ev_state);
            }
            RunExecutionOutcome::Cancelled => {
                {
                    let mut inner = handle
                        .inner
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    inner.updated_ms = now_ms();
                    if let Some(proxy) = inner.proxy.take() {
                        proxy.shutdown();
                    }
                }
                if handle.race_id.is_some() {
                    self.publish_ending(handle, None, WalkAwayRunState::Cancelled);
                }
                let ev_state = RunEvent::StateChanged {
                    run_id: handle.id.clone(),
                    seq: handle.next_seq(),
                    timestamp_ms: now_ms(),
                    from: Some(prev_state),
                    to: WalkAwayRunState::Cancelled,
                    reason: Some("cancelled by operator".to_string()),
                };
                self.enqueue_event(ev_state.clone());
                self.save_ending(handle, hold, WalkAwayRunState::Cancelled);
                let _ = self.events_tx.send(ev_state);
            }
        }
    }

    /// Save the state in which a run ended, and only then show it, so that whoever sees it finds the
    /// ending on disk and the run free. One that was discarded meanwhile is removed now, or is on the list
    /// again when that fails.
    fn save_ending(&self, handle: &Arc<WalkAwayRunHandle>, hold: Hold, state: WalkAwayRunState) {
        let is_discarded = {
            let mut inner = handle.lock_inner();
            inner.is_working = false;
            inner.updated_ms = now_ms();
            inner.is_discarded
        };
        let save = || {
            let mut stored = handle.to_stored(false);
            stored.state = state;
            if let Some(persister) = self.persister.as_ref() {
                persister.enqueue_upsert(stored);
            }
        };
        save();
        if is_discarded && let Err(why) = self.remove_run(handle) {
            self.keep(handle, &why);
            save();
        }
        if let Err(why) = self.write_now() {
            let text = format!(
                "[walkaway] this could not be saved: {why}. After a restart the run looks cut off"
            );
            self.emit_output(handle, "system", text);
        }
        drop(hold);
        handle.lock_inner().state = state;
    }

    pub(crate) fn enqueue_event(&self, event: RunEvent) {
        if let Some(persister) = self.persister.as_ref() {
            persister.enqueue_event(event);
        }
    }

    pub(crate) fn record_and_emit(&self, event: RunEvent) {
        if let Some(persister) = self.persister.as_ref() {
            persister.enqueue_event(event.clone());
        }
        let _ = self.events_tx.send(event);
    }

    pub(crate) fn persist_run(&self, handle: &WalkAwayRunHandle, archived: bool) {
        if let Some(persister) = self.persister.as_ref() {
            persister.enqueue_upsert(handle.to_stored(archived));
        }
    }

    pub(crate) fn enqueue_archive(&self, run_id: String) {
        if let Some(persister) = self.persister.as_ref() {
            persister.enqueue_archive(run_id);
        }
    }

    pub(crate) fn flush_persistence_sync(&self) {
        // Who needs to know whether it was written asks `write_now`.
        let _ = self.write_now();
    }

    /// Wait until what was to be saved so far is written, or has failed.
    pub(crate) fn write_now(&self) -> Result<(), String> {
        self.persister.as_ref().map_or(Ok(()), |p| p.flush_sync())
    }

    pub(crate) async fn flush_persistence_async(&self) {
        if let Some(persister) = self.persister.as_ref() {
            persister.flush_async().await;
        }
    }

    pub(crate) fn find_handle(&self, run_id: &str) -> Option<Arc<WalkAwayRunHandle>> {
        let known = {
            let runs = self.runs.read().unwrap_or_else(|p| p.into_inner());
            runs.get(run_id).cloned()
        };
        self.current(known?)
    }

    /// Cleanly shut down all active egress proxies and flush/close the persistence writer.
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
        drop(guard);
        if let Some(persister) = self.persister.as_ref() {
            persister.shutdown();
        }
    }
}
