//! `limits` from the settings file and the flags that limit a run, kept by the real program.

mod common;
#[path = "common/project.rs"]
mod project;

use project::{OPEN, Project};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Run a task whose model reads `path` again and again, with these limits in the settings.
fn run(home: &Path, limits: Value, path: &str, extra: &[&str]) -> Output {
    let (project, config) = (home.join("project"), home.join("recode-home/config"));
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&config).unwrap();
    fs::write(project.join("a.txt"), "a\n").unwrap();
    fs::write(
        config.join("settings.json"),
        json!({"limits": limits}).to_string(),
    )
    .unwrap();
    let read = json!({"tool_calls": [{"name": "read_file", "input": {"path": path}}]});
    let mut steps = vec![read; 8];
    steps.push(json!({"text": "Finished after eight."}));
    let script = home.join("script.json");
    fs::write(
        &script,
        json!({"format": "recode-mock@v1", "steps": steps}).to_string(),
    )
    .unwrap();
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(common::pinned_modes(&[]))
        .arg("--mock")
        .arg(&script)
        .args(extra)
        .args(["-x", "go"])
        .current_dir(&project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("TMPDIR", home)
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn limits_in_your_settings_end_the_turn_and_say_which() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let steps = run(home, json!({"max_steps": 3}), "a.txt", &[]);
    assert!(!steps.status.success());
    assert!(
        stderr(&steps).contains("limit of 3 model requests"),
        "{}",
        stderr(&steps)
    );
    // A larger total for the run does not lift the limit of a turn.
    let steps = run(
        home,
        json!({"max_steps": 3}),
        "a.txt",
        &["--max-requests", "200"],
    );
    assert!(
        stderr(&steps).contains("limit of 3 model requests"),
        "{}",
        stderr(&steps)
    );

    let failures = run(
        home,
        json!({"max_identical_failures": 4}),
        "missing.txt",
        &[],
    );
    assert!(!failures.status.success());
    assert!(
        stderr(&failures).contains("`read_file` call failed 4 times"),
        "{}",
        stderr(&failures)
    );

    let none = run(home, json!({}), "missing.txt", &[]);
    assert!(none.status.success(), "{}", stderr(&none));
}

#[test]
fn a_limit_of_zero_is_refused_by_name() {
    for name in ["max_steps", "max_identical_failures"] {
        let temp = tempfile::tempdir().unwrap();
        let output = run(temp.path(), json!({name: 0}), "a.txt", &[]);
        assert!(!output.status.success());
        let said = stderr(&output);
        assert!(said.contains(name) && said.contains("at least 1"), "{said}");
    }
}

/// The variable a remote agent's machine is given.
const MAX_COST: &str = "RECODE_MAX_COST_MICRO_USD";

/// The tokens of one scripted reply.
const COSTS_200: Tokens = Tokens {
    input: 100,
    output: 100,
};

#[derive(serde::Serialize)]
struct Tokens {
    input: u32,
    output: u32,
}

/// Run three model requests that cost, and could at most cost, 200 micro-dollars each, with this
/// ceiling in the settings and this value in the environment. The model's name is not in
/// Recodeing's price table, so the script's own price holds.
fn run_priced(setting: Option<u64>, outside: Option<&OsStr>, extra: &[&str]) -> Output {
    let third = json!({"text": "The third request was sent.", "usage": COSTS_200});
    run_priced_until(third, setting, outside, extra)
}

