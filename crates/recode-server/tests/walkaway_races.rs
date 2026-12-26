//! Who wins a Walk Away race when its arms end in awkward ways. The arms are scripted fixtures; races
//! between real programs with real tests are in `crates/recode/tests/walkaway_race.rs`.

use recode_core::walkaway::{RaceComparisonPayload, WalkAwayRunState};
use recode_server::walkaway::{
    FixtureConfig, LaunchWalkAwayRequest, RaceArmSpec, WalkAwayManager, WalkAwayRunView,
};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn project() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &["commit", "-qm", "start"],
    ] {
        let done = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(dir.path())
            .status();
        assert!(done.unwrap().success());
    }
    dir
}

/// An arm that takes `steps` steps of `delay` ms, each costing `cost`, and gets `score`.
fn arm(steps: u32, delay: u64, cost: u64, score: f64) -> RaceArmSpec {
    RaceArmSpec {
        provider: "claude".into(),
        model: format!("m{score}"),
        fixture: Some(FixtureConfig {
            scenario: "race_arm".into(),
            total_steps: steps,
            step_cost_micro_usd: cost,
            step_delay_ms: delay,
            climb_score_hint: Some(score),
            ..FixtureConfig::default()
        }),
    }
}

async fn race(
    manager: &Arc<WalkAwayManager>,
    project: &Path,
    arms: [RaceArmSpec; 2],
) -> [String; 2] {
    let ask = LaunchWalkAwayRequest {
        prompt: "Do it".into(),
        spend_cap_micro_usd: Some(100_000),
        egress_profile: Some("offline".into()),
        race_mode: true,
        race_arms: arms.into(),
        ..LaunchWalkAwayRequest::default()
    };
    let runs = manager.launch(project, ask).await.unwrap();
    [runs[0].id.clone(), runs[1].id.clone()]
}

async fn wait(manager: &WalkAwayManager, id: &str, state: WalkAwayRunState) -> WalkAwayRunView {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let run = manager.get_run(id).unwrap().run;
        if run.state == state {
            return run;
        }
        assert!(Instant::now() < deadline, "{id} is {:?}", run.state);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn comparison(manager: &WalkAwayManager, id: &str) -> RaceComparisonPayload {
    manager.get_run(id).unwrap().run.race.expect("a comparison")
}

/// Both must see that the other has ended, whichever is saved first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn arms_that_end_together_still_have_a_winner() {
    let (project, data) = (project(), tempfile::tempdir().unwrap());
    let manager = Arc::new(WalkAwayManager::open(Some(data.path().to_path_buf())));
    let mut races = Vec::new();
    for _ in 0..6 {
        let arms = [arm(1, 60, 1_000, 95.0), arm(1, 60, 1_000, 90.0)];
        races.push(race(&manager, project.path(), arms).await);
    }
    for [best, other] in &races {
        for id in [best, other] {
            wait(&manager, id, WalkAwayRunState::Completed).await;
        }
        for id in [best, other] {
            let winner = comparison(&manager, id).winner_run_id;
            assert_eq!(winner.as_deref(), Some(best.as_str()));
        }
    }
    manager.shutdown_all();
}

/// An arm that ran out of money has stopped, so the other wins. When a person raises its limit after a
/// restart and it ends, it is compared with what the other did before the restart.
#[tokio::test]
async fn a_resumed_arm_is_compared_with_one_that_ended_before_a_restart() {
    let (project, data) = (project(), tempfile::tempdir().unwrap());
    let manager = Arc::new(WalkAwayManager::open(Some(data.path().to_path_buf())));
    let arms = [arm(1, 5, 1_000, 95.0), arm(5, 5, 30_000, 90.0)];
    let [done, broke] = race(&manager, project.path(), arms).await;
    wait(&manager, &done, WalkAwayRunState::Completed).await;
    wait(&manager, &broke, WalkAwayRunState::FuseBlown).await;
    let winner = comparison(&manager, &done).winner_run_id;
    assert_eq!(winner.as_deref(), Some(done.as_str()));
    manager.shutdown_all();
    drop(manager);

    let manager = Arc::new(WalkAwayManager::open(Some(data.path().to_path_buf())));
    let RaceArmSpec { fixture, .. } = arm(5, 5, 30_000, 90.0);
    let resumed = manager.bump_cap_and_resume(&broke, 900_000, fixture).await;
    resumed.unwrap();
    wait(&manager, &broke, WalkAwayRunState::Completed).await;
    let race = comparison(&manager, &broke);
    assert_eq!(
        race.winner_run_id.as_deref(),
        Some(done.as_str()),
        "{race:#?}"
    );
    assert_eq!(race.arms[0].climb_score, Some(95.0));
    manager.shutdown_all();
}

/// The first arm to end passed its tests, and a better one is still at work.
#[tokio::test]
async fn nobody_wins_before_the_last_arm_has_ended() {
    let (project, data) = (project(), tempfile::tempdir().unwrap());
    let manager = Arc::new(WalkAwayManager::open(Some(data.path().to_path_buf())));
    let arms = [arm(1, 5, 1_000, 90.0), arm(3, 200, 1_000, 95.0)];
    let [quick, better] = race(&manager, project.path(), arms).await;
    wait(&manager, &quick, WalkAwayRunState::Completed).await;
    assert_eq!(comparison(&manager, &quick).winner_run_id, None);
    wait(&manager, &better, WalkAwayRunState::Completed).await;
    let winner = comparison(&manager, &quick).winner_run_id;
    assert_eq!(winner.as_deref(), Some(better.as_str()));
    manager.shutdown_all();
}

/// A person need not wait. What they chose stands when the discarded arm comes to its end.
#[tokio::test]
async fn a_choice_made_while_an_arm_runs_is_kept() {
    let (project, data) = (project(), tempfile::tempdir().unwrap());
    let manager = Arc::new(WalkAwayManager::open(Some(data.path().to_path_buf())));
    // The first fails its tests, so left alone it would not win.
    let arms = [arm(1, 5, 1_000, 60.0), arm(3, 300, 1_000, 95.0)];
    let [quick, slow] = race(&manager, project.path(), arms).await;
    wait(&manager, &quick, WalkAwayRunState::Completed).await;
    let undecided = comparison(&manager, &quick);
    assert_eq!(undecided.winner_run_id, None);
    assert!(undecided.arms.iter().all(|arm| !arm.winner));
    manager.pick_race_winner(&quick).unwrap();
    // Long enough for the other to notice and end.
    tokio::time::sleep(Duration::from_millis(900)).await;
    let race = comparison(&manager, &quick);
    assert_eq!(race.winner_run_id.as_deref(), Some(quick.as_str()));
    assert_eq!(race.discarded_run_ids, [slow.as_str()]);
    assert_eq!(
        race.arms.len(),
        2,
        "the discarded arm stays in the comparison"
    );
    manager.shutdown_all();
}
