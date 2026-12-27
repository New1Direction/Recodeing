//! Recovery of a single fenced command after both model and supervisor interruption.
use super::*;

pub(super) fn finalize(fail_coding: bool) {
    let _g = serial();
    let command = Arc::new(Mutex::new(String::new()));
    let cmd = command.clone();
    let (port, served) = start_model(Arc::new(move |turn, _| match turn {
        0 => {
            json!({"role":"assistant","tool_calls":[tool_call(0,0,"execute_command",json!({"command":cmd.lock().unwrap().clone(),"timeout_secs":120}))]})
        }
        1 => {
            json!({"role":"assistant","tool_calls":[tool_call(1,0,"edit_file",json!({"path":"barrier-result.txt","old_str":"","new_str":"verified\n"}))]})
        }
        _ => json!({"role":"assistant","content":"done"}),
    }));
    let mut env = Env::new(port);
    let orb = env.create_orb("barrier");
    let evidence = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/recovery-evidence")
        .join(&orb);
    let out = evidence.join("tool-recovery");
    let probe = |env: &Env, op: &str, run: &str| {
        Command::new("python3")
            .arg("scripts/acceptance/tool-barrier.py")
            .arg(op)
            .arg(&env.home)
            .arg(&orb)
            .arg(&out)
            .arg(run)
            .output()
            .unwrap()
    };
    let prepared = probe(&env, "prepare", "");
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    *command.lock().unwrap() = String::from_utf8(prepared.stdout)
        .unwrap()
        .trim_end()
        .into();
    assert!(
        !command.lock().unwrap().contains('/'),
        "the model's probe command must not expose infrastructure paths"
    );
    assert_eq!(
        env.exec(&orb, "git status --porcelain").trim(),
        "",
        "the barrier helper must not modify source files"
    );
    env.start_agentd(&[("ORBD_CRASH_AT", "agent.model.after_upstream")]);
    // No worker start means timeout, never permission to kill the supervisor.
    if !fail_coding {
        let missing = probe(&env, "wait", "nonexistent-run");
        assert!(
            !missing.status.success()
                && String::from_utf8_lossy(&missing.stderr).contains("barrier timeout")
        );
    }
    assert!(env.agentd.as_mut().unwrap().try_wait().unwrap().is_none());
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--model",
            "scripted/acceptance",
            "--goal",
            "barrier probe",
            "--max-usd",
            "0.50",
            "--max-turns",
            if fail_coding { "1" } else { "15" },
            "--verify",
            "test -f barrier-result.txt",
        ])
        .trim()
        .to_string();
    assert!(wait_exit(&mut env.agentd, 30));
    env.start_agentd(&[]);
    env.wait_state(&run, &["Paused"], 10);
    let model_probe = |env: &Env, op: &str| {
        Command::new("python3")
            .arg("scripts/acceptance/model-recovery.py")
            .arg(op)
            .arg(&env.home)
            .arg(&run)
            .arg(evidence.join("model-recovery"))
            .output()
            .unwrap()
    };
    let checkpoint = model_probe(&env, "checkpoint");
    assert!(
        checkpoint.status.success(),
        "{}",
        String::from_utf8_lossy(&checkpoint.stderr)
    );
    assert_eq!(
        served.calls.lock().unwrap().len(),
        1,
        "checkpoint must not authorize spending"
    );
    assert!(!env.run(&["agent", "resume", &run]).status.success());
    env.ok(&[
        "agent",
        "retry-model",
        &run,
        "--turn",
        "0",
        "--attempt",
        "1",
        "--reason",
        "explicit scripted combined-recovery authorization",
    ]);
    let ready = probe(&env, "wait", &run);
    assert!(
        ready.status.success(),
        "{}",
        String::from_utf8_lossy(&ready.stderr)
    );
    let before = std::fs::read(out.join("before.json")).unwrap();
    // A dispatch alone, without the durable command-start marker, is rejected.
    let starts = env
        .orb_state_dir(&orb)
        .join("runtime/acceptance-barrier/starts");
    let marker = std::fs::read(&starts).unwrap();
    std::fs::remove_file(&starts).unwrap();
    assert!(!probe(&env, "check", &run).status.success());
    std::fs::write(&starts, marker).unwrap();
    env.kill_agentd();
    env.start_agentd(&[]);
    let reconnected = probe(&env, "check", &run);
    assert!(
        reconnected.status.success(),
        "{}",
        String::from_utf8_lossy(&reconnected.stderr)
    );
    assert_eq!(
        served.calls.lock().unwrap().len(),
        2,
        "no model request while the tool is held"
    );
    let mut wrong: Value = serde_json::from_slice(&before).unwrap();
    wrong["fence"] = json!(-1);
    std::fs::write(out.join("before.json"), wrong.to_string()).unwrap();
    assert!(
        !probe(&env, "release", &run).status.success(),
        "changed identity must never release the barrier"
    );
    std::fs::write(out.join("before.json"), before).unwrap();
    let released = probe(&env, "release", &run);
    assert!(
        released.status.success(),
        "{}",
        String::from_utf8_lossy(&released.stderr)
    );
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused"], 60);
    assert_eq!(
        s["state"],
        if fail_coding { "Failed" } else { "Completed" },
        "{s}"
    );
    // Use the real gate finalizer, not a direct worker-verifier call: its old
    // short-circuit on failed coding/model verification lost the final receipt.
    let run_out = evidence.join("run");
    std::fs::create_dir_all(&run_out).unwrap();
    std::fs::write(run_out.join("status.json"), s.to_string()).unwrap();
    let proof = env.run(&["agent", "proof", &run, "--json"]);
    std::fs::write(
        run_out.join("proof.json"),
        if proof.status.success() {
            proof.stdout
        } else {
            b"{}".to_vec()
        },
    )
    .unwrap();
    assert!(
        Command::new("python3")
            .arg("scripts/acceptance/export-evidence.py")
            .arg(env.home.join("host.db"))
            .arg(&run)
            .arg(&run_out)
            .output()
            .unwrap()
            .status
            .success()
    );
    std::fs::write(run_out.join("recovery-trace.log"), env.diag(&run)).unwrap();
    let calls_before = served.calls.lock().unwrap().len();
    let finalized = Command::new("bash")
        .arg("scripts/acceptance/finalize.sh")
        .arg(&env.home)
        .arg(&orb)
        .arg(&evidence)
        .arg(&run)
        .args(["1", "1"])
        .output()
        .unwrap();
    std::fs::write(
        evidence.join("finalization.log"),
        [&finalized.stdout[..], &finalized.stderr[..]].concat(),
    )
    .unwrap();
    assert_eq!(
        finalized.status.success(),
        !fail_coding,
        "{}",
        String::from_utf8_lossy(&finalized.stderr)
    );
    assert!(
        out.join("worker-receipt.json").is_file(),
        "coding failure must not suppress the completed worker receipt"
    );
    let final_state: Value =
        serde_json::from_slice(&std::fs::read(evidence.join("finalization.json")).unwrap())
            .unwrap();
    assert_eq!(final_state["passed"], !fail_coding);
    assert_eq!(final_state["tool_check_ok"], true);
    assert_eq!(final_state["model_check_ok"], !fail_coding);
    for name in [
        "completed.json",
        "tool-call.json",
        "tool-results.json",
        "verified.json",
    ] {
        assert!(out.join(name).is_file(), "missing {name}");
    }
    let receipt: Value =
        serde_json::from_slice(&std::fs::read(out.join("worker-receipt.json")).unwrap()).unwrap();
    let body = receipt["body"].as_str().unwrap();
    assert_eq!(receipt["sha256"], orbd::util::sha256_hex(body.as_bytes()));
    let body: Value = serde_json::from_str(body).unwrap();
    assert!(!body["artifacts"].as_array().unwrap().is_empty());
    for artifact in body["artifacts"].as_array().unwrap() {
        let data = std::fs::read(
            out.join("worker-artifacts")
                .join(artifact["name"].as_str().unwrap()),
        )
        .unwrap();
        assert_eq!(artifact["sha256"], orbd::util::sha256_hex(&data));
    }
    assert_eq!(
        served.calls.lock().unwrap().len(),
        calls_before,
        "finalization must not call the model"
    );
    if fail_coding {
        assert!(
            s["reason"].as_str().unwrap().contains("max model turns"),
            "{s}"
        );
        assert_eq!(
            calls_before, 2,
            "only the lost attempt and explicit replacement"
        );
    }
    assert!(
        !probe(&env, "check", &run).status.success(),
        "historical completion is not an active barrier"
    );
    assert_eq!(s["usage"]["lost_model_calls"], 1);
    matrix(&format!(
        "agent: combined model/tool recovery (coding {}) | PASS | injected model loss pauses; explicit replacement; same worker identity; one execution/result; finalizer exports hashed worker receipt and artifacts without more model calls; coding failure remains gate failure",
        s["state"]
    ));
}
