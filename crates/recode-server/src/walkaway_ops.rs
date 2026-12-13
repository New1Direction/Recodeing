//! Walk Away run operations: monotonic cap-bump & checkpoint resume, scoped overrides,
//! One-Button Finish Line, Climb Race Mode scoring/winner selection, Proof Card publishing,
//! and bounded telemetry ingestion.

use super::egress_proxy::EgressProxyHandle;
use super::exec::FixtureConfig;
use super::git::{
    FinishLineRequest, FinishLineResult, build_finish_receipt, collect_worktree_diff,
    execute_finish_line, prune_worktree,
};
use super::handle::{
    MAX_AUDIT_ENTRIES, MAX_RING_BYTES, MAX_RING_LINES, TranscriptLine, WalkAwayRunHandle,
    WalkAwayRunView, now_ms,
};
use super::runtime::WalkAwayManager;
use recode_core::walkaway::{
    ClimbArmScore, EgressAuditEntry, OverrideScope, PROOF_CARD_CONTRACT, PolicyVerdict,
    ProofCardPayload, RaceComparisonPayload, RunEvent, SpendFuseState, WalkAwayRunState,
    normalize_host_pattern,
};
use recode_gate::telemetry::apply_scoped_override;
use recode_press::Press;
use recode_press::proof_card::{publish_proof_card, redact_proof_card};
use std::sync::Arc;

impl WalkAwayManager {
    /// Bump the authoritative `recode-kernel` hard cap and resume a `FUSE_BLOWN` run cleanly
    /// from its `recode-store` checkpoint in the exact same worktree.
    pub async fn bump_cap_and_resume(
        self: &Arc<Self>,
        run_id: &str,
        new_cap_micro_usd: u64,
        override_fixture: Option<FixtureConfig>,
    ) -> Result<WalkAwayRunView, String> {
        let handle = self
            .find_handle(run_id)
            .ok_or_else(|| format!("unknown run `{run_id}`"))?;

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
        {
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            inner.state = WalkAwayRunState::Resumed;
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

        let view = handle.view();
        self.spawn_execution_task(handle, proxy, fixture);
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
            &handle.worktree_path,
            &handle.branch,
            handle.base_commit.as_deref(),
            default_commit,
            default_pr_title,
            default_pr_body,
            req,
        )
    }

    /// Climb Race Mode: pick a winning arm and cleanly discard/prune all losing worktrees.
    pub fn pick_race_winner(&self, winner_run_id: &str) -> Result<WalkAwayRunView, String> {
        let winner = self
            .find_handle(winner_run_id)
            .ok_or_else(|| format!("unknown run `{winner_run_id}`"))?;
        let race_id = winner
            .race_id
            .clone()
            .ok_or_else(|| format!("run `{winner_run_id}` is not part of a Race Mode group"))?;

        let siblings: Vec<Arc<WalkAwayRunHandle>> = {
            let guard = self
                .runs
                .read()
                .unwrap_or_else(|poison| poison.into_inner());
            guard
                .values()
                .filter(|h| h.race_id.as_deref() == Some(race_id.as_str()))
                .cloned()
                .collect()
        };

        let mut discarded = Vec::new();
        for arm in &siblings {
            if arm.id != winner_run_id {
                discarded.push(arm.id.clone());
                let _ = self.archive_and_prune(&arm.id);
            }
        }

        {
            let mut inner = winner
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(race) = inner.race.as_mut() {
                race.winner_run_id = Some(winner_run_id.to_string());
                race.discarded_run_ids = discarded;
                for arm in &mut race.arms {
                    arm.winner = arm.run_id == winner_run_id;
                }
            }
            inner.updated_ms = now_ms();
        }

        self.assemble_and_publish_proof_card(&winner);
        self.persist_run(&winner, false);
        Ok(winner.view())
    }

