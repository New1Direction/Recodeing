fn run_patch(root: &std::path::Path, edits: serde_json::Value) -> recode_core::ToolOutput {
    let preview = recode_core::ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: serde_json::json!({"dry_run": true, "edits": edits.clone()}),
    };
    let prepared = match recode_tools::prepare(&preview, root) {
        Ok(prepared) => prepared,
        Err(message) => return recode_core::ToolOutput::error(message),
    };
    let preview_out = prepared.run(root);
    if preview_out.is_error {
        return preview_out;
    }
    let review_id = preview_out.data["review_id"].as_str().unwrap().to_owned();
    let apply = recode_core::ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: serde_json::json!({"dry_run": false, "review_id": review_id, "edits": edits}),
    };
    recode_tools::prepare(&apply, root).unwrap().run(root)
}

#[test]
fn patch_checks_and_updates_multiple_existing_files() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    std::fs::write(root.join("b.txt"), "two\n").unwrap();
    let edits = json!([
        {"path":"a.txt", "old_text":"one", "new_text":"first"},
        {"path":"b.txt", "old_text":"two", "new_text":"second"}
    ]);
    let preview = recode_core::ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let prepared_preview = recode_tools::prepare(&preview, &root).unwrap();
    assert!(prepared_preview.facts().writes.is_empty());
    let preview_out = prepared_preview.run(&root);
    assert!(!preview_out.is_error, "{}", preview_out.text());
    let review_id = preview_out.data["review_id"].as_str().unwrap();
    let call = recode_core::ToolCall {
        id: "patch".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "review_id":review_id, "edits":edits}),
    };
    let prepared = recode_tools::prepare(&call, &root).unwrap();
    assert_eq!(
        prepared.facts().writes,
        [root.join("a.txt"), root.join("b.txt")]
    );
    let output = prepared.run(&root);
    assert!(!output.is_error, "{}", output.text());
    assert_eq!(output.data["files_updated"], 2);
    assert_eq!(output.data["outcome_unknown"], false);
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "first\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("b.txt")).unwrap(),
        "second\n"
    );
}

#[cfg(unix)]
#[test]
fn cancelling_before_a_command_starts_has_a_known_outcome() {
    use recode_core::{CancellationToken, ToolCall};
    use recode_tools::ExecutionOptions;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let call = ToolCall {
        id: "command".into(),
        name: "execute_command".into(),
        input: json!({"command":"printf started > started"}),
    };
    let cancel = CancellationToken::new();
    cancel.cancel();
    let options = ExecutionOptions {
        cancel: Some(cancel),
        ..ExecutionOptions::default()
    };
    let result = recode_tools::prepare(&call, &root)
        .unwrap()
        .run_with(&root, &options);
    assert!(result.is_error);
    assert_eq!(result.data["cancelled"], true);
    assert_eq!(result.data["outcome_unknown"], false);
    assert!(!root.join("started").exists());
}

#[cfg(unix)]
#[test]
fn cancelling_a_running_command_reports_an_unknown_outcome_and_hides_output() {
    use recode_core::{CancellationToken, ToolCall};
    use recode_tools::ExecutionOptions;
    use serde_json::json;
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let call = ToolCall {
        id: "command".into(),
        name: "execute_command".into(),
        input: json!({"command":"printf started > started; printf ghp_0000; sleep 10; printf finished > finished"}),
    };
    let prepared = recode_tools::prepare(&call, &root).unwrap();
    let cancel = CancellationToken::new();
    let options = ExecutionOptions {
        cancel: Some(cancel.clone()),
        ..ExecutionOptions::default()
    };
    let worker_root = root.clone();
    let worker = std::thread::spawn(move || prepared.run_with(&worker_root, &options));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !root.join("started").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    if !root.join("started").exists() {
        cancel.cancel();
        let _ = worker.join();
        panic!("command did not start");
    }
    cancel.cancel();
    let result = worker.join().unwrap();
    assert!(result.is_error);
    assert_eq!(result.data["cancelled"], true);
    assert_eq!(result.data["outcome_unknown"], true);
    assert_eq!(result.data["output_omitted"], true);
    assert!(!result.text().contains("ghp_0000"));
    assert!(!root.join("finished").exists());
}

#[cfg(unix)]
#[test]
fn truncated_command_output_does_not_expose_a_partial_secret() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let payload = "printf '%*s' 16376 '' | tr ' ' x; printf ghp_; printf '%036d' 0; printf '%*s' 70000 '' | tr ' ' y";
    for (command, field) in [
        (format!("({payload}); printf intact >&2"), "stdout_dropped"),
        (format!("({payload}) >&2; printf intact"), "stderr_dropped"),
    ] {
        let call = ToolCall {
            id: "command".into(),
            name: "execute_command".into(),
            input: json!({"command":command}),
        };
        let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
        assert!(!result.is_error, "command should exit successfully");
        assert!(result.data[field].as_u64().unwrap() > 0);
        assert!(!result.text().contains("ghp_0000"));
        assert!(!result.text().contains("intact"));
        assert!(result.text().contains("output omitted"));
        assert_eq!(result.data["output_omitted"], true);
    }
}

#[cfg(unix)]
#[test]
fn reading_a_named_pipe_fails_without_waiting_for_a_writer() {
    use recode_core::ToolCall;
    use serde_json::json;
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let pipe = root.join("pipe");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let call = ToolCall {
        id: "1".into(),
        name: "read_file".into(),
        input: json!({"path":"pipe"}),
    };
    let prepared = recode_tools::prepare(&call, &root).unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(prepared.run(&root));
    });
    let result = receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("reading a pipe hung");
    assert!(result.is_error);
    assert!(result.text().contains("not a regular file"));
}

