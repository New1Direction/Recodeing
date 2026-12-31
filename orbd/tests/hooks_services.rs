//! Fail-closed hooks, bounded hooks, service supervision, genuine wake.
mod common;
use common::*;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn write_hook(project: &Path, kind: &str, body: &str) {
    let p = project.join(".agents").join(kind);
    std::fs::write(&p, format!("#!/usr/bin/env bash\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn create_fails(orb: &Orb) -> String {
    let o = orb.run(&[
        "create",
        "--project",
        orb.project.to_str().unwrap(),
        "--id",
        &orb.id,
    ]);
    assert!(!o.status.success());
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn session_cleanup_preserves_owned_child_exit_statuses() {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    let _g = serial();
    let mut command = Command::new("sleep");
    command.arg("30");
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut target = command.spawn().unwrap();
    let mut unrelated = Command::new("sh").args(["-c", "exit 37"]).spawn().unwrap();
    // Observe exit without consuming it: cleanup must not steal this status.
    let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
    assert_eq!(
        unsafe {
            libc::waitid(
                libc::P_PID,
                unrelated.id(),
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        },
        0
    );
    let survivors = orbd::procs::terminate_session(target.id() as i32, 1000);
    let unrelated_status = unrelated.wait();
    let target_status = target.wait();
    assert!(
        survivors.is_empty(),
        "session survived cleanup: {survivors:?}"
    );
    assert_eq!(
        unrelated_status
            .expect("unrelated child retains its exit status")
            .code(),
        Some(37)
    );
    assert!(
        !target_status
            .expect("session leader retains its exit status")
            .success()
    );
}

#[test]
fn failed_setup_fails_closed_until_fixed() {
    let _g = serial();
    let mut orb = Orb::new("setupfail", |p| {
        write_hook(p, "setup", "echo 'installing'; echo 'boom' >&2; exit 3")
    });
    let err = create_fails(&orb);
    assert!(err.contains("fails closed"), "{err}");
    let st = orb.status();
    assert_eq!(st["orb"]["provision_state"], "ProvisionFailed");
    let h = &orb.hook_runs("setup")[0];
    assert_eq!(
        (h["status"].as_str(), h["exit_code"].as_i64()),
        (Some("Failed"), Some(3))
    );
    assert!(h["log_tail"].as_str().unwrap().contains("boom"));
    let mut s = orb.up();
    let (ok, log) = s.wait_exit(20);
    assert!(
        !ok && log.contains("refusing to start (fail closed)"),
        "{log}"
    );
    assert!(
        orb.containers().is_empty(),
        "no worker may start before provisioning succeeds"
    );

    write_hook(&orb.project, "setup", "echo fixed");
    assert!(orb.ok(&["provision"]).contains("Provisioned"));
    let runs: Vec<_> = orb
        .hook_runs("setup")
        .iter()
        .map(|h| h["status"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(runs, ["Failed", "Succeeded"]);
    matrix(
        "setup exits non-zero | PASS | ProvisionFailed, exit code + stderr persisted, supervisor refuses to start, no container; provision after fix succeeds",
    );

    let orb2 = Orb::new("setupnx", |p| {
        std::fs::set_permissions(
            p.join(".agents/setup"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
    });
    create_fails(&orb2);
    assert_eq!(orb2.hook_runs("setup")[0]["status"], "NotExecutable");
    assert_eq!(orb2.status()["orb"]["provision_state"], "ProvisionFailed");
    matrix("setup present but not executable | PASS | NotExecutable, ProvisionFailed");
}

#[test]
fn hooks_are_bounded_and_leave_no_processes() {
    let _g = serial();
    let orb = Orb::new("setuptimeout", |p| {
        // `set -m` puts the background job in its own process group: only
        // session-wide cleanup catches it.
        write_hook(p, "setup", "set -m\nsleep 313 &\nsleep 314");
        let cfg = std::fs::read_to_string(p.join(".agents/orbd.toml")).unwrap();
        std::fs::write(
            p.join(".agents/orbd.toml"),
            cfg.replace("timeout_secs = 120", "timeout_secs = 1"),
        )
        .unwrap();
    });
    let t0 = std::time::Instant::now();
    create_fails(&orb);
    let took = t0.elapsed();
    assert!(
        took < std::time::Duration::from_secs(10),
        "setup not bounded: {took:?}"
    );
    assert_eq!(orb.hook_runs("setup")[0]["status"], "TimedOut");
    let left: Vec<i32> = [
        pids_with_argv(&["sleep", "313"]),
        pids_with_argv(&["sleep", "314"]),
    ]
    .concat();
    assert!(left.is_empty(), "hook processes survived: {left:?}");
    matrix(&format!(
        "setup exceeds timeout (1s), backgrounds a child in its own pgroup (set -m) | PASS | TimedOut after {:.1}s, whole session killed",
        took.as_secs_f64()
    ));
}

#[test]
fn failed_resume_fails_closed_then_retries_same_epoch() {
    let _g = serial();
    let mut orb = Orb::new("resumefail", |p| {
        write_hook(p, "resume", "echo 'cannot auth' >&2; exit 7")
    });
    orb.create();
    let t = orb.submit(&write_payload("r.txt", "r", 50), 60_000);
    let mut s = orb.up();
    let (ok, log) = s.wait_exit(60);
    assert!(!ok && log.contains("failed closed"), "{log}");
    let st = orb.status();
    assert_eq!(st["orb"]["activation_state"], "ActivationFailed");
    assert_eq!(
        orb.task(t)["state"],
        "Pending",
        "no task may run when activation failed"
    );
    assert!(orb.service("web").is_null() || orb.service("web")["state"] == "Stopped");
    let r = &orb.hook_runs("resume")[0];
    assert_eq!(
        (r["status"].as_str(), r["exit_code"].as_i64()),
        (Some("Failed"), Some(7))
    );

    write_hook(&orb.project, "resume", "echo ok");
    let mut s = orb.up();
    orb.wait_active(1);
    assert!(s.log_text().contains("retry incomplete activation"));
    orb.wait_task(t, &["Completed"], 30);
    let attempts: Vec<_> = orb
        .hook_runs("resume")
        .iter()
        .map(|r| {
            (
                r["activation_epoch"].as_i64().unwrap(),
                r["attempt"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(attempts, [(1, 1), (1, 2)]);
    s.sigkill();
    matrix(
        "resume exits non-zero | PASS | ActivationFailed, services stopped, tasks not dispatched; retry continues epoch 1 (attempt 2)",
    );

    let mut orb = Orb::new("resumeslow", |p| {
        write_hook(p, "resume", "sleep 315");
        let cfg = std::fs::read_to_string(p.join(".agents/orbd.toml")).unwrap();
        std::fs::write(
            p.join(".agents/orbd.toml"),
            cfg.replace("timeout_secs = 15", "timeout_secs = 1"),
        )
        .unwrap();
    });
    orb.create();
    let mut s = orb.up();
    let (ok, _) = s.wait_exit(30);
    assert!(!ok);
    assert_eq!(orb.hook_runs("resume")[0]["status"], "TimedOut");
    assert_eq!(orb.status()["orb"]["activation_state"], "ActivationFailed");
    matrix("resume hangs past timeout (1s) | PASS | TimedOut, ActivationFailed (fail closed)");
}

#[test]
fn service_restart_policy_health_and_single_instance() {
    let _g = serial();
    let mut orb = Orb::new("svc", |_| {});
    orb.create();
    let mut s = orb.up();
    orb.wait_active(1);

    // Only one supervisor (and therefore one service owner) at a time.
    let mut s2 = orb.up();
    let (ok, log) = s2.wait_exit(20);
    assert!(!ok && log.contains("another supervisor holds"), "{log}");

    // Crash -> restarted under on-failure, new pid, still one instance.
    let pid1 = orb.service("web")["pid"].as_i64().unwrap();
    unsafe { libc_kill(pid1 as i32, 9) };
    orb.wait_for("restart after crash", 30, || {
        let w = orb.service("web");
        w["state"] == "Running" && w["pid"].as_i64().is_some_and(|p| p != pid1)
    });
    assert_eq!(orb.service("web")["restarts"], 1);
    assert_eq!(orb.lines(".state/web-starts.log").len(), 2);

    // Unhealthy -> restarted.
    let pid2 = orb.service("web")["pid"].as_i64().unwrap();
    std::fs::write(orb.project.join(".state/unhealthy"), "").unwrap();
    orb.wait_for("unhealthy restart", 30, || {
        orb.service("web")["pid"]
            .as_i64()
            .is_some_and(|p| p != pid2)
    });
    std::fs::remove_file(orb.project.join(".state/unhealthy")).unwrap();
    orb.wait_for("healthy again", 30, || {
        orb.service("web")["state"] == "Running"
    });
    let events: Vec<String> = orb.status()["service_events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["event"].as_str().unwrap().to_string())
        .collect();
    assert!(events.contains(&"unhealthy".to_string()), "{events:?}");

    // Exhaust max_restarts (3): Failed, and required-service failure blocks dispatch.
    // State and pid come from one look. A service that has just ended has no pid any more and is
    // still called Running for a moment.
    for _ in 0..4 {
        let mut up = None;
        orb.wait_for("service up", 30, || {
            let w = orb.service("web");
            up = w["pid"].as_i64().filter(|_| w["state"] == "Running");
            up.is_some() || w["state"] == "Failed"
        });
        let Some(p) = up else { break };
        unsafe { libc_kill(p as i32, 9) };
        orb.wait_for("exit noticed", 30, || {
            orb.service("web")["pid"].as_i64() != Some(p)
        });
    }
    orb.wait_for("gave up", 30, || orb.service("web")["state"] == "Failed");
    let t = orb.submit(&write_payload("w.txt", "w", 50), 60_000);
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_eq!(
        orb.task(t)["state"],
        "Pending",
        "dispatch must stop while a required service is Failed"
    );

    // Wake restores it and work resumes.
    orb.ok(&["deactivate"]);
    assert!(s.wait_exit(30).0);
    let mut s = orb.up();
    orb.wait_active(2);
    assert_eq!(orb.service("web")["state"], "Running");
    orb.wait_task(t, &["Completed"], 30);
    assert_eq!(
        pids_with_argv_in(&["bun", "server.ts"], &orb.project.join("app")).len(),
        1,
        "exactly one service process"
    );
    s.sigkill();
    matrix("second supervisor started concurrently | PASS | refused by supervisor flock");
    matrix("service process killed | PASS | restarted (on-failure), restarts=1, single instance");
    matrix("service health endpoint returns 503 | PASS | Unhealthy after threshold, restarted");
    matrix(
        "service exceeds max_restarts | PASS | Failed; required service blocks dispatch; restored on reactivation",
    );
}

#[test]
fn genuine_wake_is_detected_by_boot_id() {
    let _g = serial();
    let mut orb = Orb::new("wake", |_| {});
    orb.create();
    let mut s = orb.up();
    orb.wait_active(1);
    let container = orb.status()["worker"]["container_id"]
        .as_str()
        .unwrap()
        .to_string();
    let pid = orb.service("web")["pid"].as_i64().unwrap();

    // Simulated host restart: every process gone, containers stopped, new boot id.
    s.sigkill();
    unsafe { libc_kill(-(pid as i32), 9) };
    assert!(
        std::process::Command::new("docker")
            .args(["stop", "-t", "0", &container])
            .output()
            .unwrap()
            .status
            .success()
    );
    orb.set_boot_id("boot-B");

    let mut s = orb.up();
    orb.wait_active(2);
    assert!(
        s.log_text().contains("wake: host boot id changed"),
        "{}",
        s.log_text()
    );
    assert_eq!(orb.lines(".state/resume-runs.log").len(), 2);
    assert!(orb.container_running(&container));
    assert_eq!(orb.containers(), vec![container]);
    let w = orb.service("web");
    assert_eq!(w["state"], "Running");
    assert_ne!(w["pid"].as_i64().unwrap(), pid);
    let t = orb.submit(&write_payload("w.txt", "after wake", 50), 60_000);
    orb.wait_task(t, &["Completed"], 30);
    s.sigkill();
    matrix(
        "host restart / orb wake (boot id changed, processes gone) | PASS | new epoch 2, resume ran, service restored, same container restarted",
    );
}

unsafe extern "C" {
    #[link_name = "kill"]
    fn libc_kill(pid: i32, sig: i32) -> i32;
}
