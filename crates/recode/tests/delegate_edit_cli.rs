use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

mod common;

fn run(home: &Path, project: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project)
        .env_clear()
        .envs(common::home(home))
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(common::pinned_modes(args))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn editable_helper_demo_requires_a_budget_and_preserves_the_source() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let no_limit = run(temp.path(), &project, &["--delegate-edit"]);
    assert!(!no_limit.status.success());
    assert!(no_limit.stdout.is_empty());
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-delegate-edit.json");
    let args = [
        "--no-save",
        "--delegate-edit",
        "--max-requests",
        "5",
        "--mock",
        script.to_str().unwrap(),
        "-x",
        "Propose a change",
    ];
    let output = run(temp.path(), &project, &args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("editable helper enabled"));
    assert!(stderr.contains("editable helper proposed 1 changed file"));
    assert!(stderr.contains("completed model requests: 3"));
    assert!(stderr.contains("fresh input unknown, output unknown; actual cost unknown"));
    assert!(
        stderr
            .contains("listed paths compared with the source: identical 1, different 0, unknown 0")
    );
    if cfg!(unix) {
        assert!(stderr.contains("source permission bits: identical 1, different 0"));
    } else {
        assert!(stderr.contains(
            "source permission bits: identical 0, different 0, not applicable 0, unknown 1"
        ));
    }
    assert!(stderr.contains("-before"));
    assert!(stderr.contains("+after"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("did not apply"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
    assert!(!temp.path().join("recode-home/data/recode.db").exists());
}

#[test]
fn editable_helper_proposal_is_available_as_a_structured_tool_result() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-delegate-edit.json");
    let args = [
        "--no-save",
        "--stream-json",
        "--delegate-edit",
        "--max-requests",
        "5",
        "--mock",
        script.to_str().unwrap(),
        "-x",
        "Propose a change",
    ];
    let output = run(temp.path(), &project, &args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let result = lines
        .iter()
        .find(|line| line["type"] == "user" && line["tool"]["name"] == "delegate_edit")
        .unwrap();
    let proposal: Value =
        serde_json::from_str(result["message"]["content"][0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(proposal["format"], "recode-edit-proposal@v5");
    assert!(proposal["model_usage"]["input_tokens"].is_null());
    assert!(proposal["model_usage"]["cost_micro_usd"].is_null());
    assert_eq!(
        proposal["model_requests"],
        serde_json::json!({"started":3,"completed":3})
    );
    assert_eq!(proposal["changed_paths"], serde_json::json!(["hello.txt"]));
    let mode = if cfg!(unix) { "identical" } else { "unknown" };
    let mode_reason = (!cfg!(unix)).then_some("unsupported");
    assert_eq!(
        proposal["source_check"]["comparisons"],
        serde_json::json!([
            {"content_comparison":"identical","unknown_reason":null,"mode_comparison":mode,"mode_unknown_reason":mode_reason}
        ])
    );
    assert_eq!(proposal["helper_applied_to_source"], false);
    assert!(proposal["diff"].as_str().unwrap().contains("+after"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
}

#[test]
fn parallel_editable_helpers_return_distinct_proposals_without_changing_source() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let missing_opt_in = run(
        temp.path(),
        &project,
        &["--delegate-edit-parallel", "--max-requests", "6"],
    );
    assert!(!missing_opt_in.status.success());
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/mock-delegate-edit-parallel.json");
    let args = [
        "--no-save",
        "--delegate-edit",
        "--delegate-edit-parallel",
        "--max-requests",
        "6",
        "--mock",
        script.to_str().unwrap(),
        "-x",
        "Propose alternatives",
    ];
    let output = run(temp.path(), &project, &args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("parallel editable helpers enabled"));
    assert!(stderr.contains("editable helper alpha"));
    assert!(stderr.contains("editable helper beta"));
    assert!(stderr.contains("exact paths touched by multiple helpers: 1"));
    assert!(stderr.contains("hello.txt: alpha, beta"));
    assert!(stderr.contains("copy contents: different"));
    assert!(stderr.contains("-before") && stderr.contains("+alpha") && stderr.contains("+beta"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );

    let json_args = [
        "--no-save",
        "--stream-json",
        "--delegate-edit",
        "--delegate-edit-parallel",
        "--max-requests",
        "6",
        "--mock",
        script.to_str().unwrap(),
        "-x",
        "Propose alternatives",
    ];
    let output = run(temp.path(), &project, &json_args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let result = lines
        .iter()
        .find(|line| line["type"] == "user" && line["tool"]["name"] == "delegate_edits")
        .unwrap();
    let batch: Value =
        serde_json::from_str(result["message"]["content"][0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(batch["format"], "recode-edit-batch@v5");
    assert_eq!(batch["same_starting_snapshot"], true);
    assert_eq!(batch["overlap"]["path_count"], 1);
    assert_eq!(batch["overlap"]["paths"][0]["path"], "hello.txt");
    assert_eq!(
        batch["overlap"]["paths"][0]["content_comparison"],
        "different"
    );
    assert_eq!(batch["results"][0]["id"], "alpha");
    assert_eq!(batch["results"][1]["id"], "beta");
    let mode = if cfg!(unix) { "identical" } else { "unknown" };
    let mode_reason = (!cfg!(unix)).then_some("unsupported");
    for result in batch["results"].as_array().unwrap() {
        assert_eq!(
            result["proposal"]["source_check"]["comparisons"],
            serde_json::json!([
                {"content_comparison":"identical","unknown_reason":null,"mode_comparison":mode,"mode_unknown_reason":mode_reason}
            ])
        );
    }
    assert!(
        batch["results"][0]["proposal"]["diff"]
            .as_str()
            .unwrap()
            .contains("+alpha")
    );
    assert!(
        batch["results"][1]["proposal"]["diff"]
            .as_str()
            .unwrap()
            .contains("+beta")
    );
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
}

#[test]
fn overlap_paths_cannot_reorder_terminal_text_and_json_preserves_the_name() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let path = "looks-safe\u{202e}txt.rs";
    fs::write(project.join(path), "before\n").unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/mock-delegate-edit-parallel.json");
    let mut script: Value = serde_json::from_slice(&fs::read(source).unwrap()).unwrap();
    for index in 0..2 {
        for tc in script["rules"][index]["reply"]["tool_calls"]
            .as_array_mut()
            .unwrap()
        {
            tc["input"]["path"] = path.into();
        }
    }
    let script_path = temp.path().join("mock.json");
    fs::write(&script_path, serde_json::to_vec(&script).unwrap()).unwrap();
    let args = [
        "--no-save",
        "--delegate-edit",
        "--delegate-edit-parallel",
        "--max-requests",
        "6",
        "--mock",
        script_path.to_str().unwrap(),
        "-x",
        "Propose alternatives",
    ];
    let output = run(temp.path(), &project, &args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains('\u{202e}'));
    assert!(stderr.contains("looks-safe�txt.rs"));

    let json_args = [
        "--no-save",
        "--stream-json",
        "--delegate-edit",
        "--delegate-edit-parallel",
        "--max-requests",
        "6",
        "--mock",
        script_path.to_str().unwrap(),
        "-x",
        "Propose alternatives",
    ];
    let output = run(temp.path(), &project, &json_args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let result = lines
        .iter()
        .find(|line| line["type"] == "user" && line["tool"]["name"] == "delegate_edits")
        .unwrap();
    let batch: Value =
        serde_json::from_str(result["message"]["content"][0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(batch["overlap"]["paths"][0]["path"], path);
    assert_eq!(fs::read_to_string(project.join(path)).unwrap(), "before\n");
}
