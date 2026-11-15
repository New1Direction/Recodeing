#![cfg(unix)]

use recode_agent::eval;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const CASE: &str = "project-config-rename";

fn command(root: &Path, manifest: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("RECODE_HOME", root.join("unused-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(["evaluate", "compare", manifest])
        .output()
        .unwrap()
}

fn command_text(root: &Path, manifest: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("RECODE_HOME", root.join("unused-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(["evaluate", "compare", manifest, "--text"])
        .output()
        .unwrap()
}

fn prepare(root: &Path, case: &str, directory: &str, first: &str, second: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("RECODE_HOME", root.join("unused-home"))
        .env("PATH", "/usr/bin:/bin")
        .args([
            "evaluate",
            "prepare",
            case,
            "--directory",
            directory,
            "--first-agent",
            first,
            "--second-agent",
            second,
        ])
        .output()
        .unwrap()
}

fn manifest(repetitions: u32) -> Value {
    json!({
        "format":"recode-fixture-comparison-input@v2",
        "suite":"recode-project-eval@v3",
        "cases":[CASE], "repetitions":repetitions,
        "arms":[
            {"id":"first","agent":"Recodeing","version":"local build","model":"model-a","budget":"10 calls"},
            {"id":"second","agent":"Other","model":"model-b","sandbox":"separate workspace"}
        ],
        "runs":[]
    })
}

fn save(root: &Path, value: &Value) {
    fs::write(root.join("comparison.json"), value.to_string()).unwrap();
}

fn create(root: &Path, name: &str, solved: bool) -> String {
    let path = root.join(name);
    eval::create_project_fixture(CASE, &path).unwrap();
    if solved {
        for file in ["src/config.py", "docs/config.md", "examples/config.txt"] {
            let path = path.join(file);
            let text = fs::read_to_string(&path).unwrap();
            fs::write(path, text.replace("MAX_RETRIES", "RETRY_LIMIT")).unwrap();
        }
    }
    path.to_str().unwrap().to_owned()
}

#[test]
fn prepare_creates_two_fixtures_and_a_not_run_manifest() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let output = prepare(root, CASE, "paired work", "Recodeing", "Other agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains(eval::project_fixture_prompt(CASE).unwrap()));
    assert!(text.contains("First workspace (Recodeing):"));
    assert!(text.contains("Second workspace (Other agent):"));
    assert!(text.contains("No agents or models were run"));
    let prepared = root.join("paired work");
    assert_eq!(
        fs::metadata(&prepared).unwrap().permissions().mode() & 0o077,
        0
    );
    assert_eq!(
        fs::metadata(prepared.join("comparison.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o077,
        0
    );
    let first_source = fs::read(prepared.join("first/src/config.py")).unwrap();
    let second_source = fs::read(prepared.join("second/src/config.py")).unwrap();
    assert_eq!(first_source, second_source);
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(prepared.join("comparison.json")).unwrap()).unwrap();
    assert_eq!(manifest["format"], "recode-fixture-comparison-input@v2");
    assert_eq!(manifest["suite"], "recode-project-eval@v3");
    assert_eq!(manifest["arms"][0]["agent"], "Recodeing");
    assert_eq!(manifest["arms"][1]["agent"], "Other agent");
    assert_eq!(manifest["runs"][0]["state"], "not_run");
    assert!(manifest["runs"][0]["fixture_dir"].is_null());
    assert!(manifest["runs"][0]["metrics"]["elapsed_ms"].is_null());
    assert_eq!(manifest["runs"][1]["state"], "not_run");
    let initial = command_text(&prepared, "comparison.json");
    assert!(!initial.status.success());
    assert!(String::from_utf8_lossy(&initial.stdout).contains("unscored (not run)"));

    for arm in ["first", "second"] {
        for name in ["src/config.py", "docs/config.md", "examples/config.txt"] {
            let path = prepared.join(arm).join(name);
            let contents = fs::read_to_string(&path).unwrap();
            fs::write(path, contents.replace("MAX_RETRIES", "RETRY_LIMIT")).unwrap();
        }
    }
    for run in manifest["runs"].as_array_mut().unwrap() {
        let arm = run["arm"].as_str().unwrap().to_owned();
        run["state"] = json!("completed");
        run["fixture_dir"] = json!(arm);
    }
    fs::write(prepared.join("comparison.json"), manifest.to_string()).unwrap();
    let result = command_text(&prepared, "comparison.json");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("Both passed: 1"));
    assert!(!root.join("unused-home").exists());

    let defaults = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("RECODE_HOME", root.join("unused-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(["evaluate", "prepare", CASE, "--directory", "defaults"])
        .output()
        .unwrap();
    assert!(defaults.status.success());
    let manifest: Value =
        serde_json::from_slice(&fs::read(root.join("defaults/comparison.json")).unwrap()).unwrap();
    assert_eq!(manifest["arms"][0]["agent"], "First agent");
    assert_eq!(manifest["arms"][1]["agent"], "Second agent");
}

#[test]
fn prepare_refuses_existing_paths_and_unsafe_inputs_before_writing() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("existing")).unwrap();
    fs::write(root.join("existing/sentinel"), "keep").unwrap();
    let existing = prepare(root, CASE, "existing", "First", "Second");
    assert!(!existing.status.success());
    assert!(existing.stdout.is_empty());
    assert!(String::from_utf8_lossy(&existing.stderr).contains("already exists"));
    assert_eq!(
        fs::read_to_string(root.join("existing/sentinel")).unwrap(),
        "keep"
    );
    assert!(!root.join("existing/first").exists());
    symlink(root.join("existing"), root.join("link")).unwrap();
    let linked = prepare(root, CASE, "link", "First", "Second");
    assert!(!linked.status.success());
    assert_eq!(
        fs::read_to_string(root.join("existing/sentinel")).unwrap(),
        "keep"
    );
    let unknown = prepare(root, "not-a-fixture", "new", "First", "Second");
    assert!(!unknown.status.success());
    assert!(!root.join("new").exists());
    let fake_secret = format!("ghp_{}", "a".repeat(36));
    let unsafe_name = prepare(root, CASE, "new", &fake_secret, "Second");
    assert!(!unsafe_name.status.success());
    assert!(unsafe_name.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&unsafe_name.stderr).contains(&fake_secret));
    assert!(!root.join("new").exists());
    let unsafe_path = "direction-\u{202e}name";
    let directional = prepare(root, CASE, unsafe_path, "First", "Second");
    assert!(!directional.status.success());
    assert!(directional.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&directional.stderr).contains('\u{202e}'));
    assert!(!root.join(unsafe_path).exists());
    let missing_parent = prepare(root, CASE, "missing/new", "First", "Second");
    assert!(!missing_parent.status.success());
    assert!(!root.join("missing").exists());
}

#[test]
fn comparison_regrades_each_pair_and_keeps_unknowns_separate() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut input = manifest(5);
    let mut runs = Vec::new();
    for (attempt, first, second) in [
        (1, true, true),
        (2, true, false),
        (3, false, true),
        (4, false, false),
    ] {
        for (arm, solved) in [("first", first), ("second", second)] {
            let path = create(root, &format!("private-fixture-{attempt}-{arm}"), solved);
            runs.push(json!({
                "case":CASE,"attempt":attempt,"arm":arm,"state":"completed","fixture_dir":path,
                "metrics":{"elapsed_ms":200,"input_tokens":null,"output_tokens":0,"cost_micro_usd":null}
            }));
        }
    }
    runs.push(json!({"case":CASE,"attempt":5,"arm":"first","state":"errored"}));
    runs.push(
        json!({"case":CASE,"attempt":5,"arm":"second","state":"completed","fixture_dir":"missing"}),
    );
    input["runs"] = json!(runs);
    save(root, &input);
    let output = command(root, "comparison.json");
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["format"], "recode-fixture-comparison@v3");
    assert_eq!(report["grader_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        report["summary"],
        json!({
            "both_passed":1,"first_only":1,"second_only":1,"neither_passed":1,"unscored":1
        })
    );
    assert_eq!(report["pairs"][4]["results"][0]["reason"], "run_errored");
    assert_eq!(
        report["pairs"][4]["results"][1]["reason"],
        "fixture_unavailable"
    );
    assert_eq!(
        report["pairs"][0]["results"][0]["metrics"]["output_tokens"],
        0
    );
    assert!(report["pairs"][0]["results"][0]["metrics"]["input_tokens"].is_null());
    assert!(report["pairs"][0]["results"][0]["metrics"]["cost_micro_usd"].is_null());
    assert_eq!(
        report["pairs"][0]["metric_differences"]["elapsed_ms"],
        json!({"first_vs_second":"equal", "absolute_difference":"0"})
    );
    assert!(report["pairs"][0]["metric_differences"]["input_tokens"].is_null());
    assert_eq!(
        report["pairs"][0]["metric_differences"]["output_tokens"],
        json!({"first_vs_second":"equal", "absolute_difference":"0"})
    );
    assert!(report["pairs"][4]["metric_differences"]["elapsed_ms"].is_null());
    assert!(report["arms"][1]["version"].is_null());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("private-fixture"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("fixture_dir"));
    assert!(!root.join("unused-home").exists());
}

#[test]
fn metric_differences_preserve_missing_values_and_large_counts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut input = manifest(2);
    input["runs"] = json!([
        {"case":CASE,"attempt":1,"arm":"first","state":"completed",
         "fixture_dir":create(root,"first-complete",true),
         "metrics":{"elapsed_ms":100,"input_tokens":0,"output_tokens":u64::MAX,"cost_micro_usd":7}},
        {"case":CASE,"attempt":1,"arm":"second","state":"completed",
         "fixture_dir":create(root,"second-complete",false),
         "metrics":{"elapsed_ms":60,"input_tokens":20,"output_tokens":0,"cost_micro_usd":null}},
        {"case":CASE,"attempt":2,"arm":"first","state":"interrupted",
         "metrics":{"elapsed_ms":1,"input_tokens":3}},
        {"case":CASE,"attempt":2,"arm":"second","state":"completed",
         "fixture_dir":create(root,"second-later",true),
         "metrics":{"elapsed_ms":4,"input_tokens":5}}
    ]);
    save(root, &input);
    let output = command(root, "comparison.json");
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let differences = &report["pairs"][0]["metric_differences"];
    assert_eq!(
        differences["elapsed_ms"],
        json!({"first_vs_second":"higher", "absolute_difference":"40"})
    );
    assert_eq!(
        differences["input_tokens"],
        json!({"first_vs_second":"lower", "absolute_difference":"20"})
    );
    assert_eq!(
        differences["output_tokens"],
        json!({"first_vs_second":"higher", "absolute_difference":u64::MAX.to_string()})
    );
    assert!(differences["cost_micro_usd"].is_null());
    for name in [
        "elapsed_ms",
        "input_tokens",
        "output_tokens",
        "cost_micro_usd",
    ] {
        assert!(report["pairs"][1]["metric_differences"][name].is_null());
    }
    let text = command_text(root, "comparison.json");
    assert!(!text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains(&format!("output {} tokens", u64::MAX)));
    assert!(text.contains(&format!(
        "Output tokens: first higher by {} tokens",
        u64::MAX
    )));
}