#[cfg(unix)]
#[test]
fn listing_escapes_and_filters_untrusted_names_and_protected_entries() {
    use recode_core::ToolCall;
    use recode_tools::ExecutionOptions;
    use serde_json::json;
    use std::os::unix::ffi::OsStringExt;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for name in [
        "normal",
        "spoof\nINJECT",
        "escape\u{1b}[31m",
        "c1\u{009b}name",
        "bidi\u{202e}name",
        "quote\"backslash\\",
        "protected",
        "[fake notice]",
    ] {
        std::fs::write(root.join(name), "").unwrap();
    }
    let fake_token = format!("ghp_{}", "a".repeat(36));
    std::fs::write(root.join(&fake_token), "").unwrap();
    let non_utf8 = std::ffi::OsString::from_vec(vec![b'b', b'a', b'd', 0xff]);
    match std::fs::write(root.join(non_utf8), "") {
        Ok(()) => {}
        Err(err) if cfg!(target_os = "macos") && err.raw_os_error() == Some(92) => {}
        Err(err) => panic!("unexpected error creating non-UTF-8 entry: {err}"),
    }
    let call = ToolCall {
        id: "list".into(),
        name: "list_files".into(),
        input: json!({}),
    };
    let options = ExecutionOptions {
        read_allowed: Some(Arc::new(|path| !path.ends_with("protected"))),
        ..ExecutionOptions::default()
    };
    let result = recode_tools::prepare(&call, &root)
        .unwrap()
        .run_with(&root, &options);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("normal"));
    assert!(
        result
            .text()
            .lines()
            .any(|line| line == "\"[fake notice]\"")
    );
    assert!(result.text().contains("spoof\\nINJECT"));
    assert!(!result.text().contains("spoof\nINJECT"));
    assert!(!result.text().contains('\u{1b}'));
    assert!(!result.text().contains('\u{009b}'));
    assert!(result.text().contains("c1\\u009bname"));
    assert!(!result.text().contains('\u{202e}'));
    assert!(result.text().contains("bidi\\u202ename"));
    let decoded: Vec<String> = result
        .text()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    assert!(decoded.iter().any(|name| name == "quote\"backslash\\"));
    assert!(decoded.iter().any(|name| name == "bidi\u{202e}name"));
    assert!(!result.text().contains(&fake_token));
    assert!(!result.text().contains("protected"));
    assert!(!result.text().contains('\u{fffd}'));
    assert!(result.text().contains("entries skipped"));

    std::fs::create_dir(root.join("policy-only")).unwrap();
    std::fs::write(root.join("policy-only/protected"), "").unwrap();
    let call = ToolCall {
        id: "list".into(),
        name: "list_files".into(),
        input: json!({"path":"policy-only"}),
    };
    let result = recode_tools::prepare(&call, &root)
        .unwrap()
        .run_with(&root, &options);
    assert!(!result.is_error, "{}", result.text());
    assert_eq!(result.text(), "[no visible entries]");
}

#[test]
fn listing_limits_output_without_splitting_names() {
    use recode_core::ToolCall;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for index in 0..300 {
        let name = format!("{index:04}-{}", "x".repeat(100));
        std::fs::write(root.join(name), "").unwrap();
    }
    let call = ToolCall {
        id: "list".into(),
        name: "list_files".into(),
        input: json!({}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().len() <= 24 * 1024);
    assert!(result.text().contains("24 KiB output limit"));
    assert!(
        result
            .text()
            .lines()
            .filter(|line| !line.starts_with('['))
            .all(|line| line.len() == 107)
    );
}

#[cfg(unix)]
#[test]
fn listing_refuses_a_project_root_replaced_by_a_symlink() {
    use recode_core::ToolCall;
    use serde_json::json;
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let outside = temp.path().join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("OUTSIDE_LIST_SENTINEL"), "").unwrap();
    let root = root.canonicalize().unwrap();
    let call = ToolCall {
        id: "list".into(),
        name: "list_files".into(),
        input: json!({}),
    };
    let prepared = recode_tools::prepare(&call, &root).unwrap();
    std::fs::rename(&root, temp.path().join("moved-project")).unwrap();
    symlink(&outside, &root).unwrap();
    let result = prepared.run(&root);
    assert!(result.is_error, "{}", result.text());
    assert!(!result.text().contains("OUTSIDE_LIST_SENTINEL"));
}

#[cfg(unix)]
#[test]
fn listing_nested_directories_marks_links_and_truncates_large_results() {
    use recode_core::ToolCall;
    use serde_json::json;
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("docs")).unwrap();
    std::fs::create_dir(root.join("docs/sub")).unwrap();
    std::fs::write(root.join("docs/sub/inside.txt"), "").unwrap();
    symlink("inside.txt", root.join("docs/sub/link")).unwrap();
    let call = |path: String| ToolCall {
        id: "list".into(),
        name: "list_files".into(),
        input: json!({"path":path}),
    };
    let result = recode_tools::prepare(&call("./docs/sub".into()), &root)
        .unwrap()
        .run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("inside.txt"));
    assert!(result.text().contains("\"link\" (symlink)"));

    std::fs::create_dir(root.join("many")).unwrap();
    for index in 0..1001 {
        std::fs::write(root.join("many").join(format!("entry-{index:04}")), "").unwrap();
    }
    let result = recode_tools::prepare(&call("many".into()), &root)
        .unwrap()
        .run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(
        result
            .text()
            .contains("[listing stopped after 1000 entries]")
    );
    assert_eq!(result.text().lines().count(), 1001);

    let mut deep = std::path::PathBuf::new();
    for index in 0..33 {
        deep.push("d");
        std::fs::create_dir(root.join(&deep)).unwrap();
        if index == 31 {
            std::fs::write(root.join(&deep).join("inside.txt"), "").unwrap();
            let result = recode_tools::prepare(&call(deep.to_string_lossy().into_owned()), &root)
                .unwrap()
                .run(&root);
            assert!(!result.is_error, "{}", result.text());
            assert!(result.text().contains("inside.txt"));
        }
    }
    let result = recode_tools::prepare(&call(deep.to_string_lossy().into_owned()), &root)
        .unwrap()
        .run(&root);
    assert!(result.is_error);
    assert!(
        result
            .text()
            .contains("directory path exceeds 32 components")
    );
}

