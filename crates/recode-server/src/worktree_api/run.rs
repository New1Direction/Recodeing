//! A thread's run, from the first attempt to a result that a person can review.

use super::candidates::{
    result_of_worker, run_best_of_n, run_isolated_candidate_arm, take_over, verify_attempt,
    with_reason,
};
use super::git::{cleanup_temp_worktree, read_worktree_diff_detail};
use super::verify::run_verify_step;
use super::worker::{execute_worker_command, has_live_api_key, run_adversarial_llm_review};
use super::{
    AttemptSummary, CandidateArmConfig, MAX_OUTPUT_BYTES, ThreadRunContext, WorkerExecConfig,
    WorktreeThread, bounded_tail, derive_title, now_ms, update_thread_record,
};
use crate::stop_signal::StopSignal;
use recode_tape::preference::{
    CandidateTrace, PREFERENCE_SCHEMA, PreferencePair, ReviewFinding, append_preference_pair,
    audit_diff_hygiene, count_critical_findings, make_pair_id, rank_candidates,
    repo_fingerprint_for, truncate_utf8_bytes,
};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) async fn run_thread_task(ctx: ThreadRunContext) {
    if ctx.live_mode
        && has_live_api_key()
        && let Ok(exe) = std::env::current_exe()
    {
        if ctx.strategy == "best_of_n"
            && ctx.isolated_worktree
            && let Some(ref base_sha) = ctx.base_commit
            && run_best_of_n(&ctx, &exe, base_sha).await
        {
            return;
        }

        run_attempt(&ctx, &exe).await;
        return;
    }

    run_demo(&ctx).await;
}

struct Attempt {
    worker_ok: bool,
    verify_status: String,
    verify_output: String,
    findings: Vec<ReviewFinding>,
    output_tail: String,
    diff: String,
    files: u64,
    added: u64,
    removed: u64,
    /// Why a better attempt is not in the thread's worktree.
    not_taken_over: Option<String>,
}

/// The attempt in the thread's own worktree, with the command that checked it. `None` when the thread was stopped.
async fn first_attempt(
    ctx: &ThreadRunContext,
    exe: &Path,
) -> Option<(Attempt, CandidateTrace, String)> {
    let ThreadRunContext {
        prompt,
        project_root,
        work_dir,
        base_commit,
        access,
        provider,
        model,
        verify_command,
        fast_model,
        stop,
        strategy,
        ..
    } = ctx;
    let primary_model = if strategy == "cascade" {
        fast_model.clone().or_else(|| model.clone())
    } else {
        model.clone()
    };
    let started_fast = Instant::now();
    let exec_res = execute_worker_command(WorkerExecConfig {
        exe,
        work_dir,
        prompt,
        access: access.for_a_worker(),
        provider: provider.as_deref(),
        model: primary_model.as_deref(),
        max_requests: "12",
        stop,
    })
    .await;
    if ended_by_stop(ctx) {
        return None;
    }
    let changes = read_worktree_diff_detail(project_root, work_dir, base_commit.as_deref()).await;
    let (worker_ok, output_text, changes) = result_of_worker(exec_res, changes);
    let (changed_files, diff, files, diff_added, diff_removed) = changes;
    let findings = audit_diff_hygiene(&diff, &changed_files);
    let (verify_status, verify_code, verify_output, verify_cmd_used) = verify_attempt(
        work_dir,
        project_root,
        verify_command.as_deref(),
        &changed_files,
        worker_ok,
        &output_text,
        stop,
    )
    .await;
    if ended_by_stop(ctx) {
        return None;
    }
    let trace = CandidateTrace {
        label: if strategy == "cascade" {
            "fast".to_string()
        } else {
            "worker".to_string()
        },
        provider: provider.clone(),
        model: primary_model
            .clone()
            .or_else(|| Some("default".to_string())),
        diff: diff.clone(),
        changed_files: changed_files.clone(),
        diff_added,
        diff_removed,
        verify_ok: verify_status == "passed",
        verify_skipped: verify_status == "skipped",
        verify_exit_code: verify_code,
        verify_output: verify_output.clone(),
        elapsed_ms: started_fast.elapsed().as_millis() as u64,
        output_excerpt: output_text.clone(),
        review_findings: findings.clone(),
    };

    let attempt = Attempt {
        worker_ok,
        verify_status,
        verify_output,
        findings,
        output_tail: output_text,
        diff,
        files,
        added: diff_added,
        removed: diff_removed,
        not_taken_over: None,
    };

    Some((attempt, trace, verify_cmd_used))
}

