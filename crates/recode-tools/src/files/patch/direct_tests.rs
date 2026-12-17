//! Direct `patch` applies (`dry_run=false` with no `review_id`): what they allow and refuse.

use super::*;
use std::collections::HashMap;

fn read_hashes(root: &Path, names: &[&str]) -> HashMap<PathBuf, [u8; 32]> {
    names
        .iter()
        .map(|name| {
            let path = root.join(name);
            let hash = hash_file_for_patch(root, &path).unwrap();
            (path, hash)
        })
        .collect()
}

#[test]
fn a_direct_patch_updates_every_file_the_model_read_in_one_step() {
    // Each file's read hash is the guarantee that the model saw it; how many files one patch
    // touches adds nothing to that, so three read files are as safe as one.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for name in ["a.rs", "b.rs", "c.rs"] {
        fs::write(root.join(name), "fn v() -> i32 { 1 }\n").unwrap();
    }
    let hashes = read_hashes(&root, &["a.rs", "b.rs", "c.rs"]);
    let edits: Vec<Value> = ["a.rs", "b.rs", "c.rs"]
        .iter()
        .map(|name| json!({"path": name, "old_text": "1", "new_text": "2"}))
        .collect();

    let prepared = prepare_with_direct(
        &json!({"dry_run": false, "edits": edits}),
        &root,
        Some(&hashes),
    )
    .unwrap();
    let out = prepared.run(&root, &ExecutionOptions::default());

    assert!(!out.is_error, "{out:?}");
    for name in ["a.rs", "b.rs", "c.rs"] {
        assert_eq!(
            fs::read_to_string(root.join(name)).unwrap(),
            "fn v() -> i32 { 2 }\n"
        );
    }
}

#[test]
fn a_direct_replace_all_patch_of_many_files_still_needs_every_file_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for name in ["a.rs", "b.rs", "c.rs"] {
        fs::write(root.join(name), "fn v() -> i32 { 1 }\n").unwrap();
    }
    let hashes = read_hashes(&root, &["a.rs", "b.rs"]);
    let edits: Vec<Value> = ["a.rs", "b.rs", "c.rs"]
        .iter()
        .map(|name| json!({"path": name, "old_text": "1", "new_text": "2", "replace_all": true}))
        .collect();

    let error = prepare_with_direct(
        &json!({"dry_run": false, "edits": edits}),
        &root,
        Some(&hashes),
    )
    .err()
    .unwrap();

    assert!(error.contains("c.rs"), "{error}");
    for name in ["a.rs", "b.rs", "c.rs"] {
        assert_eq!(
            fs::read_to_string(root.join(name)).unwrap(),
            "fn v() -> i32 { 1 }\n"
        );
    }
}

#[test]
fn a_direct_patch_names_every_unread_file_and_how_to_recover() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for name in ["a.rs", "b.rs", "c.rs"] {
        fs::write(root.join(name), "fn v() -> i32 { 1 }\n").unwrap();
    }
    let hashes = read_hashes(&root, &["b.rs"]);
    let edits: Vec<Value> = ["a.rs", "b.rs", "c.rs"]
        .iter()
        .map(|name| json!({"path": name, "old_text": "1", "new_text": "2", "replace_all": true}))
        .collect();

    let error = prepare_with_direct(
        &json!({"dry_run": false, "edits": edits}),
        &root,
        Some(&hashes),
    )
    .err()
    .unwrap();

    assert!(error.contains("\"a.rs\", \"c.rs\""), "{error}");
    assert!(!error.contains("b.rs"), "{error}");
    assert!(error.contains("nothing was written"), "{error}");
    assert!(error.contains("send the same patch again"), "{error}");
    // The agent refuses a preview of an unread file too, so the error must not offer one.
    assert!(!error.contains("dry_run=true"), "{error}");
}

#[test]
fn a_direct_patch_of_text_it_wrote_out_needs_no_read() {
    // The model often reads with a shell command (`sed -n`), which records no read. An exact
    // replacement that must match once shows the model has the text it replaces, so asking it to
    // read the file again and resend the whole patch only costs two model turns.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.rs"), "fn v() -> i32 { 1 }\n").unwrap();
    let input = json!({"dry_run": false, "edits": [
        {"path": "a.rs", "old_text": "fn v() -> i32 { 1 }", "new_text": "fn v() -> i32 { 2 }"},
    ]});

    let prepared = prepare_with_direct(&input, &root, Some(&HashMap::new())).unwrap();
    assert!(prepared.requires_prior_read_paths(|_| false).is_empty());
    let out = prepared.run(&root, &ExecutionOptions::default());

    assert!(!out.is_error, "{out:?}");
    assert_eq!(
        fs::read_to_string(root.join("a.rs")).unwrap(),
        "fn v() -> i32 { 2 }\n"
    );
}

#[test]
fn a_direct_replace_all_patch_of_an_unread_file_still_needs_a_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.rs"), "1 1\n").unwrap();
    let input = json!({"dry_run": false, "edits": [
        {"path": "a.rs", "old_text": "1", "new_text": "2", "replace_all": true},
    ]});

    let error = prepare_with_direct(&input, &root, Some(&HashMap::new()))
        .err()
        .unwrap();

    assert!(
        error.contains("a.rs") && error.contains("nothing was written"),
        "{error}"
    );
    assert_eq!(fs::read_to_string(root.join("a.rs")).unwrap(), "1 1\n");
}

#[test]
fn an_unread_file_changed_after_the_patch_was_prepared_is_not_written() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.rs"), "fn v() -> i32 { 1 }\n").unwrap();
    let input = json!({"dry_run": false, "edits": [
        {"path": "a.rs", "old_text": "{ 1 }", "new_text": "{ 2 }"},
    ]});
    let prepared = prepare_with_direct(&input, &root, Some(&HashMap::new())).unwrap();

    fs::write(
        root.join("a.rs"),
        "fn v() -> i32 { 1 } // changed by someone else\n",
    )
    .unwrap();
    let out = prepared.run(&root, &ExecutionOptions::default());

    assert!(out.is_error, "{out:?}");
    assert_eq!(
        fs::read_to_string(root.join("a.rs")).unwrap(),
        "fn v() -> i32 { 1 } // changed by someone else\n"
    );
}