#[cfg(unix)]
#[test]
fn reading_a_hardlink_to_an_external_file_is_refused() {
    use recode_core::ToolCall;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let outside = temp.path().join("outside.txt");
    std::fs::write(&outside, "OUTSIDE_READ_SENTINEL\n").unwrap();
    std::fs::hard_link(&outside, root.join("linked.txt")).unwrap();
    let call = ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input: json!({"path":"linked.txt"}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(result.is_error);
    assert!(!result.text().contains("OUTSIDE_READ_SENTINEL"));
    assert_eq!(
        std::fs::read_to_string(outside).unwrap(),
        "OUTSIDE_READ_SENTINEL\n"
    );
}

#[cfg(unix)]
#[test]
fn search_escapes_untrusted_paths_and_lines_and_skips_sensitive_names() {
    use recode_core::ToolCall;
    use serde_json::json;
    use std::os::unix::ffi::OsStringExt;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::write(
        root.join("odd\nname"),
        "SEARCH_MARK control \u{1b}[31m c1 \u{009b} del \u{007f} bidi \u{202e}text\n",
    )
    .unwrap();
    std::fs::write(root.join("normal"), "SEARCH_MARK safe\n").unwrap();
    let fake_token = format!("ghp_{}", "a".repeat(36));
    std::fs::write(root.join(&fake_token), "SEARCH_MARK sensitive-path\n").unwrap();
    let non_utf8 = std::ffi::OsString::from_vec(vec![b'b', b'a', b'd', 0xff]);
    match std::fs::write(root.join(non_utf8), "SEARCH_MARK non-utf8-path\n") {
        Ok(()) => {}
        Err(err) if cfg!(target_os = "macos") && err.raw_os_error() == Some(92) => {}
        Err(err) => panic!("unexpected error creating non-UTF-8 entry: {err}"),
    }
    let call = ToolCall {
        id: "search".into(),
        name: "search_code".into(),
        input: json!({"pattern":"SEARCH_MARK", "literal":true}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("\"odd\\nname\":1:1:"));
    assert!(result.text().contains("\\u001b"));
    assert!(result.text().contains("\\u009b"));
    assert!(result.text().contains("\\u007f"));
    assert!(result.text().contains("\\u202e"));
    assert!(!result.text().contains('\u{1b}'));
    assert!(!result.text().contains('\u{009b}'));
    assert!(!result.text().contains('\u{007f}'));
    assert!(!result.text().contains('\u{202e}'));
    assert!(!result.text().contains(&fake_token));
    assert!(!result.text().contains("sensitive-path"));
    assert!(!result.text().contains("non-utf8-path"));
    assert!(result.text().contains("credential-like"));
    assert!(result.text().contains("results may be incomplete"));
}

#[test]
fn search_limits_output_without_splitting_matches() {
    use recode_core::ToolCall;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for index in 0..40 {
        std::fs::write(
            root.join(format!("file-{index:02}.txt")),
            format!("SEARCH_MARK {}\n", "x".repeat(1900)),
        )
        .unwrap();
    }
    let call = ToolCall {
        id: "search".into(),
        name: "search_code".into(),
        input: json!({"pattern":"SEARCH_MARK", "literal":true}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().len() <= 24 * 1024);
    assert!(result.text().contains("24 KiB output limit"));
    for line in result.text().lines().filter(|line| line.starts_with('"')) {
        let (_, snippet) = line.split_once(":1:1: ").unwrap();
        let decoded: String = serde_json::from_str(snippet).unwrap();
        assert_eq!(decoded.len(), "SEARCH_MARK ".len() + 1900);
    }
}

#[cfg(unix)]
#[test]
fn search_skips_external_links_and_reports_incomplete_results() {
    use recode_core::ToolCall;
    use recode_tools::ExecutionOptions;
    use serde_json::json;
    use std::os::unix::fs::symlink;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let outside = temp.path().join("outside.txt");
    std::fs::write(&outside, "SEARCH_MARK OUTSIDE_SEARCH_SENTINEL\n").unwrap();
    std::fs::hard_link(&outside, root.join("linked.txt")).unwrap();
    symlink(&outside, root.join("symlink.txt")).unwrap();
    std::fs::write(root.join("visible.txt"), "SEARCH_MARK visible\n").unwrap();
    for path in [".", "linked.txt"] {
        let call = ToolCall {
            id: "search".into(),
            name: "search_code".into(),
            input: json!({"path":path, "pattern":"SEARCH_MARK", "literal":true}),
        };
        let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
        assert!(!result.is_error, "{}", result.text());
        assert!(!result.text().contains("OUTSIDE_SEARCH_SENTINEL"));
        let count = if path == "." { 2 } else { 1 };
        assert!(result.text().contains(&format!(
            "{count} unreadable, linked, unsupported, binary, oversized, non-UTF-8, or credential-like entries skipped"
        )));
        assert!(result.text().contains("results may be incomplete"));
        if path == "." {
            assert!(result.text().contains("visible.txt\":1:"));
        } else {
            assert!(result.text().contains("no matches"));
        }
    }

    let call = ToolCall {
        id: "search".into(),
        name: "search_code".into(),
        input: json!({"pattern":"SEARCH_MARK", "literal":true}),
    };
    let options = ExecutionOptions {
        read_allowed: Some(Arc::new(|path| {
            !path.ends_with("linked.txt") && !path.ends_with("symlink.txt")
        })),
        ..ExecutionOptions::default()
    };
    let result = recode_tools::prepare(&call, &root)
        .unwrap()
        .run_with(&root, &options);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("visible.txt\":1:"));
    assert!(
        !result.text().contains("entries skipped"),
        "{}",
        result.text()
    );
}

#[test]
fn search_limits_file_paths_from_the_project_root_even_in_a_nested_scope() {
    use recode_core::ToolCall;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut scope = std::path::PathBuf::new();
    for _ in 0..31 {
        scope.push("d");
        std::fs::create_dir(root.join(&scope)).unwrap();
    }
    std::fs::write(
        root.join(&scope).join("accepted.txt"),
        "SEARCH_MARK accepted\n",
    )
    .unwrap();
    std::fs::create_dir(root.join(&scope).join("d")).unwrap();
    std::fs::write(
        root.join(&scope).join("d/too-deep.txt"),
        "SEARCH_MARK too deep\n",
    )
    .unwrap();
    let call = ToolCall {
        id: "search".into(),
        name: "search_code".into(),
        input: json!({"path":scope.to_str().unwrap(), "pattern":"SEARCH_MARK", "literal":true}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("accepted.txt\":1:"));
    assert!(!result.text().contains("too-deep.txt"));
    assert!(result.text().contains("1 unreadable, linked, unsupported"));
    assert!(result.text().contains("results may be incomplete"));
}

#[test]
fn search_accepts_a_dot_component_in_the_search_path() {
    use recode_core::ToolCall;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(root.join("src/file.txt"), "SEARCH_MARK visible\n").unwrap();
    let call = ToolCall {
        id: "search".into(),
        name: "search_code".into(),
        input: json!({"path":"./src", "pattern":"SEARCH_MARK", "literal":true}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("file.txt\":1:"));
}

#[cfg(unix)]
#[test]
fn editing_a_hardlink_to_an_external_file_is_refused() {
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let outside = temp.path().join("outside.txt");
    std::fs::write(&outside, "OUTSIDE_EDIT_SENTINEL\n").unwrap();
    std::fs::hard_link(&outside, root.join("linked.txt")).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"linked.txt", "old_text":"SENTINEL", "new_text":"changed"}]),
    );
    assert!(result.is_error);
    assert!(!result.text().contains("OUTSIDE_EDIT_SENTINEL"));
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "OUTSIDE_EDIT_SENTINEL\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("linked.txt")).unwrap(),
        "OUTSIDE_EDIT_SENTINEL\n"
    );
}

#[test]
fn read_file_accepts_a_dot_component_in_a_project_path() {
    use recode_core::ToolCall;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::write(root.join("file.txt"), "safe\n").unwrap();
    let call = ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input: json!({"path":"./file.txt"}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("1: safe"));
}

