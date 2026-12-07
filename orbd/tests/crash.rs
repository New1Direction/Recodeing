//! Crash injection: the supervisor SIGKILLs itself at each named point; a
//! fresh supervisor must converge to exactly one execution and one commit.
mod common;
use common::*;

fn assert_crashed(sup: &mut Sup, point: &str) {
    let (ok, log) = sup.wait_exit(60);
    assert!(!ok, "supervisor should have died at {point}");
    assert!(
        log.contains(&format!("ORBD_CRASH_INJECTED {point}")),
        "crash {point} did not fire:\n{log}"
    );
}

#[test]
fn supervisor_crash_points_in_task_path() {
    let _g = serial();
    let mut orb = Orb::new("crash", |_| {});
    orb.create();
    let mut s = orb.up();
    orb.wait_active(1);
    s.sigkill();

    let points = [
        "claim.before_commit",
        "claim.after_commit",
        "dispatch.after_fence",
        "dispatch.after_inbox",
        "dispatch.after_commit",
        "complete.before_commit",
        "complete.after_commit",
        "complete.mid_promotion",
    ];
    for point in points {
        // Two artifacts so mid_promotion has a "between" to crash in.
        let payload = serde_json::json!({"steps": [
            {"op": "sleep", "ms": 300},
            {"op": "write", "name": "a.txt", "content": format!("A {point}")},
            {"op": "write", "name": "b.txt", "content": format!("B {point}")},
        ]})
        .to_string();
        let t = orb.submit(&payload, 60_000);
        let mut crashing = orb.up_with(&[("ORBD_CRASH_AT", point)]);
        assert_crashed(&mut crashing, point);
        let before = orb.task(t);
        let mut s = orb.up();
        let done = orb.wait_task(t, &["Completed", "Paused", "Failed", "TimedOut"], 60);
        assert_eq!(
            done["state"],
            "Completed",
            "{point}: {done}\n{}",
            orb.diag()
        );
        assert_eq!(
            orb.executions(t),
            1,
            "{point}: duplicate or missing execution"
        );
        // Promotion follows the commit (and is redone on recovery), so wait for it.
        orb.wait_for("artifact promotion", 20, || {
            orb.task(t)["artifacts_promoted"] == 1
        });
        for (n, c) in [("a.txt", "A"), ("b.txt", "B")] {
            let got = std::fs::read_to_string(orb.orb.join(format!("artifacts/{t}/{n}"))).unwrap();
            assert_eq!(got, format!("{c} {point}"), "{point}");
        }
        assert_eq!(orb.containers().len(), 1, "{point}");
        s.sigkill();
        matrix(&format!(
            "supervisor crash at {point} | PASS | state at crash={} token={} -> Completed token={} executions=1 artifacts verified",
            before["state"], before["fence_token"], done["fence_token"]
        ));
    }
}

#[test]
fn crash_after_inbox_write_revokes_unstarted_job() {
    let _g = serial();
    let mut orb = Orb::new("revoke", |_| {});
    orb.create();
    let mut s = orb.up();
    orb.wait_active(1);
    s.sigkill();
    // Hold the worker so the supervisor's revoke deterministically wins the rename race.
    let hold = orb.orb.join("spool/worker/hold");
    std::fs::write(&hold, "").unwrap();
    let t = orb.submit(&write_payload("r.txt", "revoked once", 100), 60_000);
    let mut s = orb.up_with(&[("ORBD_CRASH_AT", "dispatch.after_inbox")]);
    assert_crashed(&mut s, "dispatch.after_inbox");
    let crashed = orb.task(t);
    assert_eq!(crashed["state"], "Claimed");
    let old_token = crashed["fence_token"].as_i64().unwrap();
    assert!(
        orb.orb
            .join(format!("spool/inbox/{t}-{old_token}.json"))
            .exists()
    );
    let mut s = orb.up();
    orb.wait_for("revocation", 20, || {
        orb.orb
            .join(format!("spool/revoked/{t}-{old_token}.json"))
            .exists()
    });
    std::fs::remove_file(&hold).unwrap();
    let done = orb.wait_task(t, &["Completed"], 30);
    let new_token = done["fence_token"].as_i64().unwrap();
    assert!(new_token > old_token);
    assert_eq!(orb.executions(t), 1);
    let ledger = std::fs::read_to_string(orb.orb.join("spool/ledger/executions.log")).unwrap();
    assert!(
        ledger
            .lines()
            .any(|l| l.starts_with(&format!("{t} {new_token} ")))
    );
    assert!(
        !ledger
            .lines()
            .any(|l| l.starts_with(&format!("{t} {old_token} "))),
        "revoked token executed"
    );
    assert!(s.log_text().contains("revoked unstarted job; requeued"));
    s.sigkill();
    matrix(&format!(
        "supervisor crash at dispatch.after_inbox (worker held) | PASS | inbox revoked by rename, token {old_token} retired, re-dispatched as {new_token}, executions=1"
    ));
}

