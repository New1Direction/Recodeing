//! Walk Away run operations: monotonic cap-bump & checkpoint resume, scoped overrides,
//! One-Button Finish Line, Climb Race Mode scoring/winner selection, Proof Card publishing,
//! and bounded telemetry ingestion.

use super::egress_proxy::EgressProxyHandle;
use super::exec::FixtureConfig;
use super::git::{
    FinishLineRequest, FinishLineResult, WorktreeDiffSummary, build_finish_receipt,
    collect_worktree_diff, execute_finish_line, prune_worktree,
};
use super::handle::{
    MAX_AUDIT_ENTRIES, MAX_RING_BYTES, MAX_RING_LINES, TranscriptLine, WalkAwayRunHandle,
    WalkAwayRunView, now_ms,
};
use super::level::Level;
use super::runtime::WalkAwayManager;
use recode_core::dollars::{Digits, dollars};
use recode_core::spend_ceiling;
use recode_core::walkaway::{
    EgressAuditEntry, OverrideScope, PROOF_CARD_CONTRACT, PolicyVerdict, ProofCardPayload,
    RunEvent, SpendFuseState, WalkAwayRunState, normalize_host_pattern,
};
use recode_gate::telemetry::apply_scoped_override;
use recode_press::Press;
use recode_press::proof_card::{publish_proof_card, redact_proof_card, render_proof_card_html};
use recode_press::proof_png::render_proof_card_png;
use std::sync::Arc;
use std::time::{Duration, Instant};

const OCCUPIED: &str = "something else is being done with this run. Try again in a moment";
/// Saving how a run ended, or pushing its branch, takes no longer in most cases.
const OCCUPIED_LIMIT: Duration = Duration::from_secs(10);
/// How long to wait for a run that was told to stop: more than its agent is given.
const STOP_LIMIT: Duration = Duration::from_secs(30);
const CHECK_EVERY: Duration = Duration::from_millis(20);

/// `cap`, or what the dashboard itself may spend when that is less. An agent of another company does not read that.
pub(super) fn most_here(cap: u64) -> Result<u64, String> {
    let lowered = spend_ceiling::lowered(Some(cap)).map_err(|error| error.to_string())?;
    Ok(lowered.unwrap_or(cap))
}

impl WalkAwayManager {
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
            &handle.project_root,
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

    /// Return cached retina Proof Card PNG in <0.05ms when already rendered, else render & cache.
    pub fn render_proof_png(&self, run_id: &str) -> Result<Vec<u8>, String> {
        let handle = self
            .find_handle(run_id)
            .ok_or_else(|| format!("proof card not ready for `{run_id}`"))?;
        let card = {
            let inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(cached) = inner.cached_png.as_ref() {
                return Ok(cached.clone());
            }
            inner
                .proof_card
                .clone()
                .ok_or_else(|| format!("proof card not ready for `{run_id}`"))?
        };
        let png = render_proof_card_png(&card);
        let mut inner = handle
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        inner.cached_png = Some(png.clone());
        Ok(png)
    }

