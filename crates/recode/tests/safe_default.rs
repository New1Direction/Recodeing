//! The default: someone who has not chosen works inside the project without being asked, and
//! commands run in the booth. A destructive or outward-facing command still needs a question. A
//! run that
//! cannot ask never waits for an answer, never acts as `free`, and ends with a coded error
//! that names the flag to pass.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// One file write, one command, then a reply.
const WRITE_THEN_RUN: &str = r#"{"format":"recode-mock@v1","steps":[
  {"tool_calls":[{"name":"write_file","input":{"path":"marker","content":"changed"}}]},
  {"tool_calls":[{"name":"execute_command","input":{"command":"printf hi > hi.txt"}}]},
  {"text":"Finished."}]}"#;

/// A destructive command (it would delete `keep`), then a reply.
const DESTRUCTIVE: &str = r#"{"format":"recode-mock@v1","steps":[
  {"tool_calls":[{"name":"execute_command","input":{"command":"rm -rf keep"}}]},
  {"text":"Finished."}]}"#;

/// One command, then a reply.
const RUN_ONLY: &str = r#"{"format":"recode-mock@v1","steps":[
  {"tool_calls":[{"name":"execute_command","input":{"command":"printf hi > hi.txt"}}]},
  {"text":"Finished."}]}"#;

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
}

impl Fixture {
    fn new(script: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        fs::create_dir(project.join("keep")).unwrap();
        fs::write(project.join("keep/file"), "kept").unwrap();
        fs::write(root.join("script.json"), script).unwrap();
        Self {
            _temp: temp,
            root,
            project,
        }
    }

    fn script(&self) -> String {
        self.root.join("script.json").display().to_string()
    }

    fn recode_home(&self) -> PathBuf {
        self.root.join("recode-home")
    }

