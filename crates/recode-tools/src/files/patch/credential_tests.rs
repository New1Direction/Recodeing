//! A patch may change a file that holds credential-like text only when that text stays exactly as
//! it was: the edit neither changes, removes nor adds any.

use super::*;
use std::collections::HashMap;

const TOKEN: &str = "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

fn project_with(content: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let target = root.join("keys.rs");
    fs::write(&target, content).unwrap();
    (dir, root, target)
}

fn direct(root: &Path, target: &Path, edits: Value) -> ToolOutput {
    let mut hashes = HashMap::new();
    hashes.insert(
        target.to_path_buf(),
        hash_file_for_patch(root, target).unwrap(),
    );
    prepare_with_direct(
        &json!({"dry_run": false, "edits": edits}),
        root,
        Some(&hashes),
    )
    .unwrap()
    .run(root, &ExecutionOptions::default())
}

fn preview(root: &Path, edits: Value) -> ToolOutput {
    prepare(&json!({"dry_run": true, "edits": edits}), root)
        .unwrap()
        .preview(root, &ExecutionOptions::default())
}

fn refusal(out: ToolOutput) -> String {
    assert!(out.is_error, "expected a refusal: {out:?}");
    out.text()
}

fn file_with_key() -> String {
    format!("fn a() {{}}\nconst KEY: &str = \"{TOKEN}\";\nfn b() {{}}\n")
}

#[test]
fn an_edit_that_leaves_credential_text_as_it_was_applies() {
    let (_dir, root, target) = project_with(&file_with_key());

    let out = direct(
        &root,
        &target,
        json!([{"path": "keys.rs", "old_text": "fn b() {}", "new_text": "fn b() -> u8 { 1 }"}]),
    );

    assert!(!out.is_error, "{out:?}");
    let after = fs::read_to_string(&target).unwrap();
    assert!(
        after.contains(TOKEN),
        "the credential-like text is kept byte for byte"
    );
    assert!(after.contains("fn b() -> u8 { 1 }"));
    assert!(
        !out.text().contains("AAAAAAAAAAAA"),
        "the result is still redacted: {}",
        out.text()
    );
}

#[test]
fn a_preview_beside_credential_text_never_shows_it() {
    let (_dir, root, _target) = project_with(&file_with_key());

    let out = preview(
        &root,
        json!([{"path": "keys.rs", "old_text": "fn b() {}", "new_text": "fn c() {}"}]),
    );

    assert!(!out.is_error, "{out:?}");
    assert!(out.text().contains("fn c() {}"), "{}", out.text());
    assert!(!out.text().contains("AAAAAAAAAAAA"), "{}", out.text());
}

#[test]
fn an_edit_that_changes_credential_text_is_refused_and_says_what_to_do() {
    // Appending to the token from outside it changes the credential without naming it.
    let (_dir, root, target) = project_with(&file_with_key());

    let error = refusal(direct(
        &root,
        &target,
        json!([{"path": "keys.rs", "old_text": "\";\nfn b() {}", "new_text": "B\";\nfn b() {}"}]),
    ));

    assert!(error.contains("keys.rs"), "{error}");
    assert!(error.contains("exactly as it is"), "{error}");
    assert_eq!(fs::read_to_string(&target).unwrap(), file_with_key());
}

#[test]
fn an_edit_that_makes_credential_text_by_joining_is_refused() {
    let (_dir, root, target) = project_with(&file_with_key());
    let before = fs::read_to_string(&target).unwrap();
    fs::write(
        &target,
        format!("{before}const S: &str = \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\";\n"),
    )
    .unwrap();
    let before = fs::read_to_string(&target).unwrap();

    let error = refusal(direct(
        &root,
        &target,
        json!([{"path": "keys.rs", "old_text": "const S: &str = \"", "new_text": "const S: &str = \"sk-ant-api03-"}]),
    ));

    assert!(error.contains("exactly as it is"), "{error}");
    assert_eq!(fs::read_to_string(&target).unwrap(), before);
}

#[test]
fn deleting_a_file_that_holds_credential_text_is_still_refused() {
    let (_dir, root, target) = project_with(&file_with_key());

    let error = refusal(preview(&root, json!([{"path": "keys.rs", "op": "delete"}])));

    assert!(error.contains("credential-like"), "{error}");
    assert!(target.exists());
}