#[test]
fn read_file_reports_its_component_limit() {
    use recode_core::ToolCall;
    use serde_json::json;
    use std::path::PathBuf;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut directories = PathBuf::new();
    for _ in 0..31 {
        directories.push("d");
        std::fs::create_dir(root.join(&directories)).unwrap();
    }
    let accepted = directories.join("file.txt");
    std::fs::write(root.join(&accepted), "inside limit\n").unwrap();
    directories.push("d");
    std::fs::create_dir(root.join(&directories)).unwrap();
    let too_deep = directories.join("file.txt");
    std::fs::write(root.join(&too_deep), "beyond limit\n").unwrap();
    let call = |path: &std::path::Path| ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input: json!({"path":path.to_str().unwrap()}),
    };
    let allowed = recode_tools::prepare(&call(&accepted), &root)
        .unwrap()
        .run(&root);
    assert!(!allowed.is_error, "{}", allowed.text());
    let refused = recode_tools::prepare(&call(&too_deep), &root)
        .unwrap()
        .run(&root);
    assert!(refused.is_error);
    assert!(refused.text().contains("32 components"));
    let allowed_edit = run_patch(
        &root,
        json!([{"path":accepted.to_str().unwrap(), "old_text":"limit", "new_text":"range"}]),
    );
    assert!(!allowed_edit.is_error, "{}", allowed_edit.text());
    assert_eq!(
        std::fs::read_to_string(root.join(&accepted)).unwrap(),
        "inside range\n"
    );
    let refused_edit = run_patch(
        &root,
        json!([{"path":too_deep.to_str().unwrap(), "old_text":"limit", "new_text":"range"}]),
    );
    assert!(refused_edit.is_error);
    assert!(
        refused_edit.text().contains("cannot be used safely")
            || refused_edit.text().contains("components"),
        "{}",
        refused_edit.text()
    );
    assert_eq!(
        std::fs::read_to_string(root.join(&too_deep)).unwrap(),
        "beyond limit\n"
    );
}

#[test]
fn find_files_respects_globs_ignore_rules_limits_and_read_policy() {
    use recode_core::ToolCall;
    use recode_tools::ExecutionOptions;
    use serde_json::json;
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for subdir in ["src", "tests", "ignored", "private"] {
        std::fs::create_dir(root.join(subdir)).unwrap();
    }
    std::fs::write(root.join(".gitignore"), "ignored/\nsrc/hidden.rs\n").unwrap();
    std::fs::write(root.join("src/main.rs"), "").unwrap();
    std::fs::write(root.join("src/lib.rs"), "").unwrap();
    std::fs::write(root.join("src/hidden.rs"), "").unwrap();
    std::fs::write(root.join("tests/check.rs"), "").unwrap();
    std::fs::write(root.join("ignored/generated.rs"), "").unwrap();
    std::fs::write(root.join("private/secret.rs"), "").unwrap();
    let fake_token = format!("ghp_{}", "a".repeat(36));
    std::fs::write(root.join("src").join(format!("{fake_token}.rs")), "").unwrap();
    let allowed_root = root.clone();
    let options = ExecutionOptions {
        read_allowed: Some(Arc::new(move |path| {
            path.strip_prefix(&allowed_root)
                .is_ok_and(|rel| !rel.components().any(|c| c.as_os_str() == "private"))
        })),
        ..ExecutionOptions::default()
    };
    let call = |input| ToolCall {
        id: "find".into(),
        name: "find_files".into(),
        input,
    };
    let result = recode_tools::prepare(&call(json!({"glob":"**/*.rs"})), &root)
        .unwrap()
        .run_with(&root, &options);
    let text = result.text();
    assert!(!result.is_error, "{text}");
    assert!(text.contains("src/main.rs"));
    assert!(text.contains("src/lib.rs"));
    assert!(text.contains("tests/check.rs"));
    assert!(!text.contains("generated.rs"));
    assert!(!text.contains("hidden.rs"));
    assert!(!text.contains("secret.rs"));
    assert!(!text.contains(&fake_token));

    let result = recode_tools::prepare(&call(json!({"path":"src","glob":"*.rs","limit":1})), &root)
        .unwrap()
        .run_with(&root, &options);
    let text = result.text();
    assert!(!result.is_error, "{text}");
    assert!(text.contains("src/"));
    assert!(!text.contains("tests/"));
    assert!(text.contains("incomplete"));

    let invalid = recode_tools::prepare(&call(json!({"glob":"["})), &root)
        .unwrap()
        .run_with(&root, &options);
    assert!(invalid.is_error);
    assert!(recode_tools::prepare(&call(json!({"path":"../escape","glob":"*"})), &root).is_err());
    assert!(recode_tools::prepare(&call(json!({"glob":"*","limit":0})), &root).is_err());
}

#[cfg(unix)]
#[test]
fn find_files_ranks_only_allowed_candidates_and_reports_omissions() {
    use recode_core::ToolCall;
    use recode_tools::ExecutionOptions;
    use serde_json::json;
    use std::os::unix::fs::symlink;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let outside = temp.path().join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    for directory in ["src", "src/private", "src/ignored", "other"] {
        std::fs::create_dir(root.join(directory)).unwrap();
    }
    for file in [
        "src/a_mxxxxxxxxaxxxxxxxixxxxxxxn.rs",
        "src/zmain.rs",
        "src/private/main.rs",
        "src/ignored/main.rs",
        "src/line\nbreak.rs",
        "other/main.rs",
    ] {
        std::fs::write(root.join(file), "").unwrap();
    }
    let fake_token = format!("ghp_{}", "a".repeat(36));
    std::fs::write(root.join("src").join(format!("{fake_token}-main.rs")), "").unwrap();
    std::fs::write(outside.join("main.rs"), "").unwrap();
    symlink(outside.join("main.rs"), root.join("src/linkmain.rs")).unwrap();
    std::fs::write(root.join(".gitignore"), "src/ignored/\n").unwrap();
    let root = root.canonicalize().unwrap();
    let allowed_root = root.clone();
    let options = ExecutionOptions {
        read_allowed: Some(Arc::new(move |path| {
            path.strip_prefix(&allowed_root).is_ok_and(|rel| {
                !rel.components()
                    .any(|component| component.as_os_str() == "private")
            })
        })),
        ..ExecutionOptions::default()
    };
    let call = |input| ToolCall {
        id: "find".into(),
        name: "find_files".into(),
        input,
    };
    let result = recode_tools::prepare(
        &call(json!({"path":"src","glob":"*.rs","query":"main","limit":1})),
        &root,
    )
    .unwrap()
    .run_with(&root, &options);
    assert!(!result.is_error, "{}", result.text());
    let text = result.text();
    assert_eq!(text.lines().next(), Some("\"src/zmain.rs\""));
    assert!(text.contains("result or output limit"));
    assert!(text.contains("unsupported path"));
    assert!(!text.contains("private"));
    assert!(!text.contains("ignored"));
    assert!(!text.contains("other/main.rs"));
    assert!(!text.contains("linkmain.rs"));
    assert!(!text.contains("line\\nbreak.rs"));
    assert!(!text.contains(&fake_token));

    let no_match = recode_tools::prepare(
        &call(json!({"path":"src","glob":"*.rs","query":"nothing-matches"})),
        &root,
    )
    .unwrap()
    .run_with(&root, &options);
    assert!(!no_match.is_error);
    assert!(no_match.text().contains("no matching files"));
    for invalid in [
        json!(""),
        json!("   "),
        json!("a\nb"),
        json!(123),
        json!("é".repeat(65)),
    ] {
        assert!(recode_tools::prepare(&call(json!({"glob":"*","query":invalid})), &root).is_err());
    }
}

