//! Regression tests for patch apply ergonomics and code_impact schema clarity.

use recode_core::ToolCall;
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[test]
fn patch_apply_with_review_id_tolerates_preview_page_fields() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.py"), "x = 1\n").unwrap();

    let preview = ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: json!({
            "dry_run": true,
            "diff_limit": 500,
            "edits": [{"path": "a.py", "old_text": "x = 1", "new_text": "x = 2"}]
        }),
    };
    let preview_out = recode_tools::prepare(&preview, &root).unwrap().run(&root);
    assert!(!preview_out.is_error, "{}", preview_out.text());
    let review_id = preview_out.data["review_id"].as_str().unwrap().to_owned();

    // Models sometimes carry diff_limit or diff_offset=0 over into the apply call.
    let apply = ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: json!({
            "dry_run": false,
            "review_id": review_id,
            "diff_limit": 100
        }),
    };
    let apply_out = recode_tools::prepare(&apply, &root).unwrap().run(&root);
    assert!(!apply_out.is_error, "{}", apply_out.text());
    assert_eq!(fs::read_to_string(root.join("a.py")).unwrap(), "x = 2\n");
}

#[test]
fn patch_apply_still_rejects_invalid_diff_limit_values() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.py"), "x = 1\n").unwrap();

    let preview = ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: json!({
            "dry_run": true,
            "edits": [{"path": "a.py", "old_text": "x = 1", "new_text": "x = 2"}]
        }),
    };
    let review_id = recode_tools::prepare(&preview, &root)
        .unwrap()
        .run(&root)
        .data["review_id"]
        .as_str()
        .unwrap()
        .to_owned();

    for bad in [
        json!({"dry_run": false, "review_id": review_id, "diff_limit": 0}),
        json!({"dry_run": false, "review_id": review_id, "diff_offset": -1}),
    ] {
        let call = ToolCall {
            id: "bad".into(),
            name: "patch".into(),
            input: bad,
        };
        assert!(recode_tools::prepare(&call, &root).is_err());
    }
}

#[test]
fn direct_patch_applies_three_already_read_files_in_one_call() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut read_hashes: HashMap<PathBuf, [u8; 32]> = HashMap::new();
    for (name, body) in [
        ("classifier.py", "def classify(): return 'old'\n"),
        ("ledger.py", "def load(): return 0\n"),
        ("watcher.py", "def watch(): return None\n"),
    ] {
        let path = root.join(name);
        fs::write(&path, body).unwrap();
        let read_call = ToolCall {
            id: format!("read-{name}"),
            name: "read_file".into(),
            input: json!({"path": name}),
        };
        let out = recode_tools::prepare(&read_call, &root).unwrap().run(&root);
        assert!(!out.is_error);
        let hash = recode_tools::hash_file_for_patch(&root, &path).unwrap();
        read_hashes.insert(path, hash);
    }

    let direct = ToolCall {
        id: "direct-3".into(),
        name: "patch".into(),
        input: json!({
            "dry_run": false,
            "edits": [
                {"path": "classifier.py", "old_text": "'old'", "new_text": "'new'"},
                {"path": "ledger.py", "old_text": "0", "new_text": "1"},
                {"path": "watcher.py", "old_text": "None", "new_text": "True"}
            ]
        }),
    };
    let prepared =
        recode_tools::prepare_with_direct_patch(&direct, &root, Some(&read_hashes)).unwrap();
    let out = prepared.run(&root);
    assert!(!out.is_error, "{}", out.text());
    assert!(
        fs::read_to_string(root.join("classifier.py"))
            .unwrap()
            .contains("'new'")
    );
    assert!(
        fs::read_to_string(root.join("ledger.py"))
            .unwrap()
            .contains("1")
    );
    assert!(
        fs::read_to_string(root.join("watcher.py"))
            .unwrap()
            .contains("True")
    );
}

#[test]
fn tool_schemas_clarify_direct_patch_and_symbol_scoped_code_impact() {
    let specs = recode_tools::specs();
    let impact = specs.iter().find(|s| s.name == "code_impact").unwrap();
    assert!(
        impact
            .description
            .contains("Skip when you have already read"),
        "{}",
        impact.description
    );
    let patch = specs.iter().find(|s| s.name == "patch").unwrap();
    let dry_run_desc = patch.input_schema["properties"]["dry_run"]["description"]
        .as_str()
        .unwrap();
    assert!(
        dry_run_desc.contains("applies edits directly"),
        "{dry_run_desc}"
    );
}