/// Whether the person stopped the thread, which its card says from then on.
pub(super) fn ended_by_stop(ctx: &ThreadRunContext) -> bool {
    let is_stopped = ctx.stop.is_stopped();
    if is_stopped {
        update_thread_record(&ctx.manager, &ctx.id, |t| {
            t.status = "cancelled".to_string();
            t.error = Some("Stopped by user".to_string());
        });
    }
    is_stopped
}

/// Single OR Speculative Verified Cascade inside `work_dir`
pub(super) async fn run_attempt(ctx: &ThreadRunContext, exe: &Path) {
    let Some((mut attempt, trace, verify_cmd_used)) = first_attempt(ctx, exe).await else {
        return;
    };
    let mut traces = vec![trace];
    let (winner_idx, pairs_recorded) = if ctx.strategy == "cascade"
        && ctx.isolated_worktree
        && let Some(ref base_sha) = ctx.base_commit
        && (!attempt.worker_ok
            || attempt.verify_status == "failed"
            || count_critical_findings(&attempt.findings) > 0)
    {
        escalate(
            ctx,
            exe,
            base_sha,
            &mut attempt,
            &mut traces,
            &verify_cmd_used,
        )
        .await
    } else {
        (0, 0)
    };
    // Where a better attempt was kept is worth more to know than that this ended early.
    if attempt.not_taken_over.is_none() && ended_by_stop(ctx) {
        return;
    }

    let findings = std::mem::take(&mut attempt.findings);
    let review = reviewed(ctx, exe, &attempt.verify_status, &attempt.diff, findings).await;

    record_attempt(
        ctx,
        attempt,
        review,
        traces,
        winner_idx,
        pairs_recorded,
        verify_cmd_used,
    );
}

fn record_attempt(
    ctx: &ThreadRunContext,
    attempt: Attempt,
    review: Review,
    traces: Vec<CandidateTrace>,
    winner_idx: usize,
    pairs_recorded: usize,
    verify_cmd_used: String,
) {
    let ThreadRunContext { manager, id, .. } = ctx;
    let summaries: Vec<AttemptSummary> = traces
        .iter()
        .enumerate()
        .map(|(i, tr)| AttemptSummary {
            label: tr.label.clone(),
            model: tr.model.clone().unwrap_or_else(|| "default".to_string()),
            verify_ok: tr.verify_ok,
            verify_skipped: tr.verify_skipped,
            verify_exit_code: tr.verify_exit_code,
            diff_files: tr.changed_files.len() as u64,
            diff_added: tr.diff_added,
            diff_removed: tr.diff_removed,
            elapsed_ms: tr.elapsed_ms,
            winner: i == winner_idx,
            critical_findings: count_critical_findings(&tr.review_findings),
        })
        .collect();
    let final_status = if attempt.not_taken_over.is_some() {
        "failed"
    } else {
        settled_status(
            attempt.worker_ok,
            &attempt.verify_status,
            &review,
            attempt.files,
        )
    };
    if let Ok(mut guard) = manager.candidate_traces.lock() {
        guard.insert(id.clone(), traces);
    }
    update_thread_record(manager, id, |t| {
        t.verify_status = attempt.verify_status;
        t.verify_output = attempt.verify_output;
        if !verify_cmd_used.is_empty() {
            t.verify_command = Some(verify_cmd_used);
        }
        t.review_status = review.status().to_string();
        t.attempts = summaries;
        t.preference_pairs_recorded = pairs_recorded;
        t.diff_files = attempt.files;
        t.diff_added = attempt.added;
        t.diff_removed = attempt.removed;
        let output = if attempt.output_tail.is_empty() {
            "Thread finished cleanly."
        } else {
            &attempt.output_tail
        };
        let output = review.with_gap(output);
        t.output_tail = with_reason(attempt.not_taken_over.as_deref(), &output);
        t.review_findings = review.findings;
        t.model_findings = review.by_model;
        let failed = (!attempt.worker_ok).then(|| "Worker reported failure".to_string());
        let error = attempt.not_taken_over.or(failed);
        end_thread(t, &ctx.stop, final_status, error);
    });
}