/// [`run_priced`] with another third step.
fn run_priced_until(
    third: Value,
    setting: Option<u64>,
    outside: Option<&OsStr>,
    extra: &[&str],
) -> Output {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let (project, config) = (home.join("project"), home.join("recode-home/config"));
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&config).unwrap();
    if let Some(limit) = setting {
        fs::write(
            config.join("settings.json"),
            json!({"limits": {"max_cost_micro_usd": limit}}).to_string(),
        )
        .unwrap();
    }
    let look = json!({"tool_calls": [{"name": "list_files", "input": {}}], "usage": COSTS_200});
    let script = home.join("script.json");
    fs::write(
        &script,
        json!({
            "format": "recode-mock@v1",
            "caps": {"vision": false, "tools": true, "efforts": [], "brisk": false,
                     "price": {"input": 0, "output": 2_000_000, "cache_read": 0, "cache_write": 0}},
            "steps": [
                {"text": "The first request was sent.", "usage": COSTS_200,
                 "tool_calls": [{"name": "list_files", "input": {}}]},
                look,
                third
            ]
        })
        .to_string(),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
    command
        .args(common::pinned_modes(&[]))
        .args(["--no-save", "--model", "mock-model"])
        .args(["--output-per-request", "100", "--mock"])
        .arg(&script)
        .args(extra)
        .args(["-x", "go"])
        .current_dir(&project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("TMPDIR", home)
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null());
    if let Some(value) = outside {
        command.env(MAX_COST, value);
    }
    command.output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The run stopped at a ceiling of `limit`, after its second request and before its third.
fn assert_stopped_at(limit: u64, output: &Output) {
    let said = stderr(output);
    assert!(!output.status.success(), "{said}");
    assert!(
        said.contains(&format!("spend ceiling of {limit}")),
        "{said}"
    );
    let text = stdout(output);
    assert!(text.contains("The first request was sent."), "{text}");
    assert!(!text.contains("The third request was sent."), "{text}");
}

#[test]
fn a_ceiling_from_the_environment_holds_when_the_settings_have_none() {
    let output = run_priced(None, Some(OsStr::new("500")), &[]);
    assert_stopped_at(500, &output);
    // Unplugged mode keeps it too.
    let output = run_priced(None, Some(OsStr::new("500")), &["--unplugged"]);
    let said = stderr(&output);
    assert!(!output.status.success(), "{said}");
    assert!(said.contains("spend ceiling of 500"), "{said}");
    // Room for all three requests is not in the way.
    let output = run_priced(None, Some(OsStr::new("600")), &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("The third request was sent."));
}

#[test]
fn a_ceiling_from_the_environment_lowers_the_one_in_the_settings_and_never_raises_it() {
    let lowered = run_priced(Some(5_000), Some(OsStr::new("500")), &[]);
    assert_stopped_at(500, &lowered);
    let kept = run_priced(Some(500), Some(OsStr::new("5000")), &[]);
    assert_stopped_at(500, &kept);
}

#[test]
fn a_ceiling_from_the_environment_that_cannot_be_read_stops_the_run_before_any_request() {
    // One more than the largest number a ceiling can be.
    let overflowing = "18446744073709551616";
    for bad in [
        "",
        " ",
        "0",
        "-7",
        "+7",
        "7.5",
        "7e3",
        " 700",
        "$7",
        overflowing,
    ] {
        for setting in [None, Some(5_000)] {
            let output = run_priced(setting, Some(OsStr::new(bad)), &[]);
            assert_refused(&output, bad);
        }
    }
}

#[cfg(unix)]
#[test]
fn a_ceiling_from_the_environment_that_is_not_text_stops_the_run() {
    use std::os::unix::ffi::OsStrExt;
    let output = run_priced(None, Some(OsStr::from_bytes(b"7\xff")), &[]);
    assert_refused(&output, "7\u{fffd}");
}

/// Nothing was sent, and the error has a code, names the variable and does not repeat its value.
fn assert_refused(output: &Output, bad: &str) {
    let said = stderr(output);
    assert!(!output.status.success(), "`{bad}` was accepted: {said}");
    assert!(
        said.contains(MAX_COST) && said.contains("(spend_ceiling_invalid)"),
        "`{bad}`: {said}"
    );
    assert!(
        !stdout(output).contains("The first request was sent."),
        "`{bad}`: a request was sent"
    );
    if bad.trim().len() > 1 {
        assert!(!said.contains(bad), "the value is repeated: {said}");
    }
}

/// Runs `prompts` as worktree tasks. Each writes a file and answers: two model requests.
fn run_worktree_tasks(prompts: &[&str], limits: &[&str]) -> Output {
    let project = Project::new();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", "-A"],
        &["commit", "-q", "-m", "first"],
    ] {
        let done = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(&project.root)
            .output()
            .unwrap();
        assert!(done.status.success(), "{}", stderr(&done));
    }
    let new = json!({"path": "new.txt", "content": "new\n"});
    let script = project.script(json!([
        {"tool_calls": [{"name": "write_file", "input": new}]},
        {"text": "Written."}
    ]));
    let mock = ["--mock", script.to_str().unwrap()];
    let tasks = prompts
        .iter()
        .flat_map(|prompt| ["--worktree-task", *prompt]);
    let args = [&OPEN[..], &mock, limits, &tasks.collect::<Vec<_>>()].concat();
    project.recode(&args).output().unwrap()
}