    /// Archive a run, stop its proxy, and explicitly prune its isolated Git worktree.
    pub fn archive_and_prune(&self, run_id: &str) -> Result<bool, String> {
        let removed = {
            let mut runs = self
                .runs
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            runs.remove(run_id)
        };
        let Some(handle) = removed else {
            return Ok(false);
        };
        handle.cancel();
        {
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(proxy) = inner.proxy.take() {
                proxy.shutdown();
            }
        }
        let _ = prune_worktree(
            &handle.project_root,
            &handle.worktree_path,
            &handle.branch,
            true,
        );
        self.persist_run(&handle, true);
        let guard = self
            .store
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(store) = guard.as_ref() {
            let _ = store.archive_walkaway_run(run_id);
        }
        Ok(true)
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

    pub(crate) fn recompute_race_scores(&self, race_id: &str) {
        let siblings: Vec<Arc<WalkAwayRunHandle>> = {
            let guard = self
                .runs
                .read()
                .unwrap_or_else(|poison| poison.into_inner());
            guard
                .values()
                .filter(|h| h.race_id.as_deref() == Some(race_id))
                .cloned()
                .collect()
        };
        if siblings.is_empty() {
            return;
        }

        let mut arms = Vec::new();
        for arm in &siblings {
            let diff = collect_worktree_diff(&arm.worktree_path, arm.base_commit.as_deref());
            let fuse = arm.snapshot_fuse(None);
            let inner = arm
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let duration_ms = inner.updated_ms.saturating_sub(arm.created_ms);
            arms.push(ClimbArmScore {
                run_id: arm.id.clone(),
                provider: arm.provider.clone(),
                model: arm.model.clone(),
                branch: arm.branch.clone(),
                worktree_path: arm.worktree_path.to_string_lossy().to_string(),
                climb_score: inner.climb_score,
                tests_passed: inner.tests_passed,
                tests_failed: inner.tests_failed,
                duration_ms,
                spent_micro_usd: fuse.spent_micro_usd,
                diff_files: diff.changed_files.len() as u64,
                diff_added: diff.added,
                diff_removed: diff.removed,
                egress_allowed: inner.egress_allowed,
                egress_blocked: inner.egress_blocked,
                winner: false,
            });
        }

        arms.sort_by(|a, b| {
            b.climb_score
                .unwrap_or(-1.0)
                .total_cmp(&a.climb_score.unwrap_or(-1.0))
                .then_with(|| a.duration_ms.cmp(&b.duration_ms))
        });

        let winner_id = arms
            .first()
            .filter(|a| a.climb_score.is_some())
            .map(|a| a.run_id.clone());
        if let Some(ref w) = winner_id {
            for arm in &mut arms {
                arm.winner = arm.run_id == *w;
            }
        }

        let cost_delta = if arms.len() >= 2 {
            match (arms[0].spent_micro_usd, arms[1].spent_micro_usd) {
                (Some(a), Some(b)) => Some((a as i64) - (b as i64)),
                _ => None,
            }
        } else {
            None
        };
        let latency_delta = if arms.len() >= 2 {
            Some((arms[0].duration_ms as i64) - (arms[1].duration_ms as i64))
        } else {
            None
        };

        let payload = RaceComparisonPayload {
            race_id: race_id.to_string(),
            arms,
            cost_delta_micro_usd: cost_delta,
            latency_delta_ms: latency_delta,
            winner_run_id: winner_id,
            discarded_run_ids: Vec::new(),
        };

        for arm in &siblings {
            {
                let mut inner = arm
                    .inner
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                inner.race = Some(payload.clone());
                inner.updated_ms = now_ms();
            }
            self.record_and_emit(RunEvent::RaceScored {
                run_id: arm.id.clone(),
                seq: arm.next_seq(),
                timestamp_ms: now_ms(),
                race: payload.clone(),
            });
            self.assemble_and_publish_proof_card(arm);
            self.persist_run(arm, false);
        }
    }

    pub(crate) fn assemble_and_publish_proof_card(&self, handle: &Arc<WalkAwayRunHandle>) {
        let diff = collect_worktree_diff(&handle.worktree_path, handle.base_commit.as_deref());
        let fuse = handle.snapshot_fuse(None);
        let (
            state,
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

        if let Some(dir) = self.data_dir.as_deref()
            && let Ok(press) = Press::open(dir)
            && let Ok((published, _png)) = publish_proof_card(&press, &card)
        {
            card.preview_kind = "ui_pressing".to_string();
            card.pressing_id = Some(published.id.to_string());
            card.pressing_url = Some(format!("/api/walkaway/runs/{}/proof-card.html", handle.id));
        }

        {
            let mut inner = handle
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            inner.proof_card = Some(card.clone());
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
