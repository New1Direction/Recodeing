use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(home: &Path, project: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(args)
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap()
}

#[test]
fn command_line_saves_lists_and_resumes_a_conversation() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let first = temp.path().join("first.json");
    fs::write(&first, r#"{"format":"recode-mock@v1","steps":[{"tool_calls":[{"name":"execute_command","input":{"command":"printf hello > hello.txt"}}]},{"text":"Finished."}]}"#).unwrap();
    let first = first.to_str().unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--mock",
            first,
            "--model",
            "mock-model",
            "-x",
            "Make a file",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "hello"
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Finished."));
    let stderr = String::from_utf8_lossy(&output.stderr);
    let take = stderr
        .lines()
        .find_map(|line| {
            line.strip_prefix("[saved conversation: ")
                .and_then(|s| s.strip_suffix(']'))
        })
        .unwrap();

    let list = run(temp.path(), &project, &["--list-takes"]);
    assert!(list.status.success());
    assert!(String::from_utf8_lossy(&list.stdout).contains(take));

    let second = temp.path().join("second.json");
    fs::write(
        &second,
        r#"{"format":"recode-mock@v1","steps":[{"text":"Continued."}]}"#,
    )
    .unwrap();
    let resumed = run(
        temp.path(),
        &project,
        &[
            "--mock",
            second.to_str().unwrap(),
            "--model",
            "mock-model",
            "--resume",
            take,
            "-x",
            "Continue",
        ],
    );
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert!(String::from_utf8_lossy(&resumed.stdout).contains("Continued."));
}

#[test]
fn one_shot_ask_mode_refuses_a_change_without_a_terminal() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, r#"{"format":"recode-mock@v1","steps":[{"tool_calls":[{"name":"write_file","input":{"path":"marker","content":"changed"}}]},{"text":"Finished."}]}"#).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--gate",
            "ask",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Write the file",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!project.join("marker").exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("[tool failed]"));
    assert!(!temp.path().join("recode-home/data/recode.db").exists());
}

#[test]
fn swarm_command_creates_a_reviewable_copy_without_changing_the_project() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            temp.path().to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let workspace = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
    assert_eq!(
        fs::read_to_string(Path::new(workspace).join("work/hello.txt")).unwrap(),
        "after\n"
    );
    assert!(stdout.contains("-before\n+after"));
    assert!(stdout.contains("Checks: not run"));
}

#[test]
fn swarm_one_shot_ask_mode_refuses_unapproved_edits() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            temp.path().to_str().unwrap(),
            "--gate",
            "ask",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let workspace = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    assert_eq!(
        fs::read_to_string(Path::new(workspace).join("work/hello.txt")).unwrap(),
        "before\n"
    );
    assert!(stdout.contains("Changed files: none"));
    assert!(stdout.contains("Builder (1 tool errors)"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("builder writes will be refused"));
}

#[test]
fn model_text_cannot_send_terminal_control_sequences() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        r#"{"format":"recode-mock@v1","steps":[{"text":"hello\u001b[2Jworld"}]}"#,
    )
    .unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Say hello",
        ],
    );
    assert!(output.status.success());
    assert!(!output.stdout.contains(&0x1b));
    assert!(String::from_utf8_lossy(&output.stdout).contains("hello�[2Jworld"));
}

#[test]
fn requested_swarm_check_reports_failure_or_runs_only_in_its_check_copy() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-check",
            "printf checked > check-marker",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let workspace = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    let workspace = Path::new(workspace);
    assert_eq!(
        workspace.parent().unwrap(),
        temp.path().canonicalize().unwrap()
    );
    assert!(!project.join("check-marker").exists());
    assert!(!workspace.join("work/check-marker").exists());
    if output.status.success() {
        assert!(stdout.contains("Check command exited successfully"));
        assert_eq!(
            fs::read_to_string(workspace.join("check/check-marker")).unwrap(),
            "checked"
        );
    } else {
        assert!(stdout.contains("Check failed or could not run"));
        assert!(!workspace.join("check/check-marker").exists());
    }
}

