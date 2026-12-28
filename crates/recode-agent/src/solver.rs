//! P-vs-NP Speculative Verified Cascade + Parallel Best-of-N Worktree Solver.
//!
//! Runs candidate solutions inside isolated `git worktree` checkouts, verifies every
//! candidate deterministically (tests/checks + diff hygiene audit), ranks survivors,
//! and automatically records DPO/GRPO preference pairs whenever a verified candidate
//! outperforms a failed or noisier attempt.

use crate::worktree::{WorktreeDiff, WorktreeLease};
use recode_gate::programs::{self, RunError};
use recode_tape::preference::{
    CandidateTrace, PREFERENCE_SCHEMA, PreferencePair, append_preference_pair, audit_diff_hygiene,
    count_critical_findings, detect_repo_verify_command, make_pair_id, rank_candidates,
    repo_fingerprint_for, truncate_utf8_bytes,
};
use recode_tape::redact::redact_string;
use recode_tools::HeldFolder;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::process::Command;
use tokio::sync::Semaphore;

const DEFAULT_VERIFY_TIMEOUT_SECS: u64 = 120;
const MAX_STORED_PREF_PAIRS_PER_SOLVE: usize = 3;

/// Strategy used by [`run_solver`].
#[derive(Clone, Debug)]
pub enum SolverStrategy {
    /// Speculative Verified Cascade: run `fast` first; only escalate to `strong` if verification
    /// or critical diff-hygiene checks fail, passing the exact failure trace to `strong`.
    Cascade {
        fast: CandidateSpec,
        strong: CandidateSpec,
    },
    /// Parallel Best-of-N: evaluate `candidates` concurrently in isolated worktrees and pick the
    /// highest-ranked verified candidate.
    BestOfN {
        candidates: Vec<CandidateSpec>,
        max_parallel: usize,
    },
}

/// Specification for one solver candidate arm.
#[derive(Clone, Debug)]
pub struct CandidateSpec {
    pub label: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub prompt_suffix: Option<String>,
}

/// Execution configuration for [`run_solver`].
#[derive(Clone, Debug)]
pub struct SolverConfig {
    pub strategy: SolverStrategy,
    pub verify_command: Option<String>,
    pub verify_timeout_secs: u64,
    pub preferences_dir: Option<PathBuf>,
    pub keep_winner_worktree: bool,
}

/// Output produced by [`run_solver`].
#[derive(Clone, Debug)]
pub struct SolverOutcome {
    pub winner: CandidateTrace,
    pub winner_branch: Option<String>,
    pub winner_worktree: Option<PathBuf>,
    pub attempts: Vec<CandidateTrace>,
    pub escalated: bool,
    pub pairs_recorded: usize,
    pub verify_command: String,
}

struct EvaluatedArm {
    trace: CandidateTrace,
    lease: WorktreeLease,
    verify_cmd_used: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn count_diff_churn(diff: &str) -> (u64, u64) {
    let mut added = 0u64;
    let mut removed = 0u64;
    for line in diff.lines() {
        if line.starts_with('+') && !line.starts_with("+++ ") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("--- ") {
            removed += 1;
        }
    }
    (added, removed)
}

async fn run_verify_command(
    worktree: &Path,
    cmd_text: &str,
    timeout_secs: u64,
) -> (bool, Option<i32>, String) {
    let held = match HeldFolder::open(worktree) {
        Ok(held) => held,
        Err(refused) => return (false, None, refused.to_string()),
    };
    let mut cmd = Command::new("sh");
    cmd.args(["-lc", cmd_text]).current_dir(&held);
    let dur = Duration::from_secs(timeout_secs.clamp(5, 300));
    match programs::output_within(&mut cmd, dur).await {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
                (false, false) => format!("{}\n{}", stdout.trim(), stderr.trim()),
                (false, true) => stdout.trim().to_string(),
                (true, false) => stderr.trim().to_string(),
                (true, true) => String::new(),
            };
            let clean = truncate_utf8_bytes(&redact_string(&combined).0, 6 * 1024);
            (out.status.success(), out.status.code(), clean)
        }
        Err(RunError::Timeout { .. }) => (
            false,
            None,
            format!("Verify command timed out after {}s", dur.as_secs()),
        ),
        Err(RunError::Spawn { .. }) => (
            false,
            None,
            format!("Failed to execute verify command `{cmd_text}`"),
        ),
        Err(err) => (false, None, format!("Verify command error: {err}")),
    }
}