#[test]
fn text_comparison_explains_outcomes_and_available_differences() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut input = manifest(1);
    input["runs"] = json!([
        {"case":CASE,"attempt":1,"arm":"first","state":"completed",
         "fixture_dir":create(root,"private-first",true),
         "metrics":{"elapsed_ms":100,"input_tokens":0,"output_tokens":2,"cost_micro_usd":7}},
        {"case":CASE,"attempt":1,"arm":"second","state":"completed",
         "fixture_dir":create(root,"private-second",false),
         "metrics":{"elapsed_ms":60,"input_tokens":20,"output_tokens":2,"cost_micro_usd":null}}
    ]);
    save(root, &input);
    let output = command_text(root, "comparison.json");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("First: first (Recodeing)"));
    assert!(text.contains("Second: second (Other)"));
    assert!(text.contains("project-config-rename - attempt 1"));
    assert!(text.contains("first: passed"));
    assert!(text.contains("second: failed (fixture did not match)"));
    assert!(
        text.contains("Reported: time 100 ms, input 0 tokens, output 2 tokens, cost 7 micro-USD")
    );
    assert!(text.contains("Reported: time 60 ms, input 20 tokens, output 2 tokens, cost unknown"));
    assert!(text.contains("Time: first higher by 40 ms"));
    assert!(text.contains("Input tokens: first lower by 20 tokens"));
    assert!(text.contains("Output tokens: equal"));
    assert!(text.contains("Cost: unknown"));
    assert!(text.contains("Only first passed: 1"));
    assert!(text.contains("operator-supplied"));
    assert!(!text.contains("private-first"));
    assert!(!text.contains("private-second"));
}