#[test]
fn find_files_reports_the_fuzzy_candidate_limit() {
    use recode_core::ToolCall;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for number in 0..=recode_ffi::FUZZY_MAX_CANDIDATES {
        std::fs::write(root.join(format!("candidate{number:05}.txt")), "").unwrap();
    }
    let call = ToolCall {
        id: "find".into(),
        name: "find_files".into(),
        input: json!({"glob":"*.txt","query":"candidate","limit":1}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("fuzzy candidate limit"));
    assert!(result.text().contains("results may be incomplete"));
}

#[cfg(unix)]
#[test]
fn find_files_refuses_a_project_root_replaced_by_a_symlink() {
    use recode_core::ToolCall;
    use serde_json::json;
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let outside = temp.path().join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("OUTSIDE_FIND_SENTINEL.rs"), "").unwrap();
    let root = root.canonicalize().unwrap();
    let call = ToolCall {
        id: "find".into(),
        name: "find_files".into(),
        input: json!({"glob":"*.rs"}),
    };
    let prepared = recode_tools::prepare(&call, &root).unwrap();
    std::fs::rename(&root, temp.path().join("moved-project")).unwrap();
    symlink(&outside, &root).unwrap();
    let result = prepared.run(&root);
    assert!(result.is_error, "{}", result.text());
    assert!(!result.text().contains("OUTSIDE_FIND_SENTINEL"));
}

#[cfg(unix)]
#[test]
fn find_files_does_not_follow_symlinks_and_escapes_control_characters() {
    use recode_core::ToolCall;
    use serde_json::json;
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let outside = dir.path().join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("outside.rs"), "").unwrap();
    std::fs::write(root.join("odd\nname.rs"), "").unwrap();
    std::fs::write(root.join("c1\u{009b}bidi\u{202e}.rs"), "").unwrap();
    symlink(&outside, root.join("link")).unwrap();
    let call = ToolCall {
        id: "find".into(),
        name: "find_files".into(),
        input: json!({"glob":"*.rs"}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("odd\\nname.rs"));
    assert!(result.text().contains("c1\\u009bbidi\\u202e.rs"));
    assert!(!result.text().contains('\u{009b}'));
    assert!(!result.text().contains('\u{202e}'));
    assert!(!result.text().contains("outside.rs"));

    let ranked_call = ToolCall {
        id: "find-ranked".into(),
        name: "find_files".into(),
        input: json!({"glob":"*.rs", "query":"bidi"}),
    };
    let ranked = recode_tools::prepare(&ranked_call, &root)
        .unwrap()
        .run(&root);
    assert!(!ranked.is_error, "{}", ranked.text());
    assert!(ranked.text().contains("c1\\u009bbidi\\u202e.rs"));
    assert!(!ranked.text().contains('\u{009b}'));
    assert!(!ranked.text().contains('\u{202e}'));
}

#[test]
fn find_files_reports_when_the_depth_limit_makes_results_incomplete() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut deep = root.clone();
    for _ in 0..33 {
        deep.push("d");
        std::fs::create_dir(&deep).unwrap();
    }
    std::fs::write(deep.join("deep.rs"), "").unwrap();
    let call = ToolCall {
        id: "find".into(),
        name: "find_files".into(),
        input: json!({"glob":"*.rs"}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(!result.text().contains("deep.rs"));
    assert!(result.text().contains("results may be incomplete"));
}

#[test]
fn read_file_supports_bounded_line_ranges_and_reports_continuation() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let contents = (1..=250)
        .map(|line| format!("line {line}\n"))
        .collect::<String>();
    std::fs::write(root.join("long.txt"), contents).unwrap();
    let call = |input| ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input,
    };

    let first = recode_tools::prepare(&call(json!({"path":"long.txt","limit":200})), &root)
        .unwrap()
        .run(&root);
    let first_text = first.text();
    assert!(!first.is_error, "{first_text}");
    assert!(first_text.contains("1: line 1\n"));
    assert!(first_text.contains("200: line 200"));
    assert!(!first_text.contains("201: line 201"));
    assert!(first_text.contains("offset=201"));

    let tail = recode_tools::prepare(
        &call(json!({"path":"long.txt","offset":201,"limit":50})),
        &root,
    )
    .unwrap()
    .run(&root);
    let tail_text = tail.text();
    assert!(!tail.is_error, "{tail_text}");
    assert!(tail_text.contains("201: line 201"));
    assert!(tail_text.contains("250: line 250"));
    assert!(!tail_text.contains("200: line 200"));
    assert!(tail_text.contains("250 total"));

    let outside = recode_tools::prepare(&call(json!({"path":"long.txt","offset":251})), &root)
        .unwrap()
        .run(&root);
    assert!(!outside.is_error);
    assert!(outside.text().contains("beyond"));
    for input in [
        json!({"path":"long.txt","offset":0}),
        json!({"path":"long.txt","offset":-1}),
        json!({"path":"long.txt","limit":0}),
        json!({"path":"long.txt","limit":2001}),
        json!({"path":"long.txt","limit":"2"}),
    ] {
        assert!(recode_tools::prepare(&call(input), &root).is_err());
    }
}

#[test]
fn read_large_file_and_patch_beside_a_credential_without_showing_it() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut original = "line\n".repeat(280_000);
    let fake_token = format!("ghp_{}", "a".repeat(36));
    original.push_str(&format!("later section {fake_token}\n"));
    std::fs::write(root.join("large.txt"), &original).unwrap();
    let read = ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input: json!({"path":"large.txt", "offset":280_001, "limit":1}),
    };
    let result = recode_tools::prepare(&read, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("280001: later section"));
    assert!(!result.text().contains(&fake_token));
    assert!(result.text().len() < 25 * 1024);

    let result = run_patch(
        &root,
        json!([{"path":"large.txt", "old_text":"later section", "new_text":"changed"}]),
    );
    assert!(!result.is_error, "{}", result.text());
    assert!(!result.text().contains(&fake_token));
    assert_eq!(
        std::fs::read_to_string(root.join("large.txt")).unwrap(),
        original.replace("later section", "changed")
    );
}

#[test]
fn patch_can_update_a_larger_file_with_a_bounded_diff() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let prefix = "ordinary filler content\n".repeat(20_000);
    let original = format!("{prefix}fn old_name() {{}}\n");
    assert!(original.len() > 256 * 1024);
    std::fs::write(root.join("large.rs"), &original).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"large.rs", "old_text":"fn old_name()", "new_text":"fn new_name()"}]),
    );
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().starts_with("Applied "));
    assert!(matches!(
        result.display,
        Some(recode_core::Display::Diff { ref unified, .. })
            if unified.contains("-fn old_name()") && unified.contains("+fn new_name()")
    ));
    assert_eq!(
        std::fs::read_to_string(root.join("large.rs")).unwrap(),
        format!("{prefix}fn new_name() {{}}\n")
    );
}