    pub fn render_proof_html(&self, run_id: &str) -> Result<String, String> {
        let card = self
            .get_proof_card(run_id)
            .ok_or_else(|| format!("proof card not ready for `{run_id}`"))?;
        Ok(render_proof_card_html(&card))
    }
    /// Bump the authoritative `recode-kernel` hard cap and resume a `FUSE_BLOWN` run cleanly
    /// from its `recode-store` checkpoint in the exact same worktree, at `level`.
    pub(super) async fn resume_at(
        self: &Arc<Self>,
        run_id: &str,
        new_cap_micro_usd: u64,
        override_fixture: Option<FixtureConfig>,
        level: Option<Level>,
    ) -> Result<WalkAwayRunView, String> {
        let handle = self
            .find_handle(run_id)
            .ok_or_else(|| format!("unknown run `{run_id}`"))?;
        let most = most_here(new_cap_micro_usd)?;
        if most < new_cap_micro_usd {
            return Err(format!(
                "this dashboard was started with {}={most}, so no run may spend more than {}",
                spend_ceiling::MAX_COST_ENV,
                dollars(most, Digits::Exact)
            ));
        }

        // Another dashboard may have gone on with it, or do so now.
        let (manager, run) = (Arc::clone(self), Arc::clone(&handle));
        let hold = tokio::task::spawn_blocking(move || manager.hold(&run))
            .await
            .map_err(|error| format!("could not take the run: {error}"))??;
        let (prev_state, existing_allowlist, existing_proxy, existing_fixture, test_upstreams) = {
            let inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if inner.state != WalkAwayRunState::FuseBlown {
                return Err(format!(
                    "run `{run_id}` is in state `{}`, expected `FUSE_BLOWN`",
                    inner.state.as_str()
                ));
            }
            (
                inner.state,
                inner.egress_allowlist.clone(),
                inner.proxy.clone(),
                inner.fixture.clone(),
                inner.test_upstreams.clone(),
            )
        };

        if !hold.is_first {
            return Err(OCCUPIED.to_string());
        }

        // 1. Authoritative monotonic ceiling raise inside `recode-kernel`.
        let old_cap = {
            let mut guard = handle
                .budget
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let old = guard.limits().spend_ceiling().unwrap_or(0);
            let bumped = guard
                .bump_spend_ceiling(new_cap_micro_usd)
                .map_err(|err| format!("recode-kernel refused cap bump: {err:?}"))?;
            *guard = bumped;
            old
        };

        // 2. Ensure a live fail-closed `orbd` proxy is active (restarts seamlessly after relaunch).
        let proxy = match existing_proxy {
            Some(p) if p.is_alive() => p,
            _ => {
                let fresh = self
                    .start_proxy_for_handle(&handle, &[], &existing_allowlist, &test_upstreams)
                    .await
                    .map_err(|e| {
                        format!("fail-closed: could not restart orbd proxy on resume: {e}")
                    })?;
                let mut inner = handle
                    .inner
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                inner.proxy = Some(fresh.clone());
                fresh
            }
        };

        let fixture = override_fixture.or(existing_fixture);
        let spent = handle.snapshot_fuse(None).spent_micro_usd;
        {
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            // What it cost before stays there until the agent says more.
            inner.is_cost_open = spent == Some(0);
            inner.state = WalkAwayRunState::Resumed;
            inner.level = level;
            inner.settled = false;
            inner.is_working = true;
            inner.worked_ms = None;
            inner.fixture = fixture.clone();
            inner.updated_ms = now_ms();
        }

        let fuse = handle.snapshot_fuse(None);
        let ts = now_ms();
        self.record_and_emit(RunEvent::CapBumped {
            run_id: handle.id.clone(),
            seq: handle.next_seq(),
            timestamp_ms: ts,
            old_cap_micro_usd: old_cap,
            new_cap_micro_usd,
            fuse,
        });
        self.record_and_emit(RunEvent::StateChanged {
            run_id: handle.id.clone(),
            seq: handle.next_seq(),
            timestamp_ms: ts,
            from: Some(prev_state),
            to: WalkAwayRunState::Resumed,
            reason: Some("cap bumped and resumed from checkpoint".to_string()),
        });
        self.persist_run(&handle, false);
        self.flush_persistence_async().await;

        let view = handle.view();
        self.spawn_execution_task(handle, proxy, fixture, hold);
        Ok(view)
    }

    /// Apply a scoped override (`AllowOnce` or `AllowForRun`) to live `orbd` or `recode-gate`
    /// policy and persist it append-only into `recode-store`.
    pub fn apply_override(
        &self,
        run_id: &str,
        source: &str,
        target: &str,
        scope: OverrideScope,
    ) -> Result<WalkAwayRunView, String> {
        let handle = self
            .find_handle(run_id)
            .ok_or_else(|| format!("unknown run `{run_id}`"))?;
        let _hold = self.hold(&handle)?;

        let src = source.trim().to_ascii_lowercase();
        let normalized_target = if src == "recode-gate" || src == "gate" {
            let approvals = handle
                .gate_approvals
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            apply_scoped_override(
                &approvals,
                "execute_command",
                Some(target),
                Some(handle.worktree_path.clone()),
                None,
                scope,
            )
            .map_err(str::to_string)?;
            target.trim().to_string()
        } else {
            let norm = normalize_host_pattern(target)
                .ok_or_else(|| format!("invalid host pattern `{target}`"))?;
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(proxy) = inner.proxy.as_ref() {
                proxy.apply_override(&norm, scope);
            }
            if scope == OverrideScope::AllowForRun && !inner.egress_allowlist.contains(&norm) {
                inner.egress_allowlist.push(norm.clone());
            }
            inner.updated_ms = now_ms();
            norm
        };

        self.record_and_emit(RunEvent::PolicyOverride {
            run_id: handle.id.clone(),
            seq: handle.next_seq(),
            timestamp_ms: now_ms(),
            source: if src == "recode-gate" || src == "gate" {
                "recode-gate".to_string()
            } else {
                "orbd".to_string()
            },
            target: normalized_target,
            scope,
        });
        self.persist_run(&handle, false);
        self.flush_persistence_sync();
        Ok(handle.view())
    }