#[test]
fn text_comparison_reports_unscored_pairs_and_returns_failure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut input = manifest(3);
    input["runs"] = json!([
        {"case":CASE,"attempt":1,"arm":"first","state":"interrupted",
         "metrics":{"elapsed_ms":5}},
        {"case":CASE,"attempt":1,"arm":"second","state":"completed",
         "fixture_dir":create(root,"private-second",true),"metrics":{"elapsed_ms":10}},
        {"case":CASE,"attempt":2,"arm":"first","state":"errored"},
        {"case":CASE,"attempt":2,"arm":"second","state":"not_run"},
        {"case":CASE,"attempt":3,"arm":"second","state":"completed","fixture_dir":"missing"}
    ]);
    save(root, &input);
    let output = command_text(root, "comparison.json");
    assert!(!output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("first: unscored (run interrupted)"));
    assert!(text.contains("second: passed"));
    assert!(text.contains(
        "Reported (possibly partial): time 5 ms, input unknown, output unknown, cost unknown"
    ));
    assert!(text.contains("Time: unknown"));
    assert!(text.contains("first: unscored (run errored)"));
    assert!(text.contains("second: unscored (not run)"));
    assert!(text.contains("first: unscored (missing run)"));
    assert!(text.contains("second: unscored (fixture unavailable)"));
    assert!(text.contains("Unscored: 3"));
    assert!(text.contains("operator-supplied"));
    assert!(!text.contains("private-second"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unscored pairs"));
}

#[test]
fn all_scored_pairs_succeed_even_if_a_fixture_fails() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut input = manifest(1);
    input["runs"] = json!([
        {"case":CASE,"attempt":1,"arm":"first","state":"completed","fixture_dir":create(root,"solved",true)},
        {"case":CASE,"attempt":1,"arm":"second","state":"completed","fixture_dir":create(root,"unsolved",false)}
    ]);
    save(root, &input);
    let output = command(root, "comparison.json");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["summary"]["first_only"], 1);
    assert_eq!(report["summary"]["unscored"], 0);
    assert_eq!(report["pairs"][0]["results"][1]["outcome"], "failed");
}