#[test]
fn requested_check_cannot_modify_the_proposed_work_copy() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            temp.path().to_str().unwrap(),
            "--swarm-check",
            "printf damaged > ../work/hello.txt",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let workspace = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    assert!(!output.status.success());
    assert!(stdout.contains("Check failed or could not run"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
    assert_eq!(
        fs::read_to_string(Path::new(workspace).join("work/hello.txt")).unwrap(),
        "after\n"
    );
}

#[test]
fn scripted_evaluation_reports_both_arms_without_modifying_the_project() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("keep.txt"), "unchanged").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-eval.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--eval",
            "--eval-json",
            "--mock",
            script.to_str().unwrap(),
            "--model",
            "offline",
            "--max-requests",
            "42",
            "--output-per-request",
            "1024",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["format"], "recode-eval@v1");
    assert_eq!(report["attempts"].as_array().unwrap().len(), 6);
    assert!(
        report["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["outcome"] == "passed")
    );
    assert_eq!(
        fs::read_to_string(project.join("keep.txt")).unwrap(),
        "unchanged"
    );
    assert_eq!(fs::read_dir(project).unwrap().count(), 1);
}

#[test]
fn inspecting_interrupted_swarm_does_not_require_a_provider() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let workspace = temp.path().join("swarm");
    fs::create_dir(&project).unwrap();
    fs::create_dir(&workspace).unwrap();
    fs::write(
        workspace.join("progress.jsonl"),
        "{\"format\":\"recode-swarm-progress@v1\",\"phase\":\"build\",\"status\":\"started\"}\n",
    )
    .unwrap();
    let output = run(
        temp.path(),
        &project,
        &["--swarm-inspect", workspace.to_str().unwrap()],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Build: Started"));
    assert!(stdout.contains("outcome of the active Build phase is unknown"));
    assert!(stdout.contains("no action was replayed"));
}

#[test]
fn swarm_plan_and_apply_require_the_reviewed_contents_and_an_unchanged_project() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let workspace_parent = temp.path().join("room's space");
    fs::create_dir(&workspace_parent).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let run_swarm = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            workspace_parent.to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(
        run_swarm.status.success(),
        "{}",
        String::from_utf8_lossy(&run_swarm.stderr)
    );
    let output = String::from_utf8(run_swarm.stdout).unwrap();
    let workspace = output
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    let preview = run(temp.path(), &project, &["--swarm-plan", workspace]);
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let text = String::from_utf8(preview.stdout).unwrap();
    let id = text
        .lines()
        .find_map(|line| line.strip_prefix("Plan ID: "))
        .unwrap();
    let printed_command = text
        .lines()
        .find_map(|line| line.strip_prefix("After reviewing, from this project run: "))
        .unwrap();
    assert_eq!(id.len(), 64);
    assert!(text.contains("No check was requested"));
    assert!(text.contains("-before\n+after"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );

    fs::write(project.join("hello.txt"), "local change\n").unwrap();
    let conflict = run(
        temp.path(),
        &project,
        &["--swarm-apply", workspace, "--swarm-plan-id", id],
    );
    assert!(!conflict.status.success());
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "local change\n"
    );
    assert!(!Path::new(workspace).join("apply.jsonl").exists());

    fs::write(project.join("hello.txt"), "before\n").unwrap();
    fs::write(
        Path::new(workspace).join("work/hello.txt"),
        "other proposal\n",
    )
    .unwrap();
    let stale = run(
        temp.path(),
        &project,
        &["--swarm-apply", workspace, "--swarm-plan-id", id],
    );
    assert!(!stale.status.success());
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
    assert!(!Path::new(workspace).join("apply.jsonl").exists());

    fs::write(Path::new(workspace).join("work/hello.txt"), "after\n").unwrap();
    let applied = Command::new("/bin/sh")
        .arg("-c")
        .arg(printed_command)
        .current_dir(&project)
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "after\n"
    );
    let inspect = run(temp.path(), &project, &["--swarm-inspect", workspace]);
    assert!(inspect.status.success());
    assert!(
        String::from_utf8_lossy(&inspect.stdout).contains("application journal records completion")
    );
    let duplicate = run(
        temp.path(),
        &project,
        &["--swarm-apply", workspace, "--swarm-plan-id", id],
    );
    assert!(!duplicate.status.success());
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "after\n"
    );
}