#[test]
fn large_edits_refuse_ambiguous_matches_when_replace_all_is_false() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let original = "x".repeat(300_000);
    std::fs::write(root.join("large.txt"), &original).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"large.txt", "old_text":"x", "new_text":"y", "replace_all":false}]),
    );
    assert!(result.is_error);
    assert_eq!(
        std::fs::read_to_string(root.join("large.txt")).unwrap(),
        original
    );
}

#[test]
fn large_replace_all_applies_each_match_in_order() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let prefix = "unchanged filler text\n".repeat(15_000);
    let original = format!("{prefix}{}", "TARGET\n".repeat(1500));
    std::fs::write(root.join("large.txt"), &original).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"large.txt", "old_text":"TARGET", "new_text":"changed", "replace_all":true}]),
    );
    assert!(!result.is_error, "{}", result.text());
    assert_eq!(
        std::fs::read_to_string(root.join("large.txt")).unwrap(),
        format!("{prefix}{}", "changed\n".repeat(1500))
    );
}

#[test]
fn patch_accepts_a_file_at_the_byte_limit() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let prefix = "x".repeat(8 * 1024 * 1024 - 4);
    std::fs::write(root.join("large.txt"), format!("{prefix}OLD!")).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"large.txt", "old_text":"OLD!", "new_text":"NEW!"}]),
    );
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("diff truncated"));
    assert!(result.text().len() < 26 * 1024);
    assert_eq!(
        std::fs::read_to_string(root.join("large.txt")).unwrap(),
        format!("{prefix}NEW!")
    );
}

#[test]
fn an_edit_cannot_grow_a_file_past_the_edit_limit() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let original = format!("{}ONE\n", "x".repeat(8 * 1024 * 1024 - 4));
    std::fs::write(root.join("large.txt"), &original).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"large.txt", "old_text":"ONE", "new_text":"LONGER"}]),
    );
    assert!(result.is_error);
    assert!(result.text().contains("8388608 bytes"));
    assert_eq!(
        std::fs::read_to_string(root.join("large.txt")).unwrap(),
        original
    );
}

#[test]
fn a_large_edit_cannot_grow_past_byte_limit_when_adding_many_lines() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let original = format!("{}TARGET\n", "x".repeat(300_000));
    std::fs::write(root.join("large.txt"), &original).unwrap();
    let too_many_bytes = "abcdefgh\n".repeat(1_000_000);
    let result = run_patch(
        &root,
        json!([{"path":"large.txt", "old_text":"TARGET", "new_text":too_many_bytes}]),
    );
    assert!(result.is_error);
    assert_eq!(
        std::fs::read_to_string(root.join("large.txt")).unwrap(),
        original
    );
}

#[test]
fn read_file_refuses_files_beyond_the_read_limit() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("huge.txt"), "x".repeat(8 * 1024 * 1024 + 1)).unwrap();
    let read = ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input: json!({"path":"huge.txt"}),
    };
    let result = recode_tools::prepare(&read, &root).unwrap().run(&root);
    assert!(result.is_error);
    assert!(result.text().contains("8388608-byte limit"));
}

#[test]
fn read_file_accepts_a_file_at_the_read_limit() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut contents = "x".repeat(8 * 1024 * 1024 - 4);
    contents.push_str("tail");
    std::fs::write(root.join("large.txt"), contents).unwrap();
    let read = ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input: json!({"path":"large.txt", "offset":1, "limit":1, "line_byte_offset":8 * 1024 * 1024 - 4}),
    };
    let result = recode_tools::prepare(&read, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("1: tail"));
}

#[test]
fn read_file_bounds_long_unicode_lines_and_large_pages() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let line = "🦀".repeat(1000);
    std::fs::write(
        root.join("long.txt"),
        format!("{line}\n{}", "x".repeat(1800).repeat(30)),
    )
    .unwrap();
    let call = ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input: json!({"path":"long.txt","limit":2000}),
    };
    let output = recode_tools::prepare(&call, &root).unwrap().run(&root);
    let text = output.text();
    assert!(!output.is_error, "{text}");
    assert!(text.contains("line shortened"));
    assert!(text.len() < 97 * 1024);
    assert!(text.is_char_boundary(text.len()));

    let many = (0..200)
        .map(|_| format!("{}\n", "x".repeat(600)))
        .collect::<String>();
    std::fs::write(root.join("many.txt"), many).unwrap();
    let call = ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input: json!({"path":"many.txt","limit":2000}),
    };
    let output = recode_tools::prepare(&call, &root).unwrap().run(&root);
    let text = output.text();
    assert!(!output.is_error, "{text}");
    assert!(text.len() < 97 * 1024);
    assert!(text.contains("Continue with offset="));
}