#[test]
fn missing_interrupted_and_not_run_are_unscored() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut input = manifest(2);
    input["runs"] = json!([
        {"case":CASE,"attempt":1,"arm":"first","state":"interrupted"},
        {"case":CASE,"attempt":1,"arm":"second","state":"not_run"}
    ]);
    save(root, &input);
    let output = command(root, "comparison.json");
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["summary"]["unscored"], 2);
    assert_eq!(
        report["pairs"][0]["results"][0]["reason"],
        "run_interrupted"
    );
    assert_eq!(report["pairs"][0]["results"][1]["reason"], "not_run");
    assert_eq!(report["pairs"][1]["results"][0]["reason"], "missing_run");
}

#[test]
fn each_case_is_graded_with_its_own_fixture_rules() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let port = root.join("port");
    eval::create_project_fixture("project-port-update", &port).unwrap();
    for name in ["config/server.json", "docs/quickstart.md"] {
        let path = port.join(name);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(path, text.replace("8080", "8443")).unwrap();
    }
    fs::write(
        port.join("config/server.json"),
        r#"{"api":{"host":"127.0.0.1","port":8.443e3},"debug":false}"#,
    )
    .unwrap();
    let mut input = manifest(1);
    input["cases"] = json!([CASE, "project-port-update"]);
    input["runs"] = json!([
        {"case":CASE,"attempt":1,"arm":"first","state":"completed","fixture_dir":create(root,"rename",true)},
        {"case":"project-port-update","attempt":1,"arm":"second","state":"completed","fixture_dir":port}
    ]);
    save(root, &input);
    let output = command(root, "comparison.json");
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["pairs"][0]["results"][0]["outcome"], "passed");
    assert_eq!(report["pairs"][0]["results"][1]["reason"], "missing_run");
    assert_eq!(report["pairs"][1]["results"][0]["reason"], "missing_run");
    assert_eq!(report["pairs"][1]["results"][1]["outcome"], "passed");
    assert_eq!(report["summary"]["unscored"], 2);
}

