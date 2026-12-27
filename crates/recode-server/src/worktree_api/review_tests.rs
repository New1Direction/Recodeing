//! A review by a model counts only when there was one.

use super::WorktreeThread;
use super::candidates::run_best_of_n;
use super::loss_tests::{Place, Run};
use super::review::{findings_now, review_status_now};
use super::run::run_attempt;
use serde_json::json;
use std::fs;
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};

const PATIENCE: Duration = Duration::from_secs(20);

/// Makes `new.txt`, which passes the check. Asked for a review, it does `review` instead.
async fn reviewed_by(strategy: &str, review: &str) -> Run {
    let script = format!(
        r#"case "$2" in *"adversarial code reviewer"*) {review};; *) echo work > new.txt; git add -N new.txt;; esac"#
    );
    let mut run = Run::new(strategy, &script).await;
    run.context.adversarial_review = true;
    run
}

async fn thread_after(run: &Run) -> WorktreeThread {
    if run.context.strategy == "best_of_n" {
        assert!(run_best_of_n(&run.context, &run.worker, &run.base).await);
    } else {
        run_attempt(&run.context, &run.worker).await;
    }
    run.thread()
}

#[tokio::test]
async fn a_review_that_failed_is_not_a_clean_one() {
    let answers = [
        ("echo no credit left >&2; exit 1", "no credit left"),
        ("echo I cannot see a diff", "neither a finding nor `CLEAN`"),
    ];
    for strategy in ["single", "best_of_n"] {
        for (review, reason) in answers {
            let thread = thread_after(&reviewed_by(strategy, review).await).await;

            let states = [&thread.status, &thread.verify_status, &thread.review_status];
            assert_eq!(states, ["needs_review", "passed", "not_reviewed"]);
            let said = &thread.output_tail;
            assert!(said.starts_with("Not reviewed. "), "{said}");
            assert!(said.contains(reason), "{said}");
        }
    }
}

#[tokio::test]
async fn a_review_that_came_to_an_end_is_what_it_says() {
    let clean = thread_after(&reviewed_by("single", "echo CLEAN").await).await;
    let states = [&clean.status, &clean.review_status];
    assert_eq!(states, ["verified_ready", "clean"]);

    let finding = "echo 'FINDING|bug|new.txt|Empty|It has no work'";
    let flagged = thread_after(&reviewed_by("single", finding).await).await;
    let states = [&flagged.status, &flagged.review_status];
    assert_eq!(states, ["needs_review", "flagged"]);
    assert_eq!(flagged.review_findings.last().unwrap().title, "Empty");

    // The check can run again, and the review does not.
    let findings = findings_now(&flagged, Vec::new());
    assert_eq!(review_status_now(&flagged, &findings), "flagged");
    assert_eq!(findings.last().unwrap().title, "Empty");
}

#[tokio::test]
async fn a_stop_during_the_review_ends_the_thread_without_one() {
    for strategy in ["single", "best_of_n"] {
        let run = reviewed_by(strategy, r#": > "${0%/*}/reviewing"; exec sleep 600"#).await;
        let reviewing = run.worker.with_file_name("reviewing");
        let stop = async {
            while !reviewing.exists() {
                sleep(Duration::from_millis(10)).await;
            }
            run.context.stop.stop();
        };

        let both = async { tokio::join!(thread_after(&run), stop) };
        let (thread, ()) = timeout(PATIENCE, both).await.unwrap();

        let states = [&thread.status, &thread.verify_status, &thread.review_status];
        assert_eq!(states, ["cancelled", "passed", "not_reviewed"]);
        assert_eq!(thread.error.as_deref(), Some("Stopped by user"));
        assert!(run.context.work_dir.join("new.txt").exists());
    }
}

#[tokio::test]
async fn a_stop_during_the_check_of_a_demo_ends_the_thread() {
    let place = Place::new().await;
    let checking = place.project.join("checking");
    let check = format!(": > '{}'; exec sleep 600", checking.display());
    let body = json!({ "prompt": "Change a file", "verify_command": check });
    let (_, created) = place.post("", body).await;
    let id = created["thread"]["id"].as_str().unwrap().to_owned();
    let deadline = Instant::now() + PATIENCE;
    while !checking.exists() {
        assert!(Instant::now() < deadline, "the check starts");
        sleep(Duration::from_millis(10)).await;
    }

    place.post(&format!("/{id}/cancel"), json!({})).await;

    while place.thread(&id).await["verify_status"] == "pending" {
        assert!(Instant::now() < deadline, "the check ends");
        sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(place.thread(&id).await["status"], "cancelled");
    let _ = fs::remove_file(checking);
}