#[test]
fn supervisor_crash_during_docker_create() {
    let _g = serial();
    for point in [
        "docker.before_create",
        "docker.after_create",
        "docker.after_start",
    ] {
        let mut orb = Orb::new("dock", |_| {});
        orb.create();
        let mut s = orb.up_with(&[("ORBD_CRASH_AT", point)]);
        assert_crashed(&mut s, point);
        let after_crash = orb.containers().len();
        let t = orb.submit(&write_payload("x.txt", "x", 100), 60_000);
        let mut s = orb.up();
        orb.wait_active(1);
        orb.wait_task(t, &["Completed"], 60);
        let st = orb.status();
        assert_eq!(orb.containers().len(), 1, "{point}: duplicate container");
        assert_eq!(
            orb.containers()[0],
            st["worker"]["container_id"].as_str().unwrap()
        );
        assert_eq!(
            st["worker"]["generation"], 1,
            "{point}: generation must not advance"
        );
        assert_eq!(orb.executions(t), 1);
        s.sigkill();
        matrix(&format!(
            "supervisor crash at {point} | PASS | containers after crash={after_crash}, after recovery=1 (adopted by name), generation=1"
        ));
    }
}

#[test]
fn supervisor_crash_during_hooks_and_activation() {
    let _g = serial();

    // setup.running: create dies mid-setup; supervisor refuses (fail closed);
    // provision recovers the crashed run (killing its group) and re-runs setup.
    let mut orb = Orb::new("hk", |p| {
        let s = std::fs::read_to_string(p.join(".agents/setup")).unwrap();
        std::fs::write(
            p.join(".agents/setup"),
            s.replace("echo \"setup done\"", "sleep 1\necho \"setup done\""),
        )
        .unwrap();
    });
    let o = orb
        .cmd(&[
            "create",
            "--project",
            orb.project.to_str().unwrap(),
            "--id",
            &orb.id,
        ])
        .env("ORBD_CRASH_AT", "setup.running")
        .output()
        .unwrap();
    assert!(
        !o.status.success()
            && String::from_utf8_lossy(&o.stderr).contains("ORBD_CRASH_INJECTED setup.running")
    );
    let mut s = orb.up();
    let (ok, log) = s.wait_exit(30);
    assert!(
        !ok && log.contains("refusing to start (fail closed)"),
        "{log}"
    );
    assert_eq!(orb.hook_runs("setup")[0]["status"], "Crashed");
    orb.ok(&["provision"]);
    let runs = orb.hook_runs("setup");
    assert_eq!(
        runs.iter()
            .map(|r| r["status"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Crashed", "Succeeded"]
    );
    assert_eq!(runs[1]["attempt"], 2);
    matrix(
        "supervisor crash at setup.running | PASS | run marked Crashed, up refused (fail closed), provision re-ran setup (attempt 2)",
    );

    // resume.running: next up continues the same epoch and re-runs resume.
    let mut s = orb.up_with(&[("ORBD_CRASH_AT", "resume.running")]);
    assert_crashed(&mut s, "resume.running");
    let mut s = orb.up();
    orb.wait_active(1);
    let r = orb.hook_runs("resume");
    assert_eq!(
        r.iter()
            .map(|r| r["status"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Crashed", "Succeeded"]
    );
    assert!(r.iter().all(|r| r["activation_epoch"] == 1));
    s.sigkill();
    matrix(
        "supervisor crash at resume.running | PASS | same epoch 1 continued, resume re-run once (attempt 2), no new epoch",
    );

    // activate.after_resume (fresh epoch 2): resume succeeded, so it is NOT re-run.
    orb.ok(&["deactivate"]);
    let mut s = orb.up_with(&[("ORBD_CRASH_AT", "activate.after_resume")]);
    assert_crashed(&mut s, "activate.after_resume");
    let mut s = orb.up();
    orb.wait_active(2);
    let r2: Vec<_> = orb
        .hook_runs("resume")
        .into_iter()
        .filter(|r| r["activation_epoch"] == 2)
        .collect();
    assert_eq!(r2.len(), 1, "resume re-ran after it had succeeded: {r2:?}");
    assert!(
        s.log_text()
            .contains("resume already succeeded for epoch 2")
    );
    s.sigkill();
    matrix(
        "supervisor crash at activate.after_resume | PASS | epoch 2 continued, resume not re-run, services started",
    );

    // service.after_spawn: the spawned service is adopted, never duplicated.
    orb.ok(&["deactivate"]);
    let starts_before = orb.lines(".state/web-starts.log").len();
    let mut s = orb.up_with(&[("ORBD_CRASH_AT", "service.after_spawn")]);
    assert_crashed(&mut s, "service.after_spawn");
    let pid = orb.service("web")["pid"].as_i64().unwrap();
    let mut s = orb.up();
    orb.wait_active(3);
    assert_eq!(orb.service("web")["pid"].as_i64().unwrap(), pid);
    assert!(pid_alive(pid));
    orb.wait_for("service healthy", 20, || {
        orb.service("web")["state"] == "Running"
    });
    assert_eq!(
        orb.lines(".state/web-starts.log").len(),
        starts_before + 1,
        "service duplicated after crash"
    );
    s.sigkill();
    matrix(
        "supervisor crash at service.after_spawn | PASS | orphaned service adopted via flock (same pid), no duplicate",
    );
}