/// Tries again with the strong model. `attempt` becomes its result when that is the better one. Returns which of the
/// `traces` won, and how many preference pairs were recorded.
async fn escalate(
    ctx: &ThreadRunContext,
    exe: &Path,
    base_sha: &str,
    attempt: &mut Attempt,
    traces: &mut Vec<CandidateTrace>,
    verify_cmd_used: &str,
) -> (usize, usize) {
    let ThreadRunContext {
        manager,
        id,
        prompt,
        project_root,
        work_dir,
        access,
        provider,
        model,
        verify_command,
        strong_model,
        pref_dir,
        stop,
        ..
    } = ctx;
    let mut winner_idx = 0usize;
    let mut pairs_recorded = 0usize;
    update_thread_record(manager, id, |t| {
        t.output_tail = "Fast arm failed verification; escalating to strong model…".to_string();
    });
    let esc_prompt = format!(
        "{prompt}\n\n[Cascade Escalation — fast attempt failed verification ({verify_cmd_used})]\nFailure:\n```\n{}\n```",
        truncate_utf8_bytes(&attempt.verify_output, 3072)
    );
    if let Ok(strong_arm) = run_isolated_candidate_arm(CandidateArmConfig {
        project: project_root.clone(),
        exe: exe.to_path_buf(),
        prompt: esc_prompt,
        label: "strong".to_string(),
        access: Arc::clone(access),
        provider: provider.clone(),
        model: strong_model.clone().or_else(|| model.clone()),
        verify_cmd: verify_command.clone(),
        base_commit: base_sha.to_string(),
        stop: Arc::clone(stop),
    })
    .await
    {
        traces.push(strong_arm.trace.clone());
        let order = rank_candidates(traces);
        winner_idx = order[0];
        if winner_idx == 1 {
            attempt.not_taken_over = take_over(project_root, work_dir, &strong_arm, base_sha)
                .await
                .err();
        }
        let is_kept = attempt.not_taken_over.is_some();
        if winner_idx == 1 && !is_kept {
            attempt.worker_ok = strong_arm.worker_ok;
            attempt.verify_status = strong_arm.verify_status.clone();
            attempt.verify_output = strong_arm.trace.verify_output.clone();
            attempt.findings = strong_arm.trace.review_findings.clone();
            attempt.diff = strong_arm.trace.diff.clone();
            attempt.files = strong_arm.trace.changed_files.len() as u64;
            attempt.added = strong_arm.trace.diff_added;
            attempt.removed = strong_arm.trace.diff_removed;
            attempt.output_tail = strong_arm.trace.output_excerpt.clone();
        }
        if let Some(pdir) = pref_dir
            && traces[winner_idx].is_proven_better_than(&traces[1 - winner_idx])
        {
            let now = now_ms();
            let pair = PreferencePair {
                schema: PREFERENCE_SCHEMA.to_string(),
                id: make_pair_id(&format!("{id}:cascade"), now),
                created_ms: now,
                source: "cascade_escalation".to_string(),
                prompt: prompt.clone(),
                repo_fingerprint: repo_fingerprint_for(project_root),
                verify_command: verify_cmd_used.to_string(),
                chosen: traces[winner_idx].clone(),
                rejected: traces[1 - winner_idx].clone(),
                human_verdict: None,
            };
            if append_preference_pair(pdir, &pair).is_ok() {
                pairs_recorded += 1;
            }
        }
        if !is_kept {
            cleanup_temp_worktree(project_root, &strong_arm.wt_dir, &strong_arm.branch).await;
        }
    }
    (winner_idx, pairs_recorded)
}

/// What is known about the quality of a diff.
pub(super) struct Review {
    pub(super) findings: Vec<ReviewFinding>,
    /// Those of them that a model found.
    by_model: Vec<ReviewFinding>,
    /// Why a model did not review it, although it was to.
    missing: Option<String>,
}

impl Review {
    /// The review by rules alone.
    pub(super) fn by_rules(findings: Vec<ReviewFinding>) -> Self {
        Self {
            findings,
            by_model: Vec::new(),
            missing: None,
        }
    }

    pub(super) fn status(&self) -> &'static str {
        if count_critical_findings(&self.findings) > 0 {
            "flagged"
        } else if self.missing.is_some() {
            "not_reviewed"
        } else {
            "clean"
        }
    }

    pub(super) fn with_gap(&self, output: &str) -> String {
        let gap = self.missing.as_ref();
        let gap = gap.map(|why| format!("Not reviewed. {why}"));
        with_reason(gap.as_deref(), output)
    }
}