    /// One-Button Finish Line: Commit -> Push -> Open PR (or dry-run / local commit).
    pub fn finish_run(
        &self,
        run_id: &str,
        req: &FinishLineRequest,
    ) -> Result<FinishLineResult, String> {
        let handle = self
            .find_handle(run_id)
            .ok_or_else(|| format!("unknown run `{run_id}`"))?;
        let _hold = self.hold(&handle)?;
        let view = handle.view();
        let (default_commit, default_pr_title, default_pr_body) = build_finish_receipt(
            &view.title,
            &view.prompt,
            view.proof_card.as_ref(),
            view.fuse.spent_micro_usd,
            view.fuse.cap_micro_usd,
            view.egress_allowed,
            view.egress_blocked,
            view.gate_blocked,
        );
        execute_finish_line(
            &handle.project_root,
            &handle.worktree_path,
            &handle.branch,
            handle.base_commit.as_deref(),
            default_commit,
            default_pr_title,
            default_pr_body,
            req,
        )
    }

    /// Archive a run, and remove its worktree and branch. One that is at work here is told to stop and
    /// removed once its agent has ended, which [`Self::discard`] waits for: until then the agent could
    /// write its folder back. One that another dashboard is at work on is left as it is.
    pub fn archive_and_prune(&self, run_id: &str) -> Result<bool, String> {
        let Some(handle) = self.find_handle(run_id) else {
            return Ok(false);
        };
        let deadline = Instant::now() + OCCUPIED_LIMIT;
        let hold = loop {
            let is_working = {
                let mut inner = handle.lock_inner();
                inner.is_discarded |= inner.is_working;
                inner.is_working
            };
            if is_working {
                handle.cancel();
                self.forget(run_id);
                return Ok(true);
            }
            let hold = self.hold(&handle)?;
            if hold.is_first {
                break hold;
            }
            // Its ending is being saved, or it is being pushed.
            if Instant::now() >= deadline {
                return Err(OCCUPIED.to_string());
            }
            std::thread::sleep(CHECK_EVERY);
        };
        self.remove_run(&handle)?;
        drop(hold);
        Ok(true)
    }

