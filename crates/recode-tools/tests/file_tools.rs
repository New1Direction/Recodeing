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

#[test]
fn exact_edits_refuse_ambiguity_and_can_replace_every_match() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("text.txt");
    std::fs::write(&path, "café\ncafé\n").unwrap();
    let mut call = ToolCall {
        id: "1".into(),
        name: "edit_file".into(),
        input: json!({"path":"text.txt","old_text":"café","new_text":"tea"}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(result.is_error);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "café\ncafé\n");
    call.input["replace_all"] = json!(true);
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "tea\ntea\n");
}

#[test]
fn edit_preserves_bom_and_final_newline() {
    use recode_core::ToolCall;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("text.txt");
    std::fs::write(&path, "\u{feff}old\r\n").unwrap();
    let call = ToolCall {
        id: "1".into(),
        name: "edit_file".into(),
        input: json!({"path":"text.txt","old_text":"\u{feff}old\r\n","new_text":"new"}),
    };
    let result = recode_tools::prepare(&call, &root).unwrap().run(&root);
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
    };
    let result = recode_tools::prepare(&call, &root)
        .unwrap()
        .run_with(&root, &options);
    assert!(result.is_error);
    assert!(!root.join("marker").exists());
}