#[test]
fn read_file_can_continue_a_long_line_without_splitting_unicode() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let line = format!("{}🦀{}tail", "x".repeat(1999), "y".repeat(2000));
    std::fs::write(root.join("long.txt"), &line).unwrap();
    let call = |input| ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input,
    };
    let first = recode_tools::prepare(&call(json!({"path":"long.txt"})), &root)
        .unwrap()
        .run(&root);
    assert!(!first.is_error, "{}", first.text());
    assert!(first.text().contains("line_byte_offset=1999"));
    assert!(!first.text().contains('🦀'));

    let second = recode_tools::prepare(
        &call(json!({"path":"long.txt", "offset":1, "limit":1, "line_byte_offset":1999})),
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(!second.is_error, "{}", second.text());
    assert!(second.text().contains("1: 🦀"));
    assert!(second.text().contains("line_byte_offset=3999"));

    let last = recode_tools::prepare(
        &call(json!({"path":"long.txt", "offset":1, "limit":1, "line_byte_offset":3999})),
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(!last.is_error, "{}", last.text());
    assert!(last.text().contains("1: yyyytail"));
    assert!(!last.text().contains("line shortened"));

    for input in [
        json!({"path":"long.txt", "line_byte_offset":1999}),
        json!({"path":"long.txt", "offset":1, "line_byte_offset":1999}),
        json!({"path":"long.txt", "offset":1, "limit":2, "line_byte_offset":1999}),
        json!({"path":"long.txt", "offset":1, "limit":1, "line_byte_offset":-1}),
    ] {
        assert!(recode_tools::prepare(&call(input), &root).is_err());
    }
    for byte in [2000, line.len() + 1] {
        let result = recode_tools::prepare(
            &call(json!({"path":"long.txt", "offset":1, "limit":1, "line_byte_offset":byte})),
            &root,
        )
        .unwrap()
        .run(&root);
        assert!(result.is_error);
    }
}

#[test]
fn continuing_a_line_cannot_expose_a_partial_recognized_secret() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let fake_token = format!("ghp_{}", "a".repeat(36));
    std::fs::write(
        root.join("note.txt"),
        format!("{} {fake_token} tail", "x".repeat(1980)),
    )
    .unwrap();
    let call = ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input: json!({"path":"note.txt", "offset":1, "limit":1, "line_byte_offset":1983}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(!result.text().contains("ghp_aaaa"));
    assert!(!result.text().contains(&fake_token));
    assert!(result.text().contains("tail"));
}

#[test]
fn reading_a_shortened_line_redacts_the_complete_secret_first() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let fake_token = format!("ghp_{}", "a".repeat(36));
    let contents = format!("{} {fake_token}\n", "x".repeat(1980));
    std::fs::write(root.join("note.txt"), contents).unwrap();
    let call = ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input: json!({"path":"note.txt"}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(!result.text().contains("ghp_aaaa"));
}

#[test]
fn searching_a_shortened_line_redacts_the_complete_secret_first() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let fake_token = format!("ghp_{}", "a".repeat(36));
    std::fs::write(
        root.join("note.txt"),
        format!("{} {fake_token}\n", "x".repeat(1980)),
    )
    .unwrap();
    let call = ToolCall {
        id: "search".into(),
        name: "search_code".into(),
        input: json!({"pattern":"xxx", "literal":true}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("note.txt\":1:"));
    assert!(!result.text().contains("ghp_aaaa"));
}

#[test]
fn searching_a_multiline_secret_does_not_expose_its_contents() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(
        root.join("note.txt"),
        "before\n-----BEGIN PRIVATE KEY-----\nfictional-key-material\n-----END PRIVATE KEY-----\nafter\n",
    )
    .unwrap();
    let call = ToolCall {
        id: "search".into(),
        name: "search_code".into(),
        input: json!({"pattern":"fictional-key-material", "literal":true}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(!result.text().contains("fictional-key-material"));
    assert!(result.text().contains("redaction changed line numbers"));
    assert!(result.text().contains("incomplete"));
}

#[test]
fn search_reports_columns_only_when_redaction_preserves_the_line() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let fake_token = format!("ghp_{}", "a".repeat(36));
    std::fs::write(
        root.join("note.txt"),
        format!("{fake_token} needle\nordinary needle\n"),
    )
    .unwrap();
    let call = ToolCall {
        id: "search".into(),
        name: "search_code".into(),
        input: json!({"pattern":"needle", "literal":true}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(!result.text().contains(&fake_token));
    assert!(
        result
            .text()
            .contains("note.txt\":1: [column unavailable after redaction]")
    );
    assert!(
        result
            .text()
            .contains("note.txt\":2:10: \"ordinary needle\"")
    );

    let secret_query = ToolCall {
        id: "search-secret".into(),
        name: "search_code".into(),
        input: json!({"pattern":"ghp_aaaa", "literal":true}),
    };
    let secret_result = recode_tools::prepare(&secret_query, &root)
        .unwrap()
        .run(&root);
    assert!(!secret_result.is_error, "{}", secret_result.text());
    assert!(secret_result.text().contains("no matches"));
}

#[test]
fn search_code_files_only_and_hotspot_truncation() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("a.txt"), "needle\nneedle\nneedle\n").unwrap();
    std::fs::write(root.join("b.txt"), "needle\nother\n").unwrap();

    let files_call = ToolCall {
        id: "sc-files".into(),
        name: "search_code".into(),
        input: json!({ "pattern": "needle", "files_only": true }),
    };
    let res = recode_tools::prepare(&files_call, &root)
        .unwrap()
        .run(&root);
    assert!(!res.is_error, "{}", res.text());
    let res_text = res.text();
    let lines: Vec<&str> = res_text.lines().collect();
    assert_eq!(lines.len(), 2, "expected 1 line per file: {:?}", lines);

    let capped_call = ToolCall {
        id: "sc-cap".into(),
        name: "search_code".into(),
        input: json!({ "pattern": "needle", "max_results": 2 }),
    };
    let cap_res = recode_tools::prepare(&capped_call, &root)
        .unwrap()
        .run(&root);
    assert!(!cap_res.is_error, "{}", cap_res.text());
    assert!(
        cap_res.text().contains("top matching files:"),
        "{}",
        cap_res.text()
    );
}

#[test]
fn write_file_runs_auto_verify_on_broken_python_and_valid_python() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    let broken = ToolCall {
        id: "wf-bad".into(),
        name: "write_file".into(),
        input: json!({
            "path": "broken.py",
            "content": "def oops(:\n    pass\n"
        }),
    };
    let bad_res = recode_tools::prepare(&broken, &root).unwrap().run(&root);
    assert!(
        !bad_res.is_error,
        "write itself succeeded: {}",
        bad_res.text()
    );
    assert!(
        bad_res.text().contains("Auto-verify diagnostics (python)"),
        "{}",
        bad_res.text()
    );

    let good = ToolCall {
        id: "wf-good".into(),
        name: "write_file".into(),
        input: json!({
            "path": "broken.py",
            "content": "def ok():\n    return 42\n"
        }),
    };
    let good_res = recode_tools::prepare(&good, &root).unwrap().run(&root);
    assert!(!good_res.is_error, "{}", good_res.text());
    assert!(
        good_res.text().contains("Auto-verify: ok (python"),
        "with ruff installed the label also names python-ruff: {}",
        good_res.text()
    );
}

#[test]
fn redacted_reads_keep_original_line_numbers() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let fake_token = format!("ghp_{}", "a".repeat(36));
    std::fs::write(
        root.join("note.txt"),
        format!("before\n{fake_token}\nafter\n"),
    )
    .unwrap();
    let call = ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input: json!({"path":"note.txt", "offset":2, "limit":2}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert!(!result.text().contains(&fake_token));
    assert!(result.text().contains("2: [REDACTED:"));
    assert!(result.text().contains("3: after"));
}

#[test]
fn reading_inside_a_multiline_private_key_is_refused() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let contents = "hello\n-----BEGIN PRIVATE KEY-----\nfictional-key-material\n-----END PRIVATE KEY-----\nafter\n";
    std::fs::write(root.join("note.txt"), contents).unwrap();
    let call = ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input: json!({"path":"note.txt", "offset":3, "limit":1}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(result.is_error);
    assert!(!result.text().contains("fictional-key-material"));
}

#[test]
fn exact_edits_refuse_ambiguity_and_can_replace_every_match() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("text.txt");
    std::fs::write(&path, "café\ncafé\n").unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"text.txt","old_text":"café","new_text":"tea"}]),
    );
    assert!(result.is_error);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "café\ncafé\n");
    let result = run_patch(
        &root,
        json!([{"path":"text.txt","old_text":"café","new_text":"tea","replace_all":true}]),
    );
    assert!(!result.is_error, "{}", result.text());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "tea\ntea\n");

    std::fs::write(&path, "aaaa").unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"text.txt","old_text":"aaa","new_text":"b"}]),
    );
    assert!(result.is_error);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "aaaa");
}

