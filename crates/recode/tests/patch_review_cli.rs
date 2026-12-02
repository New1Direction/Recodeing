use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn preview(home: &Path, project: &Path, input: &str, args: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(["patch", "preview"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn direct_preview_pages_the_complete_diff_without_a_model_or_file_writes() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let old = "a".repeat(3000);
    let new = "b".repeat(3000);
    fs::write(project.join("note.txt"), &old).unwrap();
    let input = json!({"edits":[{"path":"note.txt", "old_text":old, "new_text":new}]}).to_string();
    let first = preview(dir.path(), &project, &input, &["--json"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first["format"], "recode-patch-preview-cli@v1");
    assert_eq!(first["ok"], true);
    let id = first["preview"]["review_id"].as_str().unwrap();
    let mut next = first["preview"]["next_diff_offset"].as_u64();
    let mut combined = first["preview"]["diff_page"].as_str().unwrap().to_owned();
    while let Some(offset) = next {
        let offset = offset.to_string();
        let page = preview(
            dir.path(),
            &project,
            &input,
            &["--json", "--review-id", id, "--diff-offset", &offset],
        );
        assert!(
            page.status.success(),
            "{}",
            String::from_utf8_lossy(&page.stderr)
        );
        let page: Value = serde_json::from_slice(&page.stdout).unwrap();
        assert_eq!(page["preview"]["review_id"], id);
        combined.push_str(page["preview"]["diff_page"].as_str().unwrap());
        next = page["preview"]["next_diff_offset"].as_u64();
        assert!(combined.len() < 20_000);
    }
    assert!(combined.contains(&"a".repeat(3000)));
    assert!(combined.contains(&"b".repeat(3000)));
    assert_eq!(
        fs::read_to_string(project.join("note.txt")).unwrap(),
        "a".repeat(3000)
    );
    assert!(!dir.path().join("recode-home").exists());
    let text = preview(dir.path(), &project, &input, &[]);
    assert!(text.status.success());
    assert!(String::from_utf8_lossy(&text.stdout).contains("Review ID:"));
}

#[test]
fn direct_preview_blocks_protected_paths_and_ambiguous_json() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    for path in [".env", ".ENV"] {
        fs::write(project.join(path), "private fixture").unwrap();
        let input =
            json!({"edits":[{"path":path, "old_text":"private fixture", "new_text":"new"}]})
                .to_string();
        let output = preview(dir.path(), &project, &input, &["--json"]);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("protected"));
        assert!(!String::from_utf8_lossy(&output.stdout).contains("private fixture"));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("private fixture"));
    }
    let duplicate = r#"{"edits":[{"path":"a", "path":".env", "old_text":"x", "new_text":"y"}]}"#;
    let output = preview(dir.path(), &project, duplicate, &["--json"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("duplicate"));
    let escape = json!({"edits":[{"path":"../other", "old_text":"x", "new_text":"y"}]}).to_string();
    assert!(
        !preview(dir.path(), &project, &escape, &["--json"])
            .status
            .success()
    );
    let unexpected = json!({"edits":[], "diff_offset":0}).to_string();
    assert!(
        !preview(dir.path(), &project, &unexpected, &["--json"])
            .status
            .success()
    );
    assert_eq!(
        fs::read_to_string(project.join(".env")).unwrap(),
        "private fixture"
    );
}

#[test]
fn direct_preview_rejects_oversized_input_before_parsing() {
    let dir = tempfile::tempdir().unwrap();
    let input_file = dir.path().join("oversized.json");
    fs::write(&input_file, vec![b' '; 4 * 1024 * 1024 + 1]).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(dir.path())
        .env_clear()
        .env("HOME", dir.path())
        .env("RECODE_HOME", dir.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(["patch", "preview", "--json"])
        .stdin(Stdio::from(fs::File::open(input_file).unwrap()))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("4 MiB"));
    assert!(output.stdout.is_empty());
    assert!(!dir.path().join("recode-home").exists());
}

#[test]
fn direct_preview_requires_home_to_check_protected_paths() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("note.txt"), "before").unwrap();
    let input =
        json!({"edits":[{"path":"note.txt", "old_text":"before", "new_text":"after"}]}).to_string();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(dir.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["patch", "preview", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("HOME is required"));
    assert!(output.stdout.is_empty());
    assert_eq!(
        fs::read_to_string(dir.path().join("note.txt")).unwrap(),
        "before"
    );
}

#[cfg(unix)]
#[test]
fn direct_preview_refuses_non_utf8_directory_configuration() {
    use std::os::unix::ffi::OsStringExt;

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("note.txt"), "before").unwrap();
    let input =
        json!({"edits":[{"path":"note.txt", "old_text":"before", "new_text":"after"}]}).to_string();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(dir.path())
        .env_clear()
        .env("HOME", dir.path())
        .env("RECODE_HOME", std::ffi::OsString::from_vec(vec![0xff]))
        .env("PATH", "/usr/bin:/bin")
        .args(["patch", "preview", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("RECODE_HOME must be UTF-8"));
    assert!(output.stdout.is_empty());
    assert_eq!(
        fs::read_to_string(dir.path().join("note.txt")).unwrap(),
        "before"
    );
}