async fn execute_and_verify_arm<F, Fut>(
    root: &Path,
    spec: &CandidateSpec,
    prompt: &str,
    verify_override: Option<&str>,
    verify_timeout_secs: u64,
    run_candidate: &F,
) -> Result<EvaluatedArm, String>
where
    F: Fn(PathBuf, CandidateSpec, String) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<String, String>> + Send + 'static,
{
    let create_root = root.to_path_buf();
    let label = spec.label.clone();
    let lease = tokio::task::spawn_blocking(move || {
        WorktreeLease::create(&create_root, "recode/solve", &label, true)
    })
    .await
    .map_err(|e| format!("Worktree creation task failed: {e}"))?
    .map_err(|e| format!("Failed creating solver worktree: {e}"))?;

    let wt_path = lease.path().to_path_buf();
    let full_prompt = match spec.prompt_suffix.as_deref().map(str::trim) {
        Some(suffix) if !suffix.is_empty() => format!("{prompt}\n\n{suffix}"),
        _ => prompt.to_string(),
    };

    let started = Instant::now();
    let run_res = run_candidate(wt_path.clone(), spec.clone(), full_prompt).await;
    let diff_info: WorktreeDiff = lease.diff_and_status().unwrap_or_default();
    let (diff_added, diff_removed) = count_diff_churn(&diff_info.diff);
    let review_findings = audit_diff_hygiene(&diff_info.diff, &diff_info.changed_files);

    let verify_cmd_opt = verify_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| detect_repo_verify_command(&wt_path, &diff_info.changed_files));

    let verify_skipped = run_res.is_ok() && verify_cmd_opt.is_none();
    let (verify_ok, verify_exit_code, verify_output, output_excerpt, verify_cmd_used) =
        match run_res {
            Ok(agent_out) => {
                if let Some(ref vcmd) = verify_cmd_opt {
                    let (ok, code, vout) =
                        run_verify_command(&wt_path, vcmd, verify_timeout_secs).await;
                    (ok, code, vout, agent_out, vcmd.clone())
                } else {
                    (
                        false,
                        None,
                        "No test command configured or auto-detected; nothing checked this."
                            .to_string(),
                        agent_out,
                        "auto(none)".to_string(),
                    )
                }
            }
            Err(err_msg) => (
                false,
                None,
                format!("Candidate execution failed: {err_msg}"),
                err_msg,
                verify_cmd_opt.unwrap_or_else(|| "auto(none)".to_string()),
            ),
        };

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let trace = CandidateTrace {
        label: spec.label.clone(),
        provider: spec.provider.clone(),
        model: spec.model.clone(),
        diff: diff_info.diff,
        changed_files: diff_info.changed_files,
        diff_added,
        diff_removed,
        verify_ok,
        verify_skipped,
        verify_exit_code,
        verify_output,
        elapsed_ms,
        output_excerpt: truncate_utf8_bytes(&redact_string(&output_excerpt).0, 6 * 1024),
        review_findings,
    };

    Ok(EvaluatedArm {
        trace,
        lease,
        verify_cmd_used,
    })
}

fn build_escalation_prompt(
    original_prompt: &str,
    fast_trace: &CandidateTrace,
    verify_cmd: &str,
) -> String {
    let diff_excerpt = truncate_utf8_bytes(&fast_trace.diff, 4096);
    let err_excerpt = truncate_utf8_bytes(&fast_trace.verify_output, 3072);
    format!(
        "{original_prompt}\n\n\
        [Cascade Escalation Context — Previous fast candidate (`{}`) failed verification]\n\
        Verify command: `{verify_cmd}` (exit {:?})\n\
        Failure trace:\n```\n{err_excerpt}\n```\n\
        Failed diff excerpt:\n```diff\n{diff_excerpt}\n```\n\
        Fix the root cause cleanly on this fresh checkout and ensure `{verify_cmd}` passes.",
        fast_trace.label, fast_trace.verify_exit_code
    )
}

fn candidate_strictly_better(winner: &CandidateTrace, loser: &CandidateTrace) -> bool {
    if winner.is_proven_better_than(loser) {
        return true;
    }
    if winner.stands_level_with(loser) {
        let w_crit = count_critical_findings(&winner.review_findings);
        let l_crit = count_critical_findings(&loser.review_findings);
        if w_crit < l_crit {
            return true;
        }
        let w_non_empty = !winner.changed_files.is_empty() || !winner.diff.trim().is_empty();
        let l_non_empty = !loser.changed_files.is_empty() || !loser.diff.trim().is_empty();
        if w_non_empty && !l_non_empty {
            return true;
        }
    }
    false
}

