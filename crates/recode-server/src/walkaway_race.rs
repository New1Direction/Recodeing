//! Who wins a race: scoring its arms, choosing between them, and a person's own choice.
//!
//! The winner is the arm with the best score among those whose tests passed. If none passed, it is the
//! best of those with no result, and the page says that it is untested. An arm whose tests failed,
//! that changed nothing, or that did not finish never wins. Nobody wins while an arm is still running.

use super::git::{WorktreeDiffSummary, collect_worktree_diff};
use super::handle::{WalkAwayRunHandle, WalkAwayRunView, now_ms};
use super::runtime::WalkAwayManager;
use recode_core::walkaway::{
    ArmCheck, ClimbArmScore, RaceComparisonPayload, RunEvent, WalkAwayRunState,
};
use std::sync::{Arc, MutexGuard};

/// How far an arm got: 2 if its tests passed, 1 if nothing says that it works or does not, and 0 if it
/// cannot win.
fn standing(arm: &ClimbArmScore) -> u8 {
    match arm.check {
        _ if arm.climb_score.is_none() || arm.diff_files == 0 => 0,
        ArmCheck::Passed => 2,
        ArmCheck::Unknown => 1,
        ArmCheck::Failed => 0,
    }
}

/// Put the arms in order, best first, and return the winner's id.
fn rank(arms: &mut [ClimbArmScore]) -> Option<String> {
    arms.sort_by(|a, b| {
        let score = |arm: &ClimbArmScore| arm.climb_score.unwrap_or(-1.0);
        standing(b)
            .cmp(&standing(a))
            .then_with(|| score(b).total_cmp(&score(a)))
            .then_with(|| a.duration_ms.cmp(&b.duration_ms))
    });
    let best = arms.first().filter(|arm| standing(arm) > 0)?;
    Some(best.run_id.clone())
}

impl WalkAwayManager {
    /// Publish what a run that has just ended made, and what that means for its race.
    pub(crate) fn publish_ending(
        &self,
        handle: &Arc<WalkAwayRunHandle>,
        diff: Option<WorktreeDiffSummary>,
        state: WalkAwayRunState,
    ) {
        match handle.race_id.as_deref() {
            Some(race_id) => self.settle_race(race_id, handle, diff, state),
            None => self.assemble_and_publish_proof_card_with_diff(handle, diff, Some(state)),
        }
    }

    /// One race is decided at a time: two arms that end together must each see the other's end.
    fn deciding(&self) -> MutexGuard<'_, ()> {
        self.race_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn arms_of(&self, race_id: &str) -> Vec<Arc<WalkAwayRunHandle>> {
        let guard = self
            .runs
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        guard
            .values()
            .filter(|h| h.race_id.as_deref() == Some(race_id))
            .cloned()
            .collect()
    }

    /// Score every arm of the race again, now that `ended` has stopped in `state`.
    fn settle_race(
        &self,
        race_id: &str,
        ended: &Arc<WalkAwayRunHandle>,
        mut diff: Option<WorktreeDiffSummary>,
        state: WalkAwayRunState,
    ) {
        let _deciding = self.deciding();
        ended.lock_inner().settled = true;
        // Without an arm that a person discarded.
        let siblings = self.arms_of(race_id);
        let mut arms = Vec::with_capacity(siblings.len());
        let mut diffs = Vec::with_capacity(siblings.len());
        let mut all_settled = true;
        let mut picked: Option<RaceComparisonPayload> = None;
        for arm in &siblings {
            let cached = (arm.id == ended.id).then(|| diff.take()).flatten();
            let diff = cached.unwrap_or_else(|| {
                collect_worktree_diff(
                    &arm.project_root,
                    &arm.worktree_path,
                    arm.base_commit.as_deref(),
                )
            });
            let fuse = arm.snapshot_fuse(None);
            let inner = arm.lock_inner();
            all_settled &= inner.settled;
            if let Some(race) = &inner.race
                && !race.discarded_run_ids.is_empty()
            {
                picked = Some(race.clone());
            }
            arms.push(ClimbArmScore {
                run_id: arm.id.clone(),
                provider: arm.provider.clone(),
                model: arm.model.clone(),
                branch: arm.branch.clone(),
                worktree_path: arm.worktree_path.to_string_lossy().to_string(),
                climb_score: inner.climb_score,
                tests_passed: inner.tests_passed,
                tests_failed: inner.tests_failed,
                check: inner.checked.check,
                check_command: inner.checked.command.clone(),
                check_note: inner.checked.note.clone(),
                duration_ms: inner
                    .worked_ms
                    .unwrap_or_else(|| inner.updated_ms.saturating_sub(arm.created_ms)),
                spent_micro_usd: fuse.spent_micro_usd,
                diff_files: diff.changed_files.len() as u64,
                diff_added: diff.added,
                diff_removed: diff.removed,
                egress_allowed: inner.egress_allowed,
                egress_blocked: inner.egress_blocked,
                winner: false,
            });
            diffs.push(diff);
        }

        let mut winner_run_id = rank(&mut arms).filter(|_| all_settled);
        let mut discarded_run_ids = Vec::new();
        if let Some(race) = picked {
            // A person chose. That stands, and the arms they discarded stay in the comparison.
            let gone = |arm: &ClimbArmScore| !siblings.iter().any(|here| here.id == arm.run_id);
            arms.extend(race.arms.into_iter().filter(gone));
            winner_run_id = race.winner_run_id;
            discarded_run_ids = race.discarded_run_ids;
        }
        for arm in &mut arms {
            arm.winner = winner_run_id.as_deref() == Some(arm.run_id.as_str());
        }

        let (cost_delta_micro_usd, latency_delta_ms) = match &arms[..] {
            [first, second, ..] => (
                first
                    .spent_micro_usd
                    .zip(second.spent_micro_usd)
                    .map(|(a, b)| (a as i64) - (b as i64)),
                Some((first.duration_ms as i64) - (second.duration_ms as i64)),
            ),
            _ => (None, None),
        };
        let payload = RaceComparisonPayload {
            race_id: race_id.to_string(),
            arms,
            cost_delta_micro_usd,
            latency_delta_ms,
            winner_run_id,
            discarded_run_ids,
        };

        let mut holds = Vec::with_capacity(siblings.len());
        for (arm, diff) in siblings.iter().zip(diffs) {
            // One that another dashboard has gone on with is no longer as it is known here.
            let Ok(hold) = self.hold(arm) else { continue };
            holds.push(hold);
            {
                let mut inner = arm.lock_inner();
                inner.race = Some(payload.clone());
                inner.updated_ms = now_ms();
            }
            self.record_and_emit(RunEvent::RaceScored {
                run_id: arm.id.clone(),
                seq: arm.next_seq(),
                timestamp_ms: now_ms(),
                race: payload.clone(),
            });
            let ended_now = (arm.id == ended.id).then_some(state);
            self.assemble_and_publish_proof_card_with_diff(arm, Some(diff), ended_now);
            let mut stored = arm.to_stored(false);
            if let Some(state) = ended_now {
                stored.state = state;
            }
            if let Some(persister) = self.persister.as_ref() {
                persister.enqueue_upsert(stored);
            }
        }
        // Whoever takes one of them next must find it as it is now.
        self.flush_persistence_sync();
    }

