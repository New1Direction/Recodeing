//! Worker crashes, corrupt receipts, deadlines, stale tokens.
mod common;
use common::*;
use serde_json::json;

fn active_orb(name: &str) -> (Orb, Sup) {
    let mut orb = Orb::new(name, |_| {});
    orb.create();
    let s = orb.up();
    orb.wait_active(1);
    (orb, s)
}

#[test]
fn worker_crash_mid_task_pauses_and_never_replays() {
    let _g = serial();
    let (orb, mut s) = active_orb("wcrash");
    let container = orb.status()["worker"]["container_id"]
        .as_str()
        .unwrap()
        .to_string();

    // (a) Container killed externally while the job runs (after its first effect).
    let payload = json!({"steps": [
        {"op": "write", "name": "partial.txt", "content": "effect happened"},
        {"op": "sleep", "ms": 5000},
    ]})
    .to_string();
    let t1 = orb.submit(&payload, 60_000);
    orb.wait_task(t1, &["Running"], 30);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(
        std::process::Command::new("docker")
            .args(["kill", &container])
            .output()
            .unwrap()
            .status
            .success()
    );
    let p = orb.wait_task(t1, &["Paused"], 30);
    assert!(
        p["paused_reason"]
            .as_str()
            .unwrap()
            .contains("outcome unknown"),
        "{p}"
    );
    assert!(
        !orb.orb.join(format!("artifacts/{t1}")).exists(),
        "partial effects promoted"
    );

    // (b) Worker process crashes itself mid-task.
    let t2 = orb.submit(
        &json!({"steps": [
            {"op": "write", "name": "x.txt", "content": "x"}, {"op": "crash_worker"}
        ]})
        .to_string(),
        60_000,
    );
    let p2 = orb.wait_task(t2, &["Paused"], 40);
    assert!(
        p2["paused_reason"]
            .as_str()
            .unwrap()
            .contains("outcome unknown"),
        "{p2}"
    );

    // The same container was restarted (identity kept); Paused tasks stay paused.
    let t3 = orb.submit(&write_payload("ok.txt", "after crash", 100), 60_000);
    orb.wait_task(t3, &["Completed"], 40);
    assert_eq!(orb.containers(), vec![container.clone()]);
    std::thread::sleep(std::time::Duration::from_secs(2));
    for t in [t1, t2] {
        assert_eq!(orb.task(t)["state"], "Paused");
        assert_eq!(orb.executions(t), 1, "ambiguous task {t} was replayed");
    }
    let boots = std::fs::read_to_string(orb.orb.join("spool/worker/boots.log"))
        .unwrap()
        .lines()
        .count();
    assert_eq!(boots, 3, "expected initial boot + two restarts");

    // Only an explicit operator decision re-runs it, with a new token.
    orb.ok(&["task", "requeue", &t2.to_string()]);
    let r = orb.wait_task(t2, &["Paused", "Completed"], 40);
    assert_eq!(
        r["state"], "Paused",
        "crash_worker payload crashes again, so it pauses again"
    );
    assert_eq!(orb.executions(t2), 2);
    s.sigkill();
    matrix(
        "worker container killed mid-task (docker kill) | PASS | task Paused (ambiguous), partial effect not promoted, same container restarted, never replayed",
    );
    matrix(
        "worker process crash after effect | PASS | task Paused, never replayed; operator requeue is the only path to re-run (new token)",
    );
}