/// Run either Speculative Verified Cascade or Parallel Best-of-N across isolated git worktrees,
/// verifying outputs deterministically and logging DPO preference pairs on strict wins.
pub async fn run_solver<F, Fut>(
    root: &Path,
    prompt: &str,
    config: SolverConfig,
    run_candidate: F,
) -> Result<SolverOutcome, String>
where
    F: Fn(PathBuf, CandidateSpec, String) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<String, String>> + Send + 'static,
{
    let timeout_secs = if config.verify_timeout_secs == 0 {
        DEFAULT_VERIFY_TIMEOUT_SECS
    } else {
        config.verify_timeout_secs
    };
    let verify_override = config.verify_command.as_deref();
    let repo_fp = repo_fingerprint_for(root);

    let (mut arms, escalated, source_tag) = match &config.strategy {
        SolverStrategy::Cascade { fast, strong } => {
            let fast_arm = execute_and_verify_arm(
                root,
                fast,
                prompt,
                verify_override,
                timeout_secs,
                &run_candidate,
            )
            .await?;

            // Without a check there is no failure to escalate, only a result for a person to judge.
            let fast_clean = (fast_arm.trace.verify_ok || fast_arm.trace.verify_skipped)
                && count_critical_findings(&fast_arm.trace.review_findings) == 0;
            if fast_clean {
                (vec![fast_arm], false, "cascade_escalation")
            } else {
                let esc_prompt =
                    build_escalation_prompt(prompt, &fast_arm.trace, &fast_arm.verify_cmd_used);
                let strong_arm = execute_and_verify_arm(
                    root,
                    strong,
                    &esc_prompt,
                    verify_override,
                    timeout_secs,
                    &run_candidate,
                )
                .await?;
                (vec![fast_arm, strong_arm], true, "cascade_escalation")
            }
        }
        SolverStrategy::BestOfN {
            candidates,
            max_parallel,
        } => {
            if candidates.is_empty() {
                return Err("BestOfN strategy requires at least one candidate".to_string());
            }
            let early_stop = config.preferences_dir.is_none();
            let sem = Arc::new(Semaphore::new((*max_parallel).clamp(1, 4)));
            let mut join_set: tokio::task::JoinSet<Result<EvaluatedArm, String>> =
                tokio::task::JoinSet::new();
            for spec in candidates.iter().take(4) {
                let spec = spec.clone();
                let permit = Arc::clone(&sem);
                let root_buf = root.to_path_buf();
                let prompt_owned = prompt.to_string();
                let verify_owned = config.verify_command.clone();
                let runner = run_candidate.clone();
                join_set.spawn(async move {
                    let _permit = permit
                        .acquire_owned()
                        .await
                        .map_err(|e| format!("Solver semaphore closed: {e}"))?;
                    execute_and_verify_arm(
                        &root_buf,
                        &spec,
                        &prompt_owned,
                        verify_owned.as_deref(),
                        timeout_secs,
                        &runner,
                    )
                    .await
                });
            }
            let mut evaluated = Vec::with_capacity(candidates.len().min(4));
            while let Some(res) = join_set.join_next().await {
                let arm =
                    res.map_err(|e| format!("Solver candidate panicked or cancelled: {e}"))??;
                let clean_win = early_stop
                    && arm.trace.verify_ok
                    && count_critical_findings(&arm.trace.review_findings) == 0;
                evaluated.push(arm);
                if clean_win {
                    join_set.abort_all();
                    break;
                }
            }
            (evaluated, false, "best_of_n")
        }
    };

    let traces: Vec<CandidateTrace> = arms.iter().map(|a| a.trace.clone()).collect();
    let order = rank_candidates(&traces);
    let winner_idx = *order
        .first()
        .ok_or_else(|| "Solver produced zero candidate traces".to_string())?;

    let verify_cmd_used = arms[winner_idx].verify_cmd_used.clone();
    let winner_trace = arms[winner_idx].trace.clone();

    let mut pairs_recorded = 0usize;
    if let Some(pref_dir) = config.preferences_dir.as_deref() {
        let created = now_ms();
        for (pair_ord, &loser_idx) in order.iter().skip(1).enumerate() {
            if pairs_recorded >= MAX_STORED_PREF_PAIRS_PER_SOLVE {
                break;
            }
            let loser_trace = &arms[loser_idx].trace;
            if candidate_strictly_better(&winner_trace, loser_trace) {
                let seed = format!(
                    "{repo_fp}:{source_tag}:{}:{}:{pair_ord}",
                    winner_trace.label, loser_trace.label
                );
                let pair = PreferencePair {
                    schema: PREFERENCE_SCHEMA.to_string(),
                    id: make_pair_id(&seed, created.saturating_add(pair_ord as u64)),
                    created_ms: created,
                    source: source_tag.to_string(),
                    prompt: prompt.to_string(),
                    repo_fingerprint: repo_fp.clone(),
                    verify_command: verify_cmd_used.clone(),
                    chosen: winner_trace.clone(),
                    rejected: loser_trace.clone(),
                    human_verdict: None,
                };
                if append_preference_pair(pref_dir, &pair).is_ok() {
                    pairs_recorded += 1;
                }
            }
        }
    }

    let mut winner_branch = None;
    let mut winner_worktree = None;
    if config.keep_winner_worktree {
        let winner_arm = &mut arms[winner_idx];
        let _ = winner_arm.lease.commit_if_dirty(&format!(
            "solver({}): verified candidate",
            winner_trace.label
        ));
        winner_arm.lease.set_cleanup_on_drop(false);
        winner_branch = Some(winner_arm.lease.branch().to_string());
        winner_worktree = Some(winner_arm.lease.path().to_path_buf());
    }

    let attempts = arms.into_iter().map(|a| a.trace).collect();
    Ok(SolverOutcome {
        winner: winner_trace,
        winner_branch,
        winner_worktree,
        attempts,
        escalated,
        pairs_recorded,
        verify_command: verify_cmd_used,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_tape::preference::read_preference_pairs;
    use std::fs;
    use std::process::Command as StdCommand;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::tempdir;

    /// The commands of another arm can put a link in the place of the folder.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_arm_is_not_checked_behind_a_link() {
        let dir = tempdir().unwrap();
        let (place, other) = (dir.path().join("place"), dir.path().join("other"));
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&other, &place).unwrap();

        let (passed, _, said) = run_verify_command(&place, "touch ran", 20).await;

        assert!(!passed && said.contains("is not where it was"), "{said}");
        assert!(!other.join("ran").exists());
    }

    fn init_py_git_repo() -> tempfile::TempDir {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("calc.py"), "def add(a, b):\n    return a - b\n").unwrap();
        fs::write(
            root.join("test_calc.py"),
            "from calc import add\n\ndef test_add():\n    assert add(2, 3) == 5\n",
        )
        .unwrap();
        let git = |args: &[&str]| {
            let out = StdCommand::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@local"]);
        git(&["config", "user.name", "Tester"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "initial broken calc"]);
        dir
    }

    #[tokio::test]
    async fn cascade_short_circuits_when_fast_candidate_passes_verification() {
        let repo = init_py_git_repo();
        let prefs = tempdir().unwrap();
        let strong_calls = Arc::new(AtomicUsize::new(0));
        let strong_calls_cb = Arc::clone(&strong_calls);

        let outcome = run_solver(
            repo.path(),
            "Fix add(a, b) in calc.py",
            SolverConfig {
                strategy: SolverStrategy::Cascade {
                    fast: CandidateSpec {
                        label: "fast-haiku".to_string(),
                        provider: Some("anthropic".to_string()),
                        model: Some("haiku".to_string()),
                        prompt_suffix: None,
                    },
                    strong: CandidateSpec {
                        label: "strong-opus".to_string(),
                        provider: Some("anthropic".to_string()),
                        model: Some("opus".to_string()),
                        prompt_suffix: None,
                    },
                },
                verify_command: Some(
                    "python3 -B -c \"import test_calc; test_calc.test_add()\"".to_string(),
                ),
                verify_timeout_secs: 30,
                preferences_dir: Some(prefs.path().to_path_buf()),
                keep_winner_worktree: false,
            },
            move |wt, spec, _prompt| {
                let sc = Arc::clone(&strong_calls_cb);
                async move {
                    if spec.label == "strong-opus" {
                        sc.fetch_add(1, Ordering::SeqCst);
                    }
                    fs::write(wt.join("calc.py"), "def add(a, b):\n    return a + b\n")
                        .map_err(|e| e.to_string())?;
                    Ok("Fixed addition".to_string())
                }
            },
        )
        .await
        .unwrap();

        assert!(!outcome.escalated);
        assert_eq!(strong_calls.load(Ordering::SeqCst), 0);
        assert_eq!(outcome.winner.label, "fast-haiku");
        assert!(outcome.winner.verify_ok);
        assert_eq!(outcome.pairs_recorded, 0);
    }

    #[tokio::test]
    async fn cascade_escalates_with_failure_context_and_records_dpo_pair() {
        let repo = init_py_git_repo();
        let prefs = tempdir().unwrap();
        let seen_escalation_prompt = Arc::new(std::sync::Mutex::new(String::new()));
        let prompt_cb = Arc::clone(&seen_escalation_prompt);

        let outcome = run_solver(
            repo.path(),
            "Fix add(a, b) in calc.py",
            SolverConfig {
                strategy: SolverStrategy::Cascade {
                    fast: CandidateSpec {
                        label: "fast-arm".to_string(),
                        provider: None,
                        model: Some("mini".to_string()),
                        prompt_suffix: None,
                    },
                    strong: CandidateSpec {
                        label: "strong-arm".to_string(),
                        provider: None,
                        model: Some("frontier".to_string()),
                        prompt_suffix: None,
                    },
                },
                verify_command: Some(
                    "python3 -B -c \"import test_calc; test_calc.test_add()\"".to_string(),
                ),
                verify_timeout_secs: 30,
                preferences_dir: Some(prefs.path().to_path_buf()),
                keep_winner_worktree: false,
            },
            move |wt, spec, full_prompt| {
                let p_cb = Arc::clone(&prompt_cb);
                async move {
                    if spec.label == "fast-arm" {
                        fs::write(wt.join("calc.py"), "def add(a, b):\n    return a * b\n")
                            .map_err(|e| e.to_string())?;
                        Ok("Tried multiply".to_string())
                    } else {
                        *p_cb.lock().unwrap() = full_prompt;
                        fs::write(wt.join("calc.py"), "def add(a, b):\n    return a + b\n")
                            .map_err(|e| e.to_string())?;
                        Ok("Fixed add".to_string())
                    }
                }
            },
        )
        .await
        .unwrap();

        assert!(outcome.escalated);
        assert_eq!(outcome.attempts.len(), 2);
        assert_eq!(outcome.winner.label, "strong-arm");
        assert!(outcome.winner.verify_ok);
        assert_eq!(outcome.pairs_recorded, 1);

        let esc = seen_escalation_prompt.lock().unwrap().clone();
        assert!(esc.contains("fast-arm"), "missing failed label: {esc}");
        assert!(
            esc.contains("AssertionError") || esc.contains("test_add"),
            "missing failure trace: {esc}"
        );

        let pairs = read_preference_pairs(prefs.path(), 10).unwrap();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].source, "cascade_escalation");
        assert_eq!(pairs[0].chosen.label, "strong-arm");
        assert_eq!(pairs[0].rejected.label, "fast-arm");
    }

    #[tokio::test]
    async fn best_of_n_picks_verified_parsimonious_winner_and_records_dpo_pair() {
        let repo = init_py_git_repo();
        let prefs = tempdir().unwrap();

        let outcome = run_solver(
            repo.path(),
            "Fix add(a, b) in calc.py",
            SolverConfig {
                strategy: SolverStrategy::BestOfN {
                    candidates: vec![
                        CandidateSpec {
                            label: "cand-broken".to_string(),
                            provider: None,
                            model: Some("m1".to_string()),
                            prompt_suffix: None,
                        },
                        CandidateSpec {
                            label: "cand-noisy".to_string(),
                            provider: None,
                            model: Some("m2".to_string()),
                            prompt_suffix: None,
                        },
                        CandidateSpec {
                            label: "cand-surgical".to_string(),
                            provider: None,
                            model: Some("m3".to_string()),
                            prompt_suffix: None,
                        },
                    ],
                    max_parallel: 3,
                },
                verify_command: Some(
                    "python3 -B -c \"import test_calc; test_calc.test_add()\"".to_string(),
                ),
                verify_timeout_secs: 30,
                preferences_dir: Some(prefs.path().to_path_buf()),
                keep_winner_worktree: false,
            },
            |wt, spec, _| async move {
                match spec.label.as_str() {
                    "cand-broken" => {
                        fs::write(wt.join("calc.py"), "def add(a, b):\n    return 0\n")
                            .map_err(|e| e.to_string())?;
                    }
                    "cand-noisy" => {
                        fs::write(
                            wt.join("calc.py"),
                            "# extra\n# comment\n# padding\ndef add(a, b):\n    return a + b\n",
                        )
                        .map_err(|e| e.to_string())?;
                    }
                    _ => {
                        fs::write(wt.join("calc.py"), "def add(a, b):\n    return a + b\n")
                            .map_err(|e| e.to_string())?;
                    }
                }
                Ok(format!("done {}", spec.label))
            },
        )
        .await
        .unwrap();

        assert!(!outcome.escalated);
        assert_eq!(outcome.winner.label, "cand-surgical");
        assert!(outcome.winner.verify_ok);
        assert!(outcome.pairs_recorded >= 1);

        let pairs = read_preference_pairs(prefs.path(), 10).unwrap();
        assert!(!pairs.is_empty());
        assert_eq!(pairs[0].source, "best_of_n");
        assert_eq!(pairs[0].chosen.label, "cand-surgical");
        assert_eq!(pairs[0].rejected.label, "cand-broken");
    }

    /// Without a check nothing is known: no made-up exit code, no early winner, no lesson recorded.
    #[tokio::test]
    async fn without_a_check_no_candidate_is_called_verified() {
        let (repo, prefs) = (init_py_git_repo(), tempdir().unwrap());
        let candidate = |label: &str| CandidateSpec {
            label: label.to_string(),
            provider: None,
            model: None,
            prompt_suffix: None,
        };
        let config = SolverConfig {
            strategy: SolverStrategy::BestOfN {
                candidates: vec![candidate("works"), candidate("breaks")],
                max_parallel: 1,
            },
            verify_command: None,
            verify_timeout_secs: 30,
            preferences_dir: Some(prefs.path().to_path_buf()),
            keep_winner_worktree: false,
        };
        let outcome = run_solver(repo.path(), "do it", config, |wt, spec, _| async move {
            std::fs::write(wt.join("new.txt"), &spec.label).map_err(|e| e.to_string())?;
            if spec.label == "works" {
                Ok("done".to_string())
            } else {
                Err("gave up".to_string())
            }
        });
        let outcome = outcome.await.unwrap();
        let winner = &outcome.winner;
        assert_eq!(winner.label, "works");
        assert!(winner.verify_skipped && !winner.verify_ok);
        assert_eq!((winner.verify_exit_code, outcome.pairs_recorded), (None, 0));
    }

    #[tokio::test]
    async fn best_of_n_early_cancels_remaining_when_no_preference_collection() {
        let repo = init_py_git_repo();
        let slow_finished = Arc::new(AtomicUsize::new(0));
        let slow_finished_cb = Arc::clone(&slow_finished);

        let outcome = run_solver(
            repo.path(),
            "Fix add(a, b) in calc.py",
            SolverConfig {
                strategy: SolverStrategy::BestOfN {
                    candidates: vec![
                        CandidateSpec {
                            label: "fast-winner".to_string(),
                            provider: None,
                            model: Some("m1".to_string()),
                            prompt_suffix: None,
                        },
                        CandidateSpec {
                            label: "slow-loser".to_string(),
                            provider: None,
                            model: Some("m2".to_string()),
                            prompt_suffix: None,
                        },
                    ],
                    max_parallel: 2,
                },
                verify_command: Some(
                    "python3 -B -c \"import test_calc; test_calc.test_add()\"".to_string(),
                ),
                verify_timeout_secs: 30,
                preferences_dir: None,
                keep_winner_worktree: false,
            },
            move |wt, spec, _| {
                let sf = Arc::clone(&slow_finished_cb);
                async move {
                    if spec.label == "slow-loser" {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        sf.fetch_add(1, Ordering::SeqCst);
                    }
                    fs::write(wt.join("calc.py"), "def add(a, b):\n    return a + b\n")
                        .map_err(|e| e.to_string())?;
                    Ok("done".to_string())
                }
            },
        )
        .await
        .unwrap();

        assert_eq!(outcome.winner.label, "fast-winner");
        assert_eq!(outcome.attempts.len(), 1);
        assert_eq!(slow_finished.load(Ordering::SeqCst), 0);
    }
}
