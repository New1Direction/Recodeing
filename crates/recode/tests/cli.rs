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
