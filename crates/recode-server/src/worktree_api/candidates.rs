//! Candidates: attempts in worktrees of their own, and choosing the best of several.

use super::git::{
    Changes, apply_worktree_branch_snapshot, cleanup_temp_worktree, read_worktree_diff_detail,
};
use super::run::{end_thread, ended_by_stop, reviewed, settled_status};
use super::verify::{check_for, run_verify_step};
use super::worker::execute_worker_command;
use super::{
    ArmTempWorktree, AttemptSummary, CandidateArmConfig, ThreadRunContext, WorkerExecConfig,
    now_ms, random_short_id, update_thread_record,
};
use crate::project_fs::create_project_dir;
use crate::stop_signal::StopSignal;
use crate::worktree_commit::{OWN_NAME, commit_all};
use crate::worktree_list;
use recode_tape::preference::{
    CandidateTrace, PREFERENCE_SCHEMA, PreferencePair, append_preference_pair, audit_diff_hygiene,
    count_critical_findings, make_pair_id, rank_candidates, repo_fingerprint_for,
};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Semaphore;

pub(super) async fn verify_attempt(
    work_dir: &Path,
    project: &Path,
    asked: Option<&str>,
    changed_files: &[String],
    worker_ok: bool,
    output_text: &str,
    stop: &StopSignal,
) -> (String, Option<i32>, String, String) {
    if worker_ok {
        let check = check_for(asked, work_dir, project, changed_files);
        run_verify_step(work_dir, check.as_deref(), changed_files, Some(stop)).await
    } else {
        (
            "failed".to_string(),
            None,
            output_text.to_string(),
            asked.unwrap_or("worker").to_string(),
        )
    }
}

/// Whether a worker succeeded, its output, and its changes. When Git cannot tell the changes, they can be neither
/// checked nor merged, so that is a failure as well.
pub(super) fn result_of_worker(
    ended: Result<(bool, Option<i32>, String), String>,
    changes: Result<Changes, String>,
) -> (bool, String, Changes) {
    let (worker_ok, output) = match ended {
        Ok((ok, _, tail)) => (ok, tail),
        Err(err) => (false, err),
    };
    match changes {
        Ok(changes) => (worker_ok, output, changes),
        Err(why) => {
            let reason = format!("Git cannot tell what was changed: {why}");
            (
                false,
                with_reason(Some(&reason), &output),
                Changes::default(),
            )
        }
    }
}

pub(super) async fn run_isolated_candidate_arm(
    cfg: CandidateArmConfig,
) -> Result<ArmTempWorktree, String> {
    let CandidateArmConfig {
        project: ctx_project,
        exe: ctx_exe,
        prompt,
        label,
        access,
        provider,
        model,
        verify_cmd,
        base_commit,
        stop,
    } = cfg;
    let short = random_short_id();
    let arm_branch = format!("recode/cand-{short}");
    let no_worktree = |why| format!("Could not create candidate worktree `{arm_branch}`: {why}");
    let worktrees = create_project_dir(&ctx_project, Path::new(worktree_list::IN_PROJECT));
    let worktrees = worktrees.map_err(no_worktree)?;
    let arm_dir = worktrees.join(format!("cand-{short}"));
    let added = worktree_list::add(&ctx_project, &arm_branch, &arm_dir, &base_commit).await;
    added.map_err(no_worktree)?;

    let started = Instant::now();
    let model_name = model.clone().unwrap_or_else(|| "default".to_string());
    let exec_res = execute_worker_command(WorkerExecConfig {
        exe: &ctx_exe,
        work_dir: &arm_dir,
        prompt: &prompt,
        access: access.for_a_worker(),
        provider: provider.as_deref(),
        model: model.as_deref(),
        max_requests: "12",
        stop: &stop,
    })
    .await;

    let changes = read_worktree_diff_detail(&ctx_project, &arm_dir, Some(&base_commit)).await;
    let (worker_ok, output_text, changes) = result_of_worker(exec_res, changes);
    let (changed_files, diff, _files, diff_added, diff_removed) = changes;
    let findings = audit_diff_hygiene(&diff, &changed_files);
    let (v_status, v_code, v_out, v_cmd_used) = verify_attempt(
        &arm_dir,
        &ctx_project,
        verify_cmd.as_deref(),
        &changed_files,
        worker_ok,
        &output_text,
        &stop,
    )
    .await;
    let elapsed_ms = started.elapsed().as_millis() as u64;

    let trace = CandidateTrace {
        label: label.clone(),
        provider,
        model: Some(model_name.clone()),
        diff,
        changed_files,
        diff_added,
        diff_removed,
        verify_ok: v_status == "passed",
        verify_skipped: v_status == "skipped",
        verify_exit_code: v_code,
        verify_output: v_out,
        elapsed_ms,
        output_excerpt: output_text,
        review_findings: findings,
    };

    Ok(ArmTempWorktree {
        label,
        model_name,
        trace,
        wt_dir: arm_dir,
        branch: arm_branch,
        verify_status: v_status,
        verify_cmd_used: v_cmd_used,
        worker_ok,
    })
}