#[test]
fn direct_preview_protects_configured_recode_data_inside_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let state = project.join("localstate");
    fs::create_dir_all(state.join("data")).unwrap();
    fs::write(state.join("data/note.txt"), "ordinary private content").unwrap();
    let input = json!({"edits":[{"path":"localstate/data/note.txt", "old_text":"ordinary", "new_text":"changed"}]}).to_string();
    let configurations = vec![state.as_os_str().to_os_string(), "localstate".into()];
    #[cfg(unix)]
    let configurations = {
        let mut configurations = configurations;
        std::os::unix::fs::symlink("localstate", project.join("state-link")).unwrap();
        configurations.push("state-link".into());
        configurations
    };
    for configured in &configurations {
        let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
            .current_dir(&project)
            .env_clear()
            .env("HOME", dir.path())
            .env("RECODE_HOME", configured)
            .env("PATH", "/usr/bin:/bin")
            .args(["patch", "preview", "--json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("protected"));
        assert!(output.stdout.is_empty());
    }
    assert_eq!(
        fs::read_to_string(state.join("data/note.txt")).unwrap(),
        "ordinary private content"
    );
}

#[test]
fn direct_preview_filters_terminal_controls_but_json_retains_page_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("note.txt"), "before\u{1}").unwrap();
    let input =
        json!({"edits":[{"path":"note.txt", "old_text":"before", "new_text":"after"}]}).to_string();
    let text = preview(dir.path(), &project, &input, &[]);
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(!text.contains('\u{1}'));
    assert!(text.contains('\u{fffd}'));
    let output = preview(dir.path(), &project, &input, &["--json"]);
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["preview"]["diff_page"]
            .as_str()
            .unwrap()
            .contains('\u{1}')
    );
    assert_eq!(
        fs::read_to_string(project.join("note.txt")).unwrap(),
        "before\u{1}"
    );
}

#[test]
fn direct_preview_id_is_process_bound_and_cannot_replay_across_processes() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let root = project.canonicalize().unwrap();
    fs::write(root.join("note.txt"), "before").unwrap();
    let edits = json!([{"path":"note.txt", "old_text":"before", "new_text":"after"}]);
    let input = json!({"edits":edits.clone()}).to_string();
    let output = preview(dir.path(), &root, &input, &["--json"]);
    assert!(output.status.success());
    assert_eq!(fs::read_to_string(root.join("note.txt")).unwrap(), "before");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["preview"]["format"], "recode-patch-review@v4");
    let subproc_id = report["preview"]["review_id"].as_str().unwrap();
    assert_eq!(subproc_id.len(), 64);

    // Subprocess-minted single-use review_id cannot be replayed in a separate OS process.
    let cross_proc_call = recode_core::ToolCall {
        id: "cross".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "edits":edits.clone(), "review_id":subproc_id}),
    };
    let rejected = recode_tools::prepare(&cross_proc_call, &root)
        .unwrap()
        .run(&root);
    assert!(rejected.is_error);
    assert_eq!(rejected.data["error"], "patch_review_changed");
    assert_eq!(fs::read_to_string(root.join("note.txt")).unwrap(), "before");

    // In-process dry_run -> apply without resending edits succeeds cleanly.
    let inproc_prev = recode_tools::prepare(
        &recode_core::ToolCall {
            id: "prev".into(),
            name: "patch".into(),
            input: json!({"dry_run":true, "edits":edits}),
        },
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(!inproc_prev.is_error, "{}", inproc_prev.text());
    let inproc_id = inproc_prev.data["review_id"].as_str().unwrap();
    let applied = recode_tools::prepare(
        &recode_core::ToolCall {
            id: "apply".into(),
            name: "patch".into(),
            input: json!({"dry_run":false, "review_id":inproc_id}),
        },
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(!applied.is_error, "{}", applied.text());
    assert_eq!(fs::read_to_string(root.join("note.txt")).unwrap(), "after");
}

#[test]
fn direct_preview_refuses_a_stale_review_id_without_returning_a_page() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("note.txt"), "before and unchanged").unwrap();
    let input =
        json!({"edits":[{"path":"note.txt", "old_text":"before", "new_text":"after"}]}).to_string();
    let first = preview(
        dir.path(),
        &project,
        &input,
        &["--json", "--diff-limit", "8"],
    );
    assert!(first.status.success());
    let first: Value = serde_json::from_slice(&first.stdout).unwrap();
    let id = first["preview"]["review_id"].as_str().unwrap();
    let offset = first["preview"]["next_diff_offset"]
        .as_u64()
        .unwrap()
        .to_string();
    fs::write(project.join("note.txt"), "before and changed externally").unwrap();
    let output = preview(
        dir.path(),
        &project,
        &input,
        &["--json", "--review-id", id, "--diff-offset", &offset],
    );
    assert!(!output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["ok"], false);
    assert_eq!(result["preview"]["error"], "patch_review_changed");
    assert!(result["preview"].get("diff_page").is_none());
    assert_eq!(
        fs::read_to_string(project.join("note.txt")).unwrap(),
        "before and changed externally"
    );
}
