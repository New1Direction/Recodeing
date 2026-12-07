//! REQUIRED TEST: create orb -> setup -> service -> worker -> kill supervisor ->
//! reconnect to same worker -> complete -> deactivate -> reactivate -> resume ->
//! restore service -> verify artifacts.
mod common;
use common::*;

const SECRET: &str = "s3cr3t-long-lived-token-value";

#[test]
fn required_lifecycle_flow() {
    let _g = serial();
    let mut orb = Orb::new("life", |_| {});
    orb.env.push(("ORB_SECRET_TOKEN".into(), SECRET.into()));

    // 1. Create orb + initial provisioning (setup).
    let out = orb.create();
    assert!(out.contains("Provisioned (setup Succeeded)"), "{out}");
    let setup = orb.hook_runs("setup");
    assert_eq!(setup.len(), 1);
    assert_eq!(
        (setup[0]["status"].as_str(), setup[0]["exit_code"].as_i64()),
        (Some("Succeeded"), Some(0))
    );
    assert!(
        setup[0]["log_tail"]
            .as_str()
            .unwrap()
            .contains("setup done")
    );
    assert!(
        std::fs::read_to_string(setup[0]["log_path"].as_str().unwrap())
            .unwrap()
            .contains("setup done")
    );
    assert_eq!(orb.lines("prepared/setup-runs.log").len(), 1);
    assert!(
        orb.lines("prepared/setup-secret-names.txt").is_empty(),
        "setup saw a secret"
    );
    assert_eq!(orb.status()["env_snapshots"].as_array().unwrap().len(), 1);
    // Provisioning again is a no-op: setup is not re-run.
    assert!(orb.ok(&["provision"]).contains("not re-run"));
    assert_eq!(orb.lines("prepared/setup-runs.log").len(), 1);

    // 2. Activate: worker container, resume (epoch 1), service.
    let mut sup = orb.up();
    orb.wait_active(1);
    // Observing ownership must need no write access to the control lock.
    let lock_path = orb.orb.join("supervisor.lock");
    let permissions = std::fs::metadata(&lock_path).unwrap().permissions();
    let mut read_only = permissions.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&lock_path, read_only).unwrap();
    let st = orb.status();
    std::fs::set_permissions(&lock_path, permissions).unwrap();
    assert_eq!(
        st["supervisor_running"], true,
        "read-only status must still detect the live supervisor"
    );
    let container = st["worker"]["container_id"].as_str().unwrap().to_string();
    assert_eq!(orb.containers(), vec![container.clone()]);
    let resume = orb.lines(".state/resume-runs.log");
    assert_eq!(resume.len(), 1);
    assert!(
        resume[0].starts_with("resume epoch=1 attempt=1 secret=present"),
        "{resume:?}"
    );
    let web = orb.service("web");
    assert_eq!(web["state"], "Running");
    let web_pid = web["pid"].as_i64().unwrap();
    let port = web["port"].as_i64().unwrap();
    assert!(
        orb.http(port, "/healthz")
            .unwrap()
            .starts_with("HTTP/1.1 200")
    );
    assert_eq!(
        orb.http(port, "/pid")
            .unwrap()
            .rsplit("\r\n\r\n")
            .next()
            .unwrap(),
        web_pid.to_string()
    );

    // 3. Run work on the worker; SIGKILL the supervisor mid-task.
    let t1 = orb.submit(&write_payload("one.txt", "artifact one", 4000), 60_000);
    orb.wait_task(t1, &["Running"], 30);
    sup.sigkill();
    assert!(!orb.status()["supervisor_running"].as_bool().unwrap());
    assert!(
        orb.container_running(&container),
        "worker must survive supervisor death"
    );
    assert!(pid_alive(web_pid), "service must survive supervisor death");

    // 4. Restart: reconnect to the same worker, no resume, no duplicate service.
    let mut sup = orb.up();
    let t = orb.wait_task(t1, &["Completed"], 30);
    assert!(
        sup.log_text().contains("plan: Reconnect"),
        "{}",
        sup.log_text()
    );
    assert_eq!(orb.status()["orb"]["activation_epoch"], 1);
    assert_eq!(
        orb.lines(".state/resume-runs.log").len(),
        1,
        "resume must not run on reconnect"
    );
    assert_eq!(
        orb.status()["worker"]["container_id"].as_str().unwrap(),
        container
    );
    assert_eq!(orb.containers().len(), 1);
    assert_eq!(orb.service("web")["pid"].as_i64().unwrap(), web_pid);
    assert_eq!(
        orb.lines(".state/web-starts.log").len(),
        1,
        "service was duplicated"
    );
    assert_eq!(orb.executions(t1), 1, "duplicate execution");
    assert_eq!(t["fence_token"], 1);
    orb.wait_for("promotion", 20, || orb.task(t1)["artifacts_promoted"] == 1);
    let arts: serde_json::Value = serde_json::from_str(t["artifacts"].as_str().unwrap()).unwrap();
    let a1 = orb.orb.join(format!("artifacts/{t1}/one.txt"));
    assert_eq!(std::fs::read_to_string(&a1).unwrap(), "artifact one");
    assert_eq!(arts[0]["sha256"].as_str().unwrap(), sha256(&a1));

    // 5. Deactivate: drains, stops service and worker (container kept).
    let out = orb.ok(&["deactivate"]);
    assert!(out.contains("deactivated"), "{out}");
    let (ok, log) = sup.wait_exit(30);
    assert!(ok, "{log}");
    let st = orb.status();
    assert_eq!(st["orb"]["activation_state"], "Inactive");
    assert!(!orb.container_running(&container));
    assert_eq!(orb.containers(), vec![container.clone()]);
    assert!(!pid_alive(web_pid), "service outlived deactivation");
    assert_eq!(orb.service("web")["state"], "Stopped");

    // 6. Reactivate: new epoch, resume runs, service restored, same container.
    let mut sup = orb.up();
    orb.wait_active(2);
    let resume = orb.lines(".state/resume-runs.log");
    assert_eq!(resume.len(), 2);
    assert!(
        resume[1].starts_with("resume epoch=2 attempt=1 secret=present"),
        "{resume:?}"
    );
    let web2 = orb.service("web");
    let pid2 = web2["pid"].as_i64().unwrap();
    assert_eq!(web2["state"], "Running");
    assert_ne!(pid2, web_pid);
    assert_eq!(
        web2["port"].as_i64().unwrap(),
        port,
        "service port is stable across wake"
    );
    assert!(
        orb.http(port, "/healthz")
            .unwrap()
            .starts_with("HTTP/1.1 200")
    );
    assert_eq!(orb.lines(".state/web-starts.log").len(), 2);
    assert!(orb.lines(".state/web-starts.log")[1].contains("epoch=2"));
    assert_eq!(
        orb.status()["worker"]["container_id"].as_str().unwrap(),
        container
    );
    assert!(orb.container_running(&container));

    // 7. Work after wake; verify all artifacts.
    let t2 = orb.submit(&write_payload("two.txt", "artifact two", 200), 60_000);
    let t = orb.wait_task(t2, &["Completed"], 30);
    orb.wait_for("promotion", 20, || orb.task(t2)["artifacts_promoted"] == 1);
    assert_eq!(orb.executions(t2), 1);
    assert!(t["fence_token"].as_i64().unwrap() > 1);
    assert_eq!(
        std::fs::read_to_string(orb.orb.join(format!("artifacts/{t2}/two.txt"))).unwrap(),
        "artifact two"
    );
    assert_eq!(std::fs::read_to_string(&a1).unwrap(), "artifact one");
    assert_eq!(
        orb.lines("prepared/setup-runs.log").len(),
        1,
        "setup must run only at provisioning"
    );
    assert_eq!(orb.hook_runs("setup").len(), 1);
    assert_eq!(orb.containers().len(), 1);

    // Secrets reached resume only; never the database, logs, or prepared env.
    for path in [orb.orb.join("orb.db"), orb.orb.join("orb.db-wal")] {
        if let Ok(b) = std::fs::read(&path) {
            assert!(
                !String::from_utf8_lossy(&b).contains(SECRET),
                "secret persisted in {}",
                path.display()
            );
        }
    }
    let grep = std::process::Command::new("grep")
        .args(["-rl", SECRET])
        .arg(&orb.orb)
        .arg(orb.project.join("prepared"))
        .output()
        .unwrap();
    assert!(
        grep.stdout.is_empty(),
        "secret found in {}",
        String::from_utf8_lossy(&grep.stdout)
    );

    orb.ok(&["deactivate"]);
    assert!(sup.wait_exit(30).0);
    matrix(
        "required lifecycle flow | PASS | setup x1, resume x2 (epochs 1,2), reconnect without resume, 1 container, 1 execution per task, service restored on wake",
    );
}