#[test]
fn edit_can_match_line_endings_and_indentation_without_changing_file_style() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("example.rs");
    let original = "fn main() {\r\n    if ready {  \r\n        old();\r\n    }\r\n}\r\n";
    std::fs::write(&path, original).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"example.rs", "old_text":"if ready {\n    old();\n}\n", "new_text":"if ready {\n    new();\n}\n"}]),
    );
    assert!(!result.is_error, "{}", result.text());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "fn main() {\r\n    if ready {\r\n        new();\r\n    }\r\n}\r\n"
    );
    assert!(result.text().starts_with("Applied "));
    assert!(matches!(
        result.display,
        Some(recode_core::Display::Diff { ref unified, .. })
            if unified.contains("-        old();") && unified.contains("+        new();")
    ));
}

#[test]
fn edit_distinguishes_line_ending_and_trailing_whitespace_matches() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("example.txt");
    for (original, expected, _comparison) in [
        ("first\r\nsecond\r\n", "new\r\nsecond\r\n", "line endings"),
        (
            "first  \nsecond\t\n",
            "new\nsecond\n",
            "trailing whitespace",
        ),
    ] {
        std::fs::write(&path, original).unwrap();
        let result = run_patch(
            &root,
            json!([{"path":"example.txt", "old_text":"first\nsecond\n", "new_text":"new\nsecond\n"}]),
        );
        assert!(!result.is_error, "{}", result.text());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }
}

#[test]
fn exact_edit_preserves_crlf_when_inserting_new_lines() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("example.txt");
    std::fs::write(&path, "first\r\nold\r\nlast\r\n").unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"example.txt", "old_text":"old", "new_text":"new\nsecond"}]),
    );
    assert!(!result.is_error, "{}", result.text());
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "first\r\nnew\r\nsecond\r\nlast\r\n"
    );
    assert!(result.text().starts_with("Applied "));
    assert!(matches!(
        result.display,
        Some(recode_core::Display::Diff { ref unified, .. }) if unified.contains("+second")
    ));
}

#[test]
fn edit_reports_a_truncated_diff_for_large_changes() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("large.txt");
    let original = (0..400)
        .map(|index| format!("old {index} {}\n", "x".repeat(70)))
        .collect::<String>();
    let updated = (0..400)
        .map(|index| format!("new {index} {}\n", "y".repeat(70)))
        .collect::<String>();
    std::fs::write(&path, &original).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"large.txt", "old_text":original, "new_text":updated}]),
    );
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("diff truncated"));
    assert!(result.text().len() < 26 * 1024);
    assert!(std::fs::read_to_string(path).unwrap().starts_with("new 0"));
}

#[test]
fn truncated_edit_diff_redacts_secrets_before_cutting_the_output() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let fake_token = format!("ghp_{}", "a".repeat(36));
    let contents = format!("{} {fake_token}\nold\n", "x".repeat(16_320));
    std::fs::write(root.join("note.txt"), contents).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"note.txt", "old_text":"old", "new_text":"new"}]),
    );
    // The edit leaves the token as it was, so it applies; the diff still never shows it.
    assert!(!result.is_error, "{}", result.text());
    assert!(!result.text().contains("ghp_aaaa"));
    let after = std::fs::read_to_string(root.join("note.txt")).unwrap();
    assert!(after.contains(&fake_token) && after.ends_with("new\n"));
}

#[test]
fn indented_replacement_that_exceeds_the_file_limit_is_refused() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let prefix = " ".repeat(262_144);
    let original = format!("{prefix}old\n{prefix}next\n");
    std::fs::write(root.join("note.txt"), &original).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"note.txt", "old_text":"old\nnext\n", "new_text":"x\n".repeat(33)}]),
    );
    assert!(result.is_error);
    assert!(result.text().contains("exceeds"));
    assert_eq!(
        std::fs::read_to_string(root.join("note.txt")).unwrap(),
        original
    );
}

#[test]
fn whitespace_edits_refuse_ambiguous_and_overlapping_matches() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("example.txt");
    let original = "foo \nbar \nfoo  \nbar  \n";
    std::fs::write(&path, original).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"example.txt", "old_text":"foo\nbar\n", "new_text":"changed\n", "replace_all":false}]),
    );
    assert!(result.is_error);
    assert!(result.text().contains("more than one"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    let overlapping = "a\r\na\r\na\r\n";
    std::fs::write(&path, overlapping).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"example.txt", "old_text":"a\na\n", "new_text":"changed\n", "replace_all":false}]),
    );
    assert!(result.is_error);
    assert!(result.text().contains("more than one"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), overlapping);
}

#[test]
fn multiline_edit_refuses_mixed_line_endings_instead_of_guessing() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let original = "first\r\nold\nlast\r\n";
    std::fs::write(root.join("mixed.txt"), original).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"mixed.txt", "old_text":"old", "new_text":"new\nmore"}]),
    );
    assert!(result.is_error);
    assert!(result.text().contains("mixed line endings"));
    assert_eq!(
        std::fs::read_to_string(root.join("mixed.txt")).unwrap(),
        original
    );
}

#[test]
fn failed_edit_reports_nearby_lines_without_changing_the_file() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let original = "heading\nlet count = value + 1;\n";
    std::fs::write(root.join("code.rs"), original).unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"code.rs", "old_text":"let count = value + 2;\n", "new_text":"replacement\n"}]),
    );
    assert!(result.is_error);
    assert!(result.text().contains("line 2"), "{}", result.text());
    assert_eq!(
        std::fs::read_to_string(root.join("code.rs")).unwrap(),
        original
    );
}

#[test]
fn edit_preserves_bom_and_final_newline() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("text.txt");
    std::fs::write(&path, "\u{feff}old\r\n").unwrap();
    let result = run_patch(
        &root,
        json!([{"path":"text.txt","old_text":"\u{feff}old\r\n","new_text":"\u{feff}new\r\n"}]),
    );
    assert!(!result.is_error, "{}", result.text());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "\u{feff}new\r\n");
}

#[test]
fn a_command_with_a_nonzero_exit_is_reported_as_an_error() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let call = ToolCall {
        id: "1".into(),
        name: "execute_command".into(),
        input: json!({"command":"exit 42"}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(result.is_error);
    assert!(result.text().contains("exit code 42"));
}

#[test]
fn a_required_booth_without_a_launcher_refuses_to_run_the_command() {
    use recode_core::ToolCall;
    use recode_tools::{Booth, ExecutionOptions};
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let call = ToolCall {
        id: "1".into(),
        name: "execute_command".into(),
        input: json!({"command":"printf changed > marker"}),
    };
    let options = ExecutionOptions {
        booth: Booth::Required,
        launcher: None,
        protected_paths: Vec::new(),
        read_allowed: None,
        vm: None,
        cancel: None,
        fast_build_tools: false,
        skip_shell_change_report: false,
        booth_unavailable_hint: None,
        ..ExecutionOptions::default()
    };
    let result = recode_tools::prepare(&call, &root)
        .unwrap()
        .run_with(&root, &options);
    assert!(result.is_error);
    assert!(!root.join("marker").exists());
}