#[test]
fn corrupt_receipts_pause_without_effects() {
    let _g = serial();
    let (mut orb, mut s) = active_orb("corrupt");
    for fault in [
        "garbage",
        "truncate",
        "bad_checksum",
        "wrong_token",
        "artifact_tamper",
    ] {
        let t = orb.submit(
            &json!({
                "steps": [{"op": "write", "name": "r.txt", "content": "real"}],
                "receipt_fault": fault,
            })
            .to_string(),
            60_000,
        );
        let p = orb.wait_task(t, &["Paused", "Completed", "Failed"], 30);
        assert_eq!(p["state"], "Paused", "{fault}: {p}");
        let reason = p["paused_reason"].as_str().unwrap().to_string();
        assert!(
            !orb.orb.join(format!("artifacts/{t}")).exists(),
            "{fault}: effects promoted"
        );
        assert_eq!(orb.executions(t), 1);
        matrix(&format!(
            "corrupt receipt ({fault}) | PASS | Paused: {reason}; nothing promoted; receipt quarantined"
        ));
    }
    assert!(
        std::fs::read_dir(orb.orb.join("spool/quarantine"))
            .unwrap()
            .count()
            >= 5
    );

    // On-disk corruption while the supervisor is dead.
    let t = orb.submit(&write_payload("d.txt", "disk", 1500), 60_000);
    orb.wait_task(t, &["Running"], 30);
    s.sigkill();
    let token = orb.task(t)["fence_token"].as_i64().unwrap();
    let receipt = orb.orb.join(format!("spool/outbox/{t}-{token}.json"));
    orb.wait_for("receipt", 20, || receipt.exists());
    let bytes = std::fs::read(&receipt).unwrap();
    std::fs::write(&receipt, &bytes[..bytes.len() - 7]).unwrap();
    let mut s = orb.up();
    let p = orb.wait_task(t, &["Paused", "Completed"], 30);
    assert_eq!(p["state"], "Paused");
    assert!(
        p["paused_reason"]
            .as_str()
            .unwrap()
            .starts_with("corrupt receipt")
    );
    assert!(!orb.orb.join(format!("artifacts/{t}")).exists());
    s.sigkill();
    matrix(
        "receipt truncated on disk while supervisor dead | PASS | Paused on recovery, nothing promoted",
    );
}