#[test]
fn estimated_cost_guard_stops_before_a_second_model_request() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-demo.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--mock",
            script.to_str().unwrap(),
            "--max-reserved-micro-usd",
            "100",
            "--reserve-micro-usd-per-request",
            "100",
            "-x",
            "List the files",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cost reservations: 100/100"));
    assert!(stderr.contains("not a billing cap"));
    assert!(stderr.contains("cost reservation"));
}

#[test]
fn local_worker_batch_returns_all_results_without_a_model_or_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("notes.txt"), "hello from project\n").unwrap();
    fs::write(project.join(".env"), "API_TOKEN=abcdefghijklmnopqrstuvwx\n").unwrap();
    let batch = temp.path().join("batch.json");
    fs::write(&batch, r#"{"format":"recode-worker-batch@v1","calls":[
        {"id":"one","worker":"local-a","operation":{"type":"read_file","path":"notes.txt"}},
        {"id":"two","worker":"local-b","operation":{"type":"search_code","pattern":"hello","literal":true}},
        {"id":"secret","worker":"local-a","operation":{"type":"read_file","path":".env"}},
        {"id":"missing","worker":"away","operation":{"type":"list_files"}}
    ]}"#).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--worker-batch",
            batch.to_str().unwrap(),
            "--worker-parallelism",
            "2",
        ],
    );
    assert!(!output.status.success());
    let body = String::from_utf8(output.stdout).unwrap();
    assert!(!body.contains("abcdefghijklmnopqrstuvwx"));
    let report: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(report["format"], "recode-worker-report@v1");
    assert_eq!(report["workers"].as_array().unwrap().len(), 2);
    assert_eq!(
        report["workers"][0]["snapshot_id"],
        report["workers"][1]["snapshot_id"]
    );
    assert_ne!(
        report["workers"][0]["instance_id"],
        report["workers"][1]["instance_id"]
    );
    assert_eq!(report["results"][0]["status"], "completed");
    assert_eq!(report["results"][1]["status"], "completed");
    assert_eq!(report["results"][2]["status"], "not_dispatched");
    assert_eq!(report["results"][3]["code"], "worker_not_attached");
    assert_eq!(
        fs::read_to_string(project.join("notes.txt")).unwrap(),
        "hello from project\n"
    );
    assert!(!temp.path().join("recode-home/data/recode.db").exists());
}

#[test]
fn review_repair_displays_incremental_changes_and_does_not_recheck_silently() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm-repair.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-review-repair",
            "--swarm-check",
            "true",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Change hello.txt to after",
        ],
    );
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("First review"));
    assert!(stdout.contains("-middle\n+after"));
    assert!(stdout.contains("after this check") || stdout.contains("changed afterward"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
}

#[test]
fn swarm_request_limit_is_shared_and_reported_on_failure() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--max-requests",
            "2",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("model requests admitted: 2"));
    assert!(stderr.contains("model request limit of 2 has been reached"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
}

#[test]
fn evaluation_reports_infrastructure_errors_in_json_and_exits_unsuccessfully() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("empty.json");
    fs::write(&script, r#"{"format":"recode-mock@v1","steps":[]}"#).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--eval",
            "--eval-json",
            "--mock",
            script.to_str().unwrap(),
            "--model",
            "offline",
        ],
    );
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["outcome"] == "errored")
    );
    assert!(report["attempts"][0]["cost_micro_usd"].is_null());
}
#[test]
fn doctor_reports_sandbox_capabilities_without_a_model() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let output = run(temp.path(), &project, &["--doctor"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Command sandbox:"));
    assert!(stdout.contains("Write confinement:"));
    assert!(stdout.contains("VM checks require an explicit --swarm-vm"));
}
