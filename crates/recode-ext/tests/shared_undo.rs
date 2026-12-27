//! What going back does to the files of a project, checked against the cases that Solo's copy of these rules is
//! checked against too (`solo/tests/test_undo.cpp`).
#![cfg(unix)]

use recode_ext::turn_undo::{Since, TurnUndoGuard, rewind_files};
use serde_json::{Map, Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

const CASES: &str = include_str!("../../recode-tape/tests/recode-going-back-v1.json");

fn sh(folder: &Path, script: &str) {
    let mut shell = Command::new("sh");
    let done = shell.arg("-c").arg(script).current_dir(folder).status();
    let done = done.unwrap();
    assert!(done.success(), "{script}");
}

/// Everything in the project but Git's own folder. `/` ends the name of an empty folder, `*` one of a file that can
/// be run, and the text of a link is where it leads.
fn listing(root: &Path) -> Map<String, Value> {
    let mut found = Map::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let inside: Vec<_> = fs::read_dir(&folder).unwrap().map(Result::unwrap).collect();
        let name = |path: &Path| {
            path.strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned()
        };
        if inside.is_empty() && folder != root {
            found.insert(format!("{}/", name(&folder)), json!(""));
        }
        for entry in inside.iter().filter(|entry| entry.file_name() != ".git") {
            let (path, kind) = (entry.path(), entry.file_type().unwrap());
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_symlink() {
                let to = fs::read_link(&path).unwrap();
                found.insert(name(&path), json!(format!("-> {}", to.display())));
            } else {
                let can_run = path.metadata().unwrap().permissions().mode() & 0o100 != 0;
                let text = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
                let end = if can_run { "*" } else { "" };
                found.insert(format!("{}{end}", name(&path)), json!(text));
            }
        }
    }
    found
}

/// What there is after going back, and which files the answer names.
fn after(case: &Value) -> Value {
    let top = tempfile::tempdir().unwrap();
    let (root, undo) = (top.path().join("project"), top.path().join("undo"));
    fs::create_dir(&root).unwrap();
    sh(&root, case["start"].as_str().unwrap());
    let start = listing(&root);
    let mut messages = Vec::new();
    for step in case["steps"].as_array().unwrap() {
        let script = step[1].as_str().unwrap();
        if step[0] == "person" {
            sh(&root, script);
            continue;
        }
        assert_eq!(step[0], "turn");
        let message = format!("message {}", messages.len());
        let guard = TurnUndoGuard::capture(&root, &undo, "a turn").for_message(&message);
        sh(&root, script);
        drop(guard);
        messages.push(message);
    }
    let first = messages.len() - usize::try_from(case["back"].as_u64().unwrap()).unwrap();
    let since = Since {
        messages: &messages[first..],
        from_ms: 1,
    };
    let before = listing(&root);
    let mut found = Map::new();
    match rewind_files(&root, &undo, since, "back") {
        Ok(back) if back.missed.is_empty() => {}
        Ok(back) => drop(found.insert("left".into(), json!(back.missed))),
        Err(why) => {
            assert_eq!(listing(&root), before, "{why}");
            let named: Vec<_> = why.split('`').skip(1).step_by(2).collect();
            found.insert("refused".into(), json!(named));
        }
    }
    let now = listing(&root);
    let is_back = now == start;
    let files = if is_back {
        json!("as at the start")
    } else {
        now.into()
    };
    found.insert("files".into(), files);
    found.into()
}

#[test]
fn files_go_back_as_the_shared_cases_say() {
    let doc: Value = serde_json::from_str(CASES).unwrap();
    assert_eq!(doc["policy"], "recode-going-back@v1");
    let cases = doc["cases"].as_array().unwrap();
    assert!(cases.len() >= 24, "{} cases", cases.len());
    let mut wrong = Vec::new();
    for case in cases {
        let name = &case["name"];
        assert!(
            case["rust"] == case["solo"] || case["why"].is_string(),
            "{name} says no reason"
        );
        let found = after(case);
        if found != case["rust"] {
            wrong.push(format!("{name}\n  got:  {found}\n  want: {}", case["rust"]));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