/// Runs the candidates at the same time and takes the best one over. `false` when none came to an end.
pub(super) async fn run_best_of_n(ctx: &ThreadRunContext, exe: &Path, base_sha: &str) -> bool {
    let ThreadRunContext {
        manager,
        id,
        project_root,
        work_dir,
        ..
    } = ctx;
    let arms = run_candidates(ctx, exe, base_sha).await;
    if ended_by_stop(ctx) {
        keep_checked(ctx, &arms).await;
        return true;
    }
    if arms.is_empty() {
        return false;
    }
    let traces: Vec<CandidateTrace> = arms.iter().map(|a| a.trace.clone()).collect();
    let order = rank_candidates(&traces);
    let winner_idx = order[0];
    let not_taken_over = take_over(project_root, work_dir, &arms[winner_idx], base_sha)
        .await
        .err();
    let is_kept = not_taken_over.is_some();
    let pairs_recorded = record_best_of_n(ctx, &arms, &order);
    let winner_trace = &arms[winner_idx].trace;
    let review = reviewed(
        ctx,
        exe,
        &arms[winner_idx].verify_status,
        &winner_trace.diff,
        winner_trace.review_findings.clone(),
    )
    .await;
    let w_files = winner_trace.changed_files.len() as u64;
    let final_status = if is_kept {
        "failed"
    } else {
        settled_status(
            arms[winner_idx].worker_ok,
            &arms[winner_idx].verify_status,
            &review,
            w_files,
        )
    };
    if let Ok(mut guard) = manager.candidate_traces.lock() {
        guard.insert(id.clone(), traces);
    }
    update_thread_record(manager, id, |t| {
        t.verify_status = arms[winner_idx].verify_status.clone();
        t.verify_output = arms[winner_idx].trace.verify_output.clone();
        if !arms[winner_idx].verify_cmd_used.is_empty() {
            t.verify_command = Some(arms[winner_idx].verify_cmd_used.clone());
        }
        t.review_status = review.status().to_string();
        t.attempts = summaries_of(&arms, winner_idx);
        t.preference_pairs_recorded = pairs_recorded;
        t.diff_files = w_files;
        t.diff_added = winner_trace.diff_added;
        t.diff_removed = winner_trace.diff_removed;
        let output = review.with_gap(&winner_trace.output_excerpt);
        t.output_tail = with_reason(not_taken_over.as_deref(), &output);
        t.review_findings = review.findings;
        end_thread(t, &ctx.stop, final_status, not_taken_over);
    });
    for (idx, arm) in arms.iter().enumerate() {
        if idx != winner_idx || !is_kept {
            cleanup_temp_worktree(project_root, &arm.wt_dir, &arm.branch).await;
        }
    }
    true
}

/// Leaves only the branches of the attempts that had passed their check when the thread was stopped: that is work
/// that was paid for and is good. The thread says where it is.
async fn keep_checked(ctx: &ThreadRunContext, arms: &[ArmTempWorktree]) {
    // Who deletes a thread wants nothing of it any more.
    let is_deleted = !ctx.manager.snapshot().iter().any(|t| t.id == ctx.id);
    let mut kept = Vec::new();
    for arm in arms {
        if is_deleted || !arm.has_checked_work() {
            cleanup_temp_worktree(&ctx.project_root, &arm.wt_dir, &arm.branch).await;
        } else {
            kept.push(keep_branch(&ctx.project_root, arm).await);
        }
    }
    if kept.is_empty() {
        return;
    }
    let reason = format!(
        "Stopped by user. What had passed its check by then is kept: {}.",
        kept.join("; ")
    );
    update_thread_record(&ctx.manager, &ctx.id, |t| {
        t.output_tail = with_reason(Some(&reason), &t.output_tail);
        t.error = Some(reason);
    });
}

/// Commits what `arm` made on its branch and removes only its folder. Where the work is now.
async fn keep_branch(project: &Path, arm: &ArmTempWorktree) -> String {
    let ArmTempWorktree {
        label,
        wt_dir,
        branch,
        ..
    } = arm;
    let folder = wt_dir.to_string_lossy();
    let message = "recode: an attempt that was finished when its thread was stopped";
    if let Err(why) = commit_all(project, wt_dir, branch, OWN_NAME, message).await {
        return format!("`{label}` in {folder}, because {why}");
    }
    match worktree_list::remove(project, wt_dir).await {
        Ok(()) => format!("`{label}` on branch `{branch}`"),
        Err(why) => format!(
            "`{label}` on branch `{branch}`, with its folder {folder}, which Git did not remove: {why}"
        ),
    }
}

