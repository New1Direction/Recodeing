use serde_json::{Value, json};
use std::fs;
use std::process::Command;

#[test]
fn paged_preview_is_visible_in_terminal_and_json_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let old = "\u{1}".repeat(6000);
    let new = "b".repeat(6000);
    fs::write(project.join("note.txt"), &old).unwrap();
    let script = dir.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"read_file", "input":{"path":"note.txt"}}]},
            {"tool_calls":[{"name":"patch", "input":{"dry_run":true, "diff_limit":2048, "edits":[
                {"path":"note.txt", "old_text":old, "new_text":new}
            ]}}]},
            {"text":"Previewed."}
        ]})
        .to_string(),
    )
    .unwrap();
    for json_mode in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        command
            .current_dir(&project)
            .env_clear()
            .env("HOME", dir.path())
            .env("RECODE_HOME", dir.path().join("recode-home"))
            .env("PATH", "/usr/bin:/bin")
            .args(["--no-save", "--mock"])
            .arg(&script)
            .args(["-x", "Preview the edit"]);
        if json_mode {
            command.arg("--stream-json");
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if json_mode {
            let results: Vec<Value> = String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let data = results
                .iter()
                .find(|value| value["tool"]["name"] == "patch")
                .map(|value| &value["tool"]["data"])
                .unwrap();
            assert_eq!(data["diff_offset"], 0);
            assert!(data["next_diff_offset"].as_u64().is_some());
            assert!(data["diff_page"].as_str().unwrap().len() <= 8192);
        } else {
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(stderr.contains("Next diff offset:"));
            assert!(!stderr.contains("[tool output shortened"));
            assert!(!stderr.contains('\u{1}'));
        }
        assert_eq!(
            fs::read_to_string(project.join("note.txt")).unwrap(),
            "\u{1}".repeat(6000)
        );
    }
}