    /// The person's own settings file.
    fn user_settings(&self, text: &str) {
        let file = self.recode_home().join("config/settings.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    /// A settings file shipped inside the project, as a cloned repository could.
    fn project_settings(&self, text: &str) {
        let file = self.project.join(".recode/settings.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with_stdin(args, None)
    }

    /// Standard input is never a terminal here, so nothing can be asked.
    fn run_with_stdin(&self, args: &[&str], input: Option<&[u8]>) -> Output {
        self.run_as(&[], args, input)
    }

    /// With these variables as well.
    fn run_as(&self, variables: &[(&str, &str)], args: &[&str], input: Option<&[u8]>) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
            .args(["--no-save", "--mock", &self.script()])
            .args(args)
            .current_dir(&self.project)
            .env_clear()
            .env("HOME", &self.root)
            .env("RECODE_HOME", self.recode_home())
            .env("PATH", "/usr/bin:/bin")
            .envs(variables.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        if let Some(input) = input {
            stdin.write_all(input).unwrap();
        }
        drop(stdin);
        child.wait_with_output().unwrap()
    }

    fn changed(&self, name: &str) -> bool {
        self.project.join(name).exists()
    }

    fn deleted_keep(&self) -> bool {
        !self.project.join("keep/file").exists()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn assert_names_the_gate_flags(text: &str) {
    assert!(text.contains("approval_unavailable"), "{text}");
    assert!(text.contains("--gate free"), "{text}");
    assert!(text.contains("--full-auto"), "{text}");
}

#[test]
fn a_one_shot_run_with_no_choice_works_inside_the_project() {
    let fx = Fixture::new(WRITE_THEN_RUN);
    let output = fx.run(&["-x", "Write the file"]);
    let stderr = text(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        fx.changed("marker"),
        "the write inside the project must happen"
    );
    // The command ran in the sandbox, or the sandbox could not start here and the command was
    // refused with the flag that runs it without the sandbox; it never ran unconfined.
    let refused = stderr.contains("--booth off") && !fx.changed("hi.txt");
    assert!(fx.changed("hi.txt") || refused, "{stderr}");
    assert!(!stderr.contains("unconfined"), "{stderr}");
    // Nothing was chosen, so no permission line is printed, and nothing needed approval.
    assert!(!stderr.contains("permission mode:"), "{stderr}");
    assert!(!stderr.contains("approval_unavailable"), "{stderr}");
}

#[test]
fn a_one_shot_run_with_no_choice_refuses_a_destructive_command_with_a_coded_error() {
    let fx = Fixture::new(DESTRUCTIVE);
    let output = fx.run(&["-x", "Clean up"]);
    let stderr = text(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(!fx.deleted_keep(), "the destructive command must not run");
    // The model was told and the turn finished; nothing waited for an answer.
    assert!(text(&output.stdout).contains("Finished."), "{stderr}");
    assert!(!stderr.contains("permission mode:"), "{stderr}");
    assert!(stderr.contains("permission mode is workspace"), "{stderr}");
    assert_names_the_gate_flags(&stderr);
    assert!(stderr.contains("1 action needed approval"), "{stderr}");
}

#[test]
fn piped_prompts_with_no_choice_cannot_ask_either() {
    let fx = Fixture::new(DESTRUCTIVE);
    let output = fx.run_with_stdin(&[], Some(b"Write the file\n"));
    let stderr = text(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(!fx.deleted_keep());
    assert_names_the_gate_flags(&stderr);
}

#[test]
fn json_output_with_no_choice_reports_the_refusal_as_a_failure() {
    let fx = Fixture::new(DESTRUCTIVE);
    let output = fx.run(&["--output-format", "json", "-x", "Write the file"]);
    assert!(!output.status.success(), "{}", text(&output.stderr));
    assert!(!fx.deleted_keep());
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(payload["ok"], false, "{payload}");
    assert_eq!(payload["code"], "approval_unavailable", "{payload}");
    assert_names_the_gate_flags(payload["error"].as_str().unwrap());
    assert_eq!(payload["text"], "Finished.", "{payload}");
}

#[test]
fn stream_json_with_no_choice_ends_with_a_failed_result_line() {
    let fx = Fixture::new(DESTRUCTIVE);
    let output = fx.run(&["--stream-json", "-x", "Write the file"]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(!fx.deleted_keep());
    let stdout = text(&output.stdout);
    let result: serde_json::Value = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .rfind(|line| line["type"] == "result")
        .unwrap_or_else(|| panic!("no result line: {stdout}"));
    assert_eq!(result["is_error"], true, "{result}");
    assert_eq!(result["error_code"], "approval_unavailable", "{result}");
    assert_names_the_gate_flags(result["error"].as_str().unwrap());
    assert_eq!(
        result["permission_denials"].as_array().map(Vec::len),
        Some(1),
        "{result}"
    );
}

#[test]
fn a_read_only_question_with_no_choice_still_succeeds() {
    let fx = Fixture::new(r#"{"format":"recode-mock@v1","steps":[{"text":"It parses input."}]}"#);
    let output = fx.run(&["-x", "What does main.rs do?"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("It parses input."));
}

#[test]
fn an_explicit_ask_keeps_its_exit_status() {
    let fx = Fixture::new(WRITE_THEN_RUN);
    let output = fx.run(&["--gate", "ask", "-x", "Write the file"]);
    let stderr = text(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(!fx.changed("marker"));
    assert!(stderr.contains("permission mode: ask (flag)"), "{stderr}");
    assert!(!stderr.contains("approval_unavailable)"), "{stderr}");
}

/// Nobody watches such a run. That it did nothing must show in how it ended.
#[test]
fn a_walk_away_run_that_was_refused_something_has_failed_at_a_chosen_level_too() {
    // Leaving the sandbox needs an answer at every level.
    let outside = r#"{"format":"recode-mock@v1","steps":[
        {"tool_calls":[{"name":"execute_command","input":{"command":"echo hi > hi.txt","outside_sandbox":true}}]},
        {"text":"Finished."}]}"#;
    let (more, full) = (
        "start it at a level that allows more",
        "only with Full Access",
    );
    for (level, script, untouched, way_out) in [
        ("ask", WRITE_THEN_RUN, "marker", more),
        ("free", outside, "hi.txt", full),
    ] {
        let fx = Fixture::new(script);
        let args = ["--gate", level, "--stream-json", "-x", "Write the file"];
        let output = fx.run_as(&[("RECODE_WALKAWAY_RUN_ID", "wa-1")], &args, None);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{level}: {}",
            text(&output.stderr)
        );
        assert!(!fx.changed(untouched), "{level}");
        let stdout = text(&output.stdout);
        let result: serde_json::Value =
            serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
        assert_eq!(result["error_code"], "approval_unavailable", "{result}");
        let why = result["error"].as_str().unwrap();
        assert!(why.contains(way_out), "{why}");
    }
}

#[test]
fn an_empty_name_of_a_walk_away_run_is_none() {
    let fx = Fixture::new(WRITE_THEN_RUN);
    let args = ["--gate", "ask", "-x", "Write the file"];
    let output = fx.run_as(&[("RECODE_WALKAWAY_RUN_ID", "")], &args, None);
    assert!(output.status.success(), "{}", text(&output.stderr));
}

#[test]
fn the_old_behaviour_is_one_flag_away() {
    let fx = Fixture::new(WRITE_THEN_RUN);
    let output = fx.run(&["--gate", "free", "--booth", "off", "-x", "Write the file"]);
    let stderr = text(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(fx.changed("marker"));
    assert!(fx.changed("hi.txt"));
    assert!(stderr.contains("unconfined (booth is off)"), "{stderr}");
}

#[test]
fn the_users_own_settings_file_is_honoured() {
    let fx = Fixture::new(WRITE_THEN_RUN);
    fx.user_settings(r#"{ "gate": { "mode": "free" }, "booth": { "mode": "off" } }"#);
    let output = fx.run(&["-x", "Write the file"]);
    let stderr = text(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(fx.changed("marker"));
    assert!(fx.changed("hi.txt"));
    assert!(
        stderr.contains(
            "permission mode: free (your settings); command sandbox: off (your settings)"
        ),
        "{stderr}"
    );
    // A flag still wins over the file.
    let fx = Fixture::new(WRITE_THEN_RUN);
    fx.user_settings(r#"{ "gate": { "mode": "free" } }"#);
    let output = fx.run(&["--gate", "ask", "-x", "Write the file"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(!fx.changed("marker"));
}

#[test]
fn a_cloned_projects_settings_cannot_turn_the_default_off() {
    let fx = Fixture::new(DESTRUCTIVE);
    fx.project_settings(r#"{ "gate": { "mode": "free" }, "booth": { "mode": "off" } }"#);
    let output = fx.run(&["-x", "Write the file"]);
    let stderr = text(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(!fx.deleted_keep());
    assert!(stderr.contains("gate.mode, booth.mode"), "{stderr}");
    assert!(stderr.contains("permission mode is workspace"), "{stderr}");
    assert!(!stderr.contains("booth is off"), "{stderr}");
}

#[test]
fn a_swarm_with_no_chosen_mode_is_not_stopped_for_want_of_a_mode() {
    // No steps: the run fails at its first model request, not before it for want of a mode.
    let fx = Fixture::new(r#"{"format":"recode-mock@v1","steps":[]}"#);
    let output = fx.run(&["--swarm", "-x", "Change the file"]);
    let stderr = text(&output.stderr);
    assert!(!stderr.contains("approval_unavailable"), "{stderr}");
    assert!(!stderr.contains("Nothing was sent to a model"), "{stderr}");
}

#[test]
fn worktree_tasks_with_no_chosen_mode_are_not_stopped_for_want_of_a_mode() {
    let fx = Fixture::new(r#"{"format":"recode-mock@v1","steps":[]}"#);
    let output = fx.run(&["--worktree-task", "Change the file"]);
    let stderr = text(&output.stderr);
    assert!(!stderr.contains("approval_unavailable"), "{stderr}");
    assert!(!stderr.contains("Nothing was sent to a model"), "{stderr}");
}

#[test]
fn commands_under_the_default_booth_never_run_unconfined() {
    let fx = Fixture::new(RUN_ONLY);
    let output = fx.run(&["--gate", "free", "-x", "Run it"]);
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("permission mode: free (flag); command sandbox: required (default)"),
        "{stderr}"
    );
    assert!(!stderr.contains("unconfined"), "{stderr}");
    // Either the sandbox confined the command, or it could not start and the command was
    // refused with the flag that runs it without the sandbox.
    let confined = stderr.contains("sandbox requested");
    let refused = stderr.contains("--booth off") && !fx.changed("hi.txt");
    assert!(confined || refused, "{stderr}");
}

/// On Linux, Landlock cannot keep a `.git` folder read-only inside the project, so the default
/// booth does not try: a command in a git repository runs confined, and the run says `.git` is not
/// protected. (Asking it to try refused every command in every git repository.)
#[cfg(target_os = "linux")]
#[test]
fn on_linux_the_default_booth_runs_commands_in_a_git_repository() {
    let fx = Fixture::new(RUN_ONLY);
    fs::create_dir(fx.project.join(".git")).unwrap();
    let output = fx.run(&["--gate", "free", "-x", "Run it"]);
    let stderr = text(&output.stderr);
    assert!(fx.changed("hi.txt"), "{stderr}");
    assert!(stderr.contains("sandbox requested"), "{stderr}");
    assert!(stderr.contains(".git is not protected"), "{stderr}");
    assert!(!stderr.contains("unconfined"), "{stderr}");
}