/// Puts the best attempt into the thread's worktree. An `Err` is what the person reads when that did not succeed.
/// The attempt's worktree is the only place with its work then, and must stay.
pub(super) async fn take_over(
    project: &Path,
    work_dir: &Path,
    best: &ArmTempWorktree,
    base_sha: &str,
) -> Result<(), String> {
    apply_worktree_branch_snapshot(project, work_dir, &best.wt_dir, &best.branch, base_sha)
        .await
        .map_err(|why| {
            format!(
                "The best attempt (`{}`) is not in this thread's worktree: {why}. It is kept in {} (branch `{}`).",
                best.label,
                best.wt_dir.display(),
                best.branch
            )
        })
}

/// What a card shows: the page shows a thread's error only when there is no output.
pub(super) fn with_reason(reason: Option<&str>, output: &str) -> String {
    reason.map_or_else(
        || output.to_owned(),
        |reason| format!("{reason}\n\n{output}"),
    )
}

fn summaries_of(arms: &[ArmTempWorktree], winner_idx: usize) -> Vec<AttemptSummary> {
    arms.iter()
        .enumerate()
        .map(|(i, a)| AttemptSummary {
            label: a.label.clone(),
            model: a.model_name.clone(),
            verify_ok: a.trace.verify_ok,
            verify_skipped: a.trace.verify_skipped,
            verify_exit_code: a.trace.verify_exit_code,
            diff_files: a.trace.changed_files.len() as u64,
            diff_added: a.trace.diff_added,
            diff_removed: a.trace.diff_removed,
            elapsed_ms: a.trace.elapsed_ms,
            winner: i == winner_idx,
            critical_findings: count_critical_findings(&a.trace.review_findings),
        })
        .collect()
}

async fn run_candidates(
    ctx: &ThreadRunContext,
    exe: &Path,
    base_sha: &str,
) -> Vec<ArmTempWorktree> {
    let ThreadRunContext {
        prompt,
        project_root,
        access,
        provider,
        model,
        verify_command,
        fast_model,
        strong_model,
        stop,
        candidates,
        ..
    } = ctx;
    let n = usize::from((*candidates).clamp(2, 4));
    let sem = Arc::new(Semaphore::new(n.min(3)));
    let mut handles = Vec::with_capacity(n);
    for i in 0..n {
        let permit = Arc::clone(&sem);
        let p_root = project_root.clone();
        let exe_c = exe.to_path_buf();
        let prompt_c = prompt.clone();
        let label = format!("cand-{}", i + 1);
        let access = Arc::clone(access);
        let prov_c = provider.clone();
        let m_c = if i == 0 && fast_model.is_some() {
            fast_model.clone()
        } else if i > 0 && strong_model.is_some() {
            strong_model.clone()
        } else {
            model.clone()
        };
        let v_c = verify_command.clone();
        let base_c = base_sha.to_string();
        let stop = Arc::clone(stop);
        handles.push(tokio::spawn(async move {
            let _p = permit
                .acquire_owned()
                .await
                .map_err(|e| format!("Candidate semaphore error: {e}"))?;
            run_isolated_candidate_arm(CandidateArmConfig {
                project: p_root,
                exe: exe_c,
                prompt: prompt_c,
                label,
                access,
                provider: prov_c,
                model: m_c,
                verify_cmd: v_c,
                base_commit: base_c,
                stop,
            })
            .await
        }));
    }

    let mut arms = Vec::new();
    for h in handles {
        if let Ok(Ok(arm)) = h.await {
            arms.push(arm);
        }
    }
    arms
}

fn record_best_of_n(ctx: &ThreadRunContext, arms: &[ArmTempWorktree], order: &[usize]) -> usize {
    let ThreadRunContext {
        id,
        prompt,
        project_root,
        pref_dir,
        ..
    } = ctx;
    let winner_idx = order[0];
    let mut pairs_recorded = 0usize;
    if let Some(pdir) = pref_dir {
        let fp = repo_fingerprint_for(project_root);
        let now = now_ms();
        for (ord, &l_idx) in order.iter().skip(1).enumerate().take(2) {
            let w = &arms[winner_idx].trace;
            let l = &arms[l_idx].trace;
            if w.is_proven_better_than(l) {
                let pair = PreferencePair {
                    schema: PREFERENCE_SCHEMA.to_string(),
                    id: make_pair_id(&format!("{id}:bon:{ord}"), now + ord as u64),
                    created_ms: now,
                    source: "best_of_n".to_string(),
                    prompt: prompt.clone(),
                    repo_fingerprint: fp.clone(),
                    verify_command: arms[winner_idx].verify_cmd_used.clone(),
                    chosen: w.clone(),
                    rejected: l.clone(),
                    human_verdict: None,
                };
                if append_preference_pair(pdir, &pair).is_ok() {
                    pairs_recorded += 1;
                }
            }
        }
    }
    pairs_recorded
}