    /// Keep the arm a person chose, and discard the folders of the others.
    pub fn pick_race_winner(&self, winner_run_id: &str) -> Result<WalkAwayRunView, String> {
        let winner = self
            .find_handle(winner_run_id)
            .ok_or_else(|| format!("unknown run `{winner_run_id}`"))?;
        let race_id = winner
            .race_id
            .clone()
            .ok_or_else(|| format!("run `{winner_run_id}` is not part of a Race Mode group"))?;
        let _deciding = self.deciding();
        let _hold = self.hold(&winner)?;
        let mut others = self.arms_of(&race_id);
        others.retain(|arm| arm.id != winner_run_id);
        // All or none: another dashboard may be at work on one of them.
        for arm in &others {
            self.hold(arm)?;
        }
        let mut discarded = Vec::new();
        for arm in others {
            self.archive_and_prune(&arm.id)?;
            discarded.push(arm.id.clone());
        }

        {
            let mut inner = winner.lock_inner();
            if let Some(race) = inner.race.as_mut() {
                race.winner_run_id = Some(winner_run_id.to_string());
                race.discarded_run_ids = discarded;
                for arm in &mut race.arms {
                    arm.winner = arm.run_id == winner_run_id;
                }
            }
            inner.updated_ms = now_ms();
        }

        self.assemble_and_publish_proof_card_with_diff(&winner, None, None);
        self.persist_run(&winner, false);
        self.flush_persistence_sync();
        Ok(winner.view())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arm(id: &str, check: ArmCheck, score: Option<f64>, diff_files: u64) -> ClimbArmScore {
        ClimbArmScore {
            run_id: id.into(),
            provider: "claude".into(),
            model: "m".into(),
            branch: "b".into(),
            worktree_path: String::new(),
            climb_score: score,
            tests_passed: 0,
            tests_failed: 0,
            check,
            check_command: None,
            check_note: None,
            duration_ms: 1,
            spent_micro_usd: None,
            diff_files,
            diff_added: 1,
            diff_removed: 0,
            egress_allowed: 0,
            egress_blocked: 0,
            winner: false,
        }
    }

    #[test]
    fn passed_beats_untested_and_what_failed_or_did_nothing_cannot_win() {
        use ArmCheck::{Failed, Passed, Unknown};
        let passed = arm("passed", Passed, Some(70.0), 1);
        let better = arm("better", Passed, Some(71.0), 1);
        let untested = arm("untested", Unknown, Some(85.0), 1);
        let failed = arm("failed", Failed, Some(99.0), 1);
        let idle = arm("idle", Passed, Some(99.0), 0);
        let stopped = arm("stopped", Unknown, None, 1);
        let winner = |arms: &[&ClimbArmScore]| {
            let mut arms: Vec<_> = arms.iter().map(|arm| (*arm).clone()).collect();
            rank(&mut arms)
        };
        assert_eq!(winner(&[&untested, &passed]).as_deref(), Some("passed"));
        assert_eq!(winner(&[&passed, &better]).as_deref(), Some("better"));
        assert_eq!(winner(&[&failed, &untested]).as_deref(), Some("untested"));
        assert_eq!(winner(&[&idle, &passed]).as_deref(), Some("passed"));
        assert_eq!(winner(&[&failed, &idle]), None);
        assert_eq!(winner(&[&stopped, &failed]), None);
    }
}