#[test]
fn invalid_or_reused_inputs_are_rejected_before_a_report() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let shared = create(root, "same", true);
    let mut input = manifest(1);
    input["runs"] = json!([
        {"case":CASE,"attempt":1,"arm":"first","state":"completed","fixture_dir":shared},
        {"case":CASE,"attempt":1,"arm":"second","state":"completed","fixture_dir":"same/."}
    ]);
    save(root, &input);
    let output = command(root, "comparison.json");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("distinct fixture"));

    input["runs"][1]["arm"] = json!("first");
    save(root, &input);
    let output = command(root, "comparison.json");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("appears more than once"));

    input["runs"] = json!([]);
    input["suite"] = json!("some-other-version");
    save(root, &input);
    assert!(!command(root, "comparison.json").status.success());

    input["suite"] = json!("recode-project-eval@v1");
    save(root, &input);
    let old_suite = command(root, "comparison.json");
    assert!(!old_suite.status.success());
    assert!(old_suite.stdout.is_empty());

    input["suite"] = json!("recode-project-eval@v2");
    save(root, &input);
    let old_suite = command(root, "comparison.json");
    assert!(!old_suite.status.success());
    assert!(old_suite.stdout.is_empty());

    input["suite"] = json!("recode-project-eval@v3");
    input["format"] = json!("recode-fixture-comparison-input@v1");
    save(root, &input);
    let old_format = command(root, "comparison.json");
    assert!(!old_format.status.success());
    assert!(old_format.stdout.is_empty());

    input["format"] = json!("recode-fixture-comparison-input@v2");
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    input["arms"][0]["agent"] = json!(secret);
    save(root, &input);
    let output = command(root, "comparison.json");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains(secret));
}

#[test]
fn nested_fixture_directories_are_rejected_before_a_report() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let parent = create(root, "parent", true);
    fs::create_dir(Path::new(&parent).join(".git")).unwrap();
    let nested = create(root, "parent/.git/nested", true);
    for (first, second) in [(&parent, &nested), (&nested, &parent)] {
        let mut input = manifest(1);
        input["runs"] = json!([
            {"case":CASE,"attempt":1,"arm":"first","state":"completed","fixture_dir":first},
            {"case":CASE,"attempt":1,"arm":"second","state":"completed","fixture_dir":second}
        ]);
        save(root, &input);
        let output = command(root, "comparison.json");
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("overlapping"));
    }
}

#[test]
fn hardlinked_fixture_files_make_comparison_unscored() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let first = create(root, "first", true);
    let second = create(root, "second", true);
    let first_file = Path::new(&first).join("src/config.py");
    let second_file = Path::new(&second).join("src/config.py");
    fs::remove_file(&second_file).unwrap();
    fs::hard_link(&first_file, &second_file).unwrap();
    let mut input = manifest(1);
    input["runs"] = json!([
        {"case":CASE,"attempt":1,"arm":"first","state":"completed","fixture_dir":first},
        {"case":CASE,"attempt":1,"arm":"second","state":"completed","fixture_dir":second}
    ]);
    save(root, &input);
    let output = command(root, "comparison.json");
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["summary"]["unscored"], 1);
    assert_eq!(
        report["pairs"][0]["results"][0]["reason"],
        "fixture_unavailable"
    );
    assert_eq!(
        report["pairs"][0]["results"][1]["reason"],
        "fixture_unavailable"
    );
}

#[test]
fn manifest_reading_is_bounded_and_does_not_follow_links() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    save(root, &manifest(1));
    symlink(root.join("comparison.json"), root.join("link.json")).unwrap();
    for name in ["link.json", "../comparison.json"] {
        let output = command(root, name);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    fs::write(root.join("large.json"), vec![b'x'; 128 * 1024 + 1]).unwrap();
    let output = command(root, "large.json");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("128 KiB"));
    fs::write(root.join("invalid.json"), "private malformed content").unwrap();
    let output = command(root, "invalid.json");
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("private malformed content"));
}