#[test]
fn deadline_enforced_without_supervisor() {
    let _g = serial();
    let (mut orb, mut s) = active_orb("deadline");
    let container = orb.status()["worker"]["container_id"]
        .as_str()
        .unwrap()
        .to_string();
    let t = orb.submit(
        &json!({"steps": [{"op": "ignore_sigterm"}, {"op": "spin"}]}).to_string(),
        2_500,
    );
    let running = orb.wait_task(t, &["Running"], 30);
    let deadline = running["deadline_at"].as_i64().unwrap();
    s.sigkill(); // nobody on the host is enforcing anything now

    let token = running["fence_token"].as_i64().unwrap();
    let receipt = orb.orb.join(format!("spool/outbox/{t}-{token}.json"));
    orb.wait_for("worker-side deadline receipt", 20, || receipt.exists());
    let env: serde_json::Value = serde_json::from_slice(&std::fs::read(&receipt).unwrap()).unwrap();
    let body: serde_json::Value = serde_json::from_str(env["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["status"], "deadline_exceeded");
    assert!(body["finished_at"].as_i64().unwrap() >= deadline);
    assert!(
        body["finished_at"].as_i64().unwrap() < deadline + 2_000,
        "deadline enforced late: {body}"
    );
    let top = std::process::Command::new("docker")
        .args(["top", &container])
        .output()
        .unwrap();
    let top = String::from_utf8_lossy(&top.stdout);
    assert!(
        !top.contains("job.ts"),
        "spinning job survived its deadline:\n{top}"
    );

    let mut s = orb.up();
    let done = orb.wait_task(t, &["TimedOut"], 30);
    assert_eq!(orb.executions(t), 1);
    assert!(
        done["result"]
            .as_str()
            .unwrap()
            .contains("deadline_exceeded")
    );
    s.sigkill();
    matrix(
        "job spins past wall-clock deadline, supervisor SIGKILLed | PASS | worker killed job process group at deadline (+<2s) with no supervisor; TimedOut on recovery",
    );

    // Deadline passes while no worker can start it: TimedOut without executing.
    std::fs::write(orb.orb.join("spool/worker/hold"), "").unwrap();
    let mut s = orb.up();
    let t2 = orb.submit(&write_payload("late.txt", "never", 0), 1_000);
    orb.wait_task(t2, &["Dispatched"], 20);
    let late = orb.wait_task(t2, &["TimedOut", "Paused"], 30);
    assert_eq!(late["state"], "TimedOut", "{late}");
    std::fs::remove_file(orb.orb.join("spool/worker/hold")).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert_eq!(orb.executions(t2), 0);
    s.sigkill();
    matrix(
        "deadline passes before any worker starts the job | PASS | inbox revoked, TimedOut, executions=0",
    );
}

#[test]
fn stale_tokens_cannot_authorize_effects() {
    let _g = serial();
    let (mut orb, mut s) = active_orb("stale");
    let t = orb.submit(&write_payload("real.txt", "real", 100), 60_000);
    let done = orb.wait_task(t, &["Completed"], 30);
    let token = done["fence_token"].as_i64().unwrap();
    orb.wait_for("promotion", 20, || orb.task(t)["artifacts_promoted"] == 1);
    s.sigkill();

    // A delayed/duplicated job file for a retired token reaches the worker.
    let job = json!({"task_id": t, "fence_token": token, "deadline_at": 9_999_999_999_999i64, "supervisor_epoch": 1,
        "dispatched_at": 0, "payload": {"steps": [{"op": "write", "name": "evil.txt", "content": "stale"}]}});
    std::fs::write(
        orb.orb.join(format!("spool/inbox/{t}-{token}.json")),
        job.to_string(),
    )
    .unwrap();
    let rec = orb.orb.join(format!("spool/outbox/{t}-{token}.json"));
    orb.wait_for("worker rejection", 20, || rec.exists());
    let env: serde_json::Value = serde_json::from_slice(&std::fs::read(&rec).unwrap()).unwrap();
    assert!(
        env["body"]
            .as_str()
            .unwrap()
            .contains("\"status\":\"rejected\""),
        "{env}"
    );
    assert_eq!(orb.executions(t), 1, "stale token executed");

    // A forged *success* receipt for an older token, with a staged artifact.
    let old = token - 1 + 1000; // never issued for this task
    let stage = orb.orb.join(format!("spool/staging/{t}/{old}"));
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::write(stage.join("evil.txt"), "forged").unwrap();
    let body = json!({"task_id": t, "fence_token": old, "boot_id": "x", "status": "succeeded", "exit_code": 0,
        "detail": null, "artifacts": [{"name": "evil.txt", "sha256": sha256(&stage.join("evil.txt")), "size": 6}],
        "started_at": 1, "finished_at": 2}).to_string();
    let digest = orbd::util::sha256_hex(body.as_bytes());
    std::fs::write(
        orb.orb.join(format!("spool/outbox/{t}-{old}.json")),
        json!({"body": body, "sha256": digest}).to_string(),
    )
    .unwrap();

    let mut s = orb.up();
    orb.wait_for("stale receipts quarantined", 20, || {
        std::fs::read_dir(orb.orb.join("spool/outbox"))
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".json")
            })
            .count()
            == 0
    });
    let after = orb.task(t);
    assert_eq!(after["state"], "Completed");
    assert_eq!(after["fence_token"].as_i64().unwrap(), token);
    assert!(
        !orb.orb.join(format!("artifacts/{t}/evil.txt")).exists(),
        "stale token promoted an effect"
    );
    assert_eq!(
        std::fs::read_to_string(orb.orb.join(format!("artifacts/{t}/real.txt"))).unwrap(),
        "real"
    );
    assert!(s.log_text().contains("stale receipt"));
    s.sigkill();
    matrix(
        "stale job file for a retired token | PASS | worker rejected at fence check (no execution), receipt quarantined",
    );
    matrix(
        "forged success receipt for a never-current token | PASS | quarantined; artifact not promoted; task untouched",
    );
}