    /// Archive a run and remove its folder, and wait until both are done. When one of them fails, the run is
    /// still on the list, or is again.
    pub async fn discard(self: &Arc<Self>, run_id: &str) -> Result<bool, String> {
        let Some(handle) = self.find_handle(run_id) else {
            return Ok(false);
        };
        let (manager, id) = (Arc::clone(self), run_id.to_string());
        let is_found = tokio::task::spawn_blocking(move || manager.archive_and_prune(&id))
            .await
            .map_err(|error| format!("the run could not be discarded: {error}"))??;
        let deadline = Instant::now() + STOP_LIMIT;
        while handle.is_claimed() {
            if Instant::now() >= deadline {
                return Err(
                    "its agent has not ended yet. Its folder is removed when it has".to_string(),
                );
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
        let is_kept = {
            let runs = self.runs.read().unwrap_or_else(|p| p.into_inner());
            runs.get(run_id)
                .is_some_and(|run| Arc::ptr_eq(run, &handle))
        };
        if is_kept {
            let why = handle.lock_inner().error_message.clone();
            return Err(why.unwrap_or_else(|| "it is still there".to_string()));
        }
        Ok(is_found)
    }

    /// The run was discarded while it was at work, and could not be removed after that.
    pub(crate) fn keep(&self, handle: &Arc<WalkAwayRunHandle>, why: &str) {
        let mut runs = self.runs.write().unwrap_or_else(|p| p.into_inner());
        {
            let mut inner = handle.lock_inner();
            inner.is_discarded = false;
            inner.error_message = Some(format!("the run could not be discarded: {why}"));
        }
        runs.insert(handle.id.clone(), Arc::clone(handle));
    }

    /// Remove what is left of a run that this dashboard holds and that has ended. The run is off the list
    /// only once its folder is gone and that is saved.
    pub(crate) fn remove_run(&self, handle: &WalkAwayRunHandle) -> Result<(), String> {
        if let Some(proxy) = handle.lock_inner().proxy.take() {
            proxy.shutdown();
        }
        prune_worktree(
            &handle.project_root,
            &handle.worktree_path,
            &handle.branch,
            true,
        )?;
        self.enqueue_archive(handle.id.clone());
        let written = self.write_now();
        if self
            .is_saved_as_kept(&handle.id)
            .unwrap_or(written.is_err())
        {
            let why = written
                .err()
                .unwrap_or_else(|| "it is saved as it was".to_string());
            return Err(format!(
                "its folder is gone, but that could not be saved, so it would come back: {why}"
            ));
        }
        self.forget(&handle.id);
        self.remove_lock(&handle.id);
        Ok(())
    }

    /// Execute a live outbound HTTP probe through a run's active `orbd` proxy.
    pub async fn probe_through_run_proxy(
        &self,
        run_id: &str,
        url: &str,
    ) -> Result<(u16, String), String> {
        let handle = self
            .find_handle(run_id)
            .ok_or_else(|| format!("unknown run `{run_id}`"))?;
        let proxy: EgressProxyHandle = {
            let inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            inner.proxy.clone()
        }
        .ok_or_else(|| format!("run `{run_id}` does not have an active orbd proxy"))?;
        if !proxy.is_alive() {
            return Err("fail-closed: orbd proxy is not alive".to_string());
        }
        let client = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(proxy.proxy_url()).map_err(|e| e.to_string())?)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .map_err(|e| e.to_string())?;
        let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        Ok((status, body))
    }

    pub fn emit_output(&self, handle: &WalkAwayRunHandle, stream: &str, text: String) {
        let seq = handle.next_seq();
        let ts = now_ms();
        let line = TranscriptLine {
            seq,
            timestamp_ms: ts,
            stream: stream.to_string(),
            text: text.clone(),
        };
        {
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            inner.transcript_bytes = inner.transcript_bytes.saturating_add(line.text.len());
            inner.transcript.push_back(line);
            while inner.transcript.len() > MAX_RING_LINES || inner.transcript_bytes > MAX_RING_BYTES
            {
                if let Some(old) = inner.transcript.pop_front() {
                    inner.transcript_bytes = inner.transcript_bytes.saturating_sub(old.text.len());
                } else {
                    break;
                }
            }
            inner.updated_ms = ts;
        }
        let _ = self.events_tx.send(RunEvent::OutputChunk {
            run_id: handle.id.clone(),
            seq,
            timestamp_ms: ts,
            stream: stream.to_string(),
            text,
        });
    }

    pub fn emit_spend_tick(&self, handle: &WalkAwayRunHandle, fuse: SpendFuseState) {
        self.record_and_emit(RunEvent::SpendTick {
            run_id: handle.id.clone(),
            seq: handle.next_seq(),
            timestamp_ms: now_ms(),
            fuse,
        });
        self.persist_run(handle, false);
    }

    pub fn record_gate_entry(&self, handle: &WalkAwayRunHandle, entry: EgressAuditEntry) {
        let gate_total = {
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if entry.verdict == PolicyVerdict::Gated {
                inner.gate_blocked = inner.gate_blocked.saturating_add(1);
            }
            if inner.audit.len() >= MAX_AUDIT_ENTRIES {
                inner.audit.pop_front();
            }
            inner.audit.push_back(entry.clone());
            inner.updated_ms = now_ms();
            inner.gate_blocked
        };
        self.record_and_emit(RunEvent::GateEvent {
            run_id: handle.id.clone(),
            seq: entry.seq,
            timestamp_ms: entry.timestamp_ms,
            entry,
            gate_blocked_total: gate_total,
        });
        self.persist_run(handle, false);
    }

    pub(crate) fn on_egress_audit(
        &self,
        handle: &WalkAwayRunHandle,
        entry: EgressAuditEntry,
        allowed_total: u64,
        blocked_total: u64,
    ) {
        {
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            inner.egress_allowed = allowed_total;
            inner.egress_blocked = blocked_total;
            if inner.audit.len() >= MAX_AUDIT_ENTRIES {
                inner.audit.pop_front();
            }
            inner.audit.push_back(entry.clone());
            inner.updated_ms = entry.timestamp_ms;
        }
        self.record_and_emit(RunEvent::EgressEvent {
            run_id: handle.id.clone(),
            seq: handle.next_seq(),
            timestamp_ms: entry.timestamp_ms,
            entry,
            allowed_total,
            blocked_total,
        });
        self.persist_run(handle, false);
    }

    pub(crate) fn assemble_and_publish_proof_card_with_diff(
        &self,
        handle: &Arc<WalkAwayRunHandle>,
        precomputed_diff: Option<WorktreeDiffSummary>,
        state_override: Option<WalkAwayRunState>,
    ) {
        let diff = precomputed_diff.unwrap_or_else(|| {
            collect_worktree_diff(
                &handle.project_root,
                &handle.worktree_path,
                handle.base_commit.as_deref(),
            )
        });
        let fuse = handle.snapshot_fuse(None);
        let (
            raw_state,
            tests_passed,
            tests_failed,
            tests_status,
            egress_allowed,
            egress_blocked,
            gate_blocked,
            race,
        ) = {
            let inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            (
                inner.state,
                inner.tests_passed,
                inner.tests_failed,
                inner.tests_status.clone(),
                inner.egress_allowed,
                inner.egress_blocked,
                inner.gate_blocked,
                inner.race.clone(),
            )
        };
        let state = state_override.unwrap_or(raw_state);
        let duration_ms = now_ms().saturating_sub(handle.created_ms);

        let mut card = redact_proof_card(&ProofCardPayload {
            contract: PROOF_CARD_CONTRACT.to_string(),
            run_id: handle.id.clone(),
            title: handle.title.clone(),
            branch: handle.branch.clone(),
            provider: handle.provider.clone(),
            model: handle.model.clone(),
            state,
            preview_kind: "diff_summary".to_string(),
            pressing_id: None,
            pressing_url: None,
            changed_files: diff.changed_files,
            diff_added: diff.added,
            diff_removed: diff.removed,
            diff_excerpt: diff
                .diff_text
                .lines()
                .take(60)
                .collect::<Vec<_>>()
                .join("\n"),
            spent_micro_usd: fuse.spent_micro_usd,
            cap_micro_usd: fuse.cap_micro_usd,
            duration_ms,
            tests_passed,
            tests_failed,
            tests_status,
            egress_allowed,
            egress_blocked,
            gate_blocked,
            race,
            generated_ms: now_ms(),
        });

        // Reuse ONE shared `Arc<Press>` connection; drop the manager lock before rendering HTML/PNG
        // so 10 concurrent runs render in parallel across CPU cores.
        let mut rendered_png: Option<Vec<u8>> = None;
        if let Some(dir) = self.data_dir.as_deref() {
            let press_arc = {
                let mut press_guard = self
                    .press
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if press_guard.is_none()
                    && let Ok(opened) = Press::open(dir)
                {
                    *press_guard = Some(Arc::new(opened));
                }
                press_guard.clone()
            };
            if let Some(press) = press_arc
                && let Ok((published, png)) = publish_proof_card(&press, &card)
            {
                card.preview_kind = "ui_pressing".to_string();
                card.pressing_id = Some(published.id.to_string());
                card.pressing_url =
                    Some(format!("/api/walkaway/runs/{}/proof-card.html", handle.id));
                rendered_png = Some(png);
            }
        }

        {
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            inner.proof_card = Some(card.clone());
            inner.cached_png = rendered_png;
            inner.updated_ms = now_ms();
        }

        self.record_and_emit(RunEvent::ProofCardReady {
            run_id: handle.id.clone(),
            seq: handle.next_seq(),
            timestamp_ms: now_ms(),
            proof_card: card,
        });
    }
}