/// Has a model look at a diff that passed its check, when the thread was asked for with that. `findings` are those
/// of the rules.
pub(super) async fn reviewed(
    ctx: &ThreadRunContext,
    exe: &Path,
    verify_status: &str,
    diff: &str,
    findings: Vec<ReviewFinding>,
) -> Review {
    let ThreadRunContext {
        work_dir,
        access,
        provider,
        model,
        strong_model,
        stop,
        adversarial_review,
        ..
    } = ctx;
    let mut review = Review::by_rules(findings);
    if *adversarial_review && verify_status == "passed" && !diff.trim().is_empty() {
        let access = access.for_a_worker();
        let found = run_adversarial_llm_review(
            exe,
            work_dir,
            diff,
            provider.as_deref(),
            strong_model.as_deref().or(model.as_deref()),
            &access,
            stop,
        );
        match found.await {
            Ok(found) => {
                review.findings.extend(found.iter().cloned());
                review.by_model = found;
            }
            Err(why) => review.missing = Some(why),
        }
    }
    review
}

/// Ends a thread as `settled`, or as cancelled when the person stopped it meanwhile. With its record locked: a stop
/// is either seen here, or finds a thread that has ended. A thread that failed still says why.
pub(super) fn end_thread(
    thread: &mut WorktreeThread,
    stop: &StopSignal,
    settled: &str,
    error: Option<String>,
) {
    let is_cancelled = settled != "failed" && stop.is_stopped();
    let end = if is_cancelled { "cancelled" } else { settled };
    thread.status = end.to_string();
    thread.error = match error {
        None if is_cancelled => Some("Stopped by user".to_string()),
        error => error,
    };
}

pub(super) fn settled_status(
    worker_ok: bool,
    verify_status: &str,
    review: &Review,
    files: u64,
) -> &'static str {
    if !worker_ok {
        "failed"
    } else if verify_status == "failed" || review.status() != "clean" {
        "needs_review"
    } else if files > 0 && verify_status == "passed" {
        "verified_ready"
    } else if files > 0 {
        "needs_review"
    } else {
        "done"
    }
}

/// Demo / offline workspace scan + deterministic Stage 2 & Stage 3 checks inside isolated worktree
async fn run_demo(ctx: &ThreadRunContext) {
    let ThreadRunContext {
        manager,
        id,
        prompt,
        project_root,
        work_dir,
        base_commit,
        verify_command,
        stop,
        strategy,
        ..
    } = ctx;
    update_thread_record(manager, id, |t| {
        t.output_tail = format!("Scanning workspace at {}…", work_dir.display());
    });
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_millis(240)) => {},
        _ = stop.stopped() => {
            update_thread_record(manager, id, |t| {
                t.status = "cancelled".to_string();
            });
            return;
        }
    }
    let mut entry_names = Vec::new();
    if let Ok(rd) = fs::read_dir(work_dir) {
        for ent in rd.flatten().take(12) {
            let name = ent.file_name().to_string_lossy().into_owned();
            if !name.starts_with('.') {
                entry_names.push(name);
            }
        }
    }
    entry_names.sort();
    let changes =
        match read_worktree_diff_detail(project_root, work_dir, base_commit.as_deref()).await {
            Ok(changes) => changes,
            Err(why) => {
                update_thread_record(manager, id, |t| {
                    t.output_tail = format!("Git cannot tell what was changed: {why}");
                    t.error = Some(t.output_tail.clone());
                    t.status = "failed".to_string();
                });
                return;
            }
        };
    let (changed_files, diff, files, added, removed) = changes;
    let findings = audit_diff_hygiene(&diff, &changed_files);
    let (verify_status, _vcode, verify_output, verify_cmd_used) = if verify_command.is_some() {
        run_verify_step(
            work_dir,
            verify_command.as_deref(),
            &changed_files,
            Some(stop),
        )
        .await
    } else {
        (
            "skipped".to_string(),
            None,
            "Demo/offline thread ready for inspection.".to_string(),
            String::new(),
        )
    };
    let review = Review::by_rules(findings);
    let final_status = settled_status(true, &verify_status, &review, files);
    let summary = format!(
        "Analyzed worktree (`{}` · strategy: `{strategy}`)\nTop-level entries: {}\nTask prepared: {}\nVerification: `{verify_status}`",
        work_dir.display(),
        if entry_names.is_empty() {
            "(empty workspace)".to_string()
        } else {
            entry_names.join(", ")
        },
        derive_title(prompt)
    );
    update_thread_record(manager, id, |t| {
        t.verify_status = verify_status;
        t.verify_output = verify_output;
        if !verify_cmd_used.is_empty() {
            t.verify_command = Some(verify_cmd_used);
        }
        t.review_status = review.status().to_string();
        t.review_findings = review.findings;
        t.diff_files = files;
        t.diff_added = added;
        t.diff_removed = removed;
        t.output_tail = bounded_tail(&summary, MAX_OUTPUT_BYTES);
        end_thread(t, stop, final_status, None);
    });
}