#[test]
fn every_limit_on_a_run_holds_for_worktree_tasks() {
    // One task needs two requests, so each of these has room for the first one only.
    for (limits, code) in [
        (&["--max-requests", "1"][..], "(request_limit)"),
        (
            &[
                "--output-per-request",
                "100",
                "--max-requested-output",
                "100",
            ],
            "(output_limit)",
        ),
        (
            &[
                "--max-reserved-micro-usd",
                "100",
                "--reserve-micro-usd-per-request",
                "100",
            ],
            "(cost_reservation_limit)",
        ),
    ] {
        let output = run_worktree_tasks(&["Write"], limits);
        let (told, used) = (stdout(&output), stderr(&output));
        assert!(!output.status.success(), "{limits:?}: {told}");
        assert!(told.contains(code), "{limits:?}: {told}");
        assert!(!told.contains("Written."), "{limits:?}: {told}");
        assert!(
            told.contains("is on the branch `recode/wt/task-1-"),
            "{told}"
        );
        let admitted = "[model requests admitted: 1; completed: 1;";
        assert!(used.contains(admitted), "{limits:?}: {used}");
    }
}

/// No model was asked, and nothing of it is left in the folder.
#[test]
fn worktree_tasks_do_not_start_in_a_folder_without_git() {
    let project = Project::new();
    let script = project.script(json!([{"text": "Written."}]));
    let tasks = ["--worktree-task", "Write", "--worktree-merge"];
    let mock = ["--mock", script.to_str().unwrap()];
    let args = [&OPEN[..], &mock, &tasks].concat();
    let output = project.recode(&args).output().unwrap();
    let said = stderr(&output);
    assert!(!output.status.success(), "{said}");
    assert!(
        said.contains("only in a project with Git for now"),
        "{said}"
    );
    let instead = "Without `--worktree-task`, one agent works in the folder itself";
    assert!(said.contains(instead), "{said}");
    let files = fs::read_dir(&project.root).unwrap().flatten();
    let mut names: Vec<_> = files.map(|file| file.file_name()).collect();
    names.sort_unstable();
    assert_eq!(names, ["a", "keep", "mine"]);
    assert!(!project.home().join("recode-home/data/copies").exists());
}

#[test]
fn worktree_tasks_share_one_limit_of_requests() {
    let enough = run_worktree_tasks(&["Write", "Write too"], &["--max-requests", "4"]);
    assert!(enough.status.success(), "{}", stdout(&enough));
    assert!(stderr(&enough).contains("[model requests admitted: 4;"));
    assert!(!stdout(&enough).contains("on the branch"));

    let short = run_worktree_tasks(&["Write", "Write too"], &["--max-requests", "3"]);
    let told = stdout(&short);
    assert!(!short.status.success(), "{told}");
    assert_eq!(told.matches("(request_limit)").count(), 1, "{told}");
    assert!(stderr(&short).contains("[model requests admitted: 3;"));
}

/// Whoever started the run counts its cost, also when it failed.
#[test]
fn a_run_that_fails_says_what_it_cost_unless_that_is_unknown() {
    let summary = |output: &Output| -> Value {
        assert!(!output.status.success());
        let summary: Value = serde_json::from_str(&stdout(output)).unwrap();
        assert_eq!(summary["ok"], false, "{summary}");
        summary
    };
    let json = ["--output-format", "json"];
    let stopped = summary(&run_priced(Some(500), None, &json));
    assert_eq!(stopped["usage"]["spent_micro_usd"], 400, "{stopped}");
    assert_eq!(stopped["usage"]["requests"], 2, "{stopped}");

    // The third request may have been billed, and nobody knows what.
    let lost = json!({"error": {"code": "outcome_unknown"}});
    let lost = summary(&run_priced_until(lost, Some(5_000), None, &json));
    assert_eq!(lost["usage"]["spent_micro_usd"], Value::Null, "{lost}");
    assert_eq!(lost["usage"]["requests"], 2, "{lost}");
}
