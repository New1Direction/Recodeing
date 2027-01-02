//! Deterministic regression tests for error-recovery improvements in `recode-tools`:
//! 1. Stale external file edits preserve current region text when `old_text` no longer matches.
//! 2. Multi-hunk stale/mismatched patches report ALL failing replacements in one response.
//! 3. Overlapping batch replacements identify exact replacement indices, lines, and merged text.
//! 4. Pending CI checks (`gh pr checks` exit 8 or `|| true` pending output) carry structured
//!    `exit_semantics = "ci_pending"`, canonical `ci_target`, and stripped spinner noise.
//! 5. Expected nonzero exits (`grep` exit 1) are distinguished from actual failures
//!    (`pipefail` SIGPIPE 141 and masked stderr failures under exit 0).

use recode_core::ToolCall;
use recode_tools::{Booth, ExecutionOptions};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

fn preview_call(edits: Value) -> ToolCall {
    ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: json!({"dry_run": true, "edits": edits}),
    }
}

fn direct_call(edits: Value) -> ToolCall {
    ToolCall {
        id: "direct".into(),
        name: "patch".into(),
        input: json!({"dry_run": false, "edits": edits}),
    }
}

fn exec_no_booth(root: &Path, command: &str) -> recode_core::ToolOutput {
    let call = ToolCall {
        id: "cmd".into(),
        name: "execute_command".into(),
        input: json!({"command": command}),
    };
    let opts = ExecutionOptions {
        booth: Booth::Off,
        ..ExecutionOptions::default()
    };
    recode_tools::prepare(&call, root)
        .unwrap()
        .run_with(root, &opts)
}

#[cfg(unix)]
fn write_fake_gh(dir: &Path, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("fake-bin");
    fs::create_dir_all(&bin).unwrap();
    let gh = bin.join("gh");
    fs::write(&gh, script).unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[test]
fn stale_external_edit_breaking_old_text_returns_current_region_snippet() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("worker.rs");
    fs::write(
        &file,
        "fn setup() {}\nfn handle_job(limit: u32) -> u32 {\n    limit + 1\n}\nfn teardown() {}\n",
    )
    .unwrap();

    // Preview succeeds on the initial file contents.
    let edits = json!([{
        "path": "worker.rs",
        "old_text": "fn handle_job(limit: u32) -> u32 {\n    limit + 1\n}",
        "new_text": "fn handle_job(limit: u32) -> u32 {\n    limit + 2\n}"
    }]);
    let prev = recode_tools::prepare(&preview_call(edits.clone()), &root)
        .unwrap()
        .run(&root);
    assert!(!prev.is_error, "{}", prev.text());
    let review_id = prev.data["review_id"].as_str().unwrap().to_owned();

    // An external edit modifies the target region so the old_text no longer matches.
    fs::write(
        &file,
        "fn setup() {}\nfn handle_job(limit: u64) -> u64 {\n    limit + 10\n}\nfn teardown() {}\n",
    )
    .unwrap();

    let apply = ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: json!({"dry_run": false, "review_id": review_id, "edits": edits}),
    };
    let out = recode_tools::prepare(&apply, &root).unwrap().run(&root);
    assert!(out.is_error);
    assert_eq!(out.data["error"], "patch_review_changed");
    let text = out.text();
    // Regression: previously Err(_) discarded the current region text and forced a read_file round-trip.
    assert!(
        text.contains("fn handle_job(limit: u64) -> u64") && text.contains("limit + 10"),
        "stale external change should inline the current disk text for 1-step recovery; got:\n{text}"
    );
    // File must remain untouched.
    assert!(fs::read_to_string(&file).unwrap().contains("limit + 10"));

    // Also verify the direct-apply stale path (after read_file hash was recorded).
    let old_hash = recode_tools::hash_file_for_patch(&root, &file).unwrap();
    let mut read_hashes = HashMap::new();
    read_hashes.insert(file.clone(), old_hash);
    let direct_edits = json!([{
        "path": "worker.rs",
        "old_text": "limit + 10",
        "new_text": "limit + 20",
        "replace_all": true
    }]);
    let prepared = recode_tools::prepare_with_direct_patch(
        &direct_call(direct_edits),
        &root,
        Some(&read_hashes),
    )
    .unwrap();
    fs::write(
        &file,
        "fn setup() {}\nfn handle_job(limit: u64) -> u64 {\n    limit + 99\n}\nfn teardown() {}\n",
    )
    .unwrap();
    let out2 = prepared.run(&root);
    assert!(out2.is_error);
    assert_eq!(out2.data["error"], "patch_review_changed");
    let text2 = out2.text();
    assert!(
        text2.contains("limit + 99"),
        "direct stale apply should inline current disk region text; got:\n{text2}"
    );
}

#[test]
fn multi_hunk_stale_patch_reports_all_mismatched_replacements_together() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(
        root.join("multi.rs"),
        "fn alpha() -> i32 { 10 }\nfn beta() -> i32 { 20 }\nfn gamma() -> i32 { 30 }\n",
    )
    .unwrap();

    // Replacement 1 and 3 are both stale; replacement 2 matches.
    let edits = json!([{
        "path": "multi.rs",
        "replacements": [
            {"old_text": "fn alpha() -> i32 { 1 }", "new_text": "fn alpha() -> i32 { 11 }"},
            {"old_text": "fn beta() -> i32 { 20 }", "new_text": "fn beta() -> i32 { 22 }"},
            {"old_text": "fn gamma() -> i32 { 3 }", "new_text": "fn gamma() -> i32 { 33 }"}
        ]
    }]);
    let out = recode_tools::prepare(&preview_call(edits), &root)
        .unwrap()
        .run(&root);
    assert!(out.is_error);
    let text = out.text();
    assert!(
        text.contains("replacement 1 of 3") && text.contains("replacement 3 of 3"),
        "expected BOTH failing replacements reported in one response; got:\n{text}"
    );
    assert!(
        text.contains("fn alpha() -> i32 { 10 }") && text.contains("fn gamma() -> i32 { 30 }"),
        "expected current disk text for BOTH failing replacements; got:\n{text}"
    );
}

#[test]
fn overlapping_batch_replacements_name_indices_lines_and_merged_region() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(
        root.join("pool.rs"),
        "line 1\nfn dispatch() {\n    let a = 1;\n    let b = 2;\n}\nline 6\n",
    )
    .unwrap();

    let edits = json!([{
        "path": "pool.rs",
        "replacements": [
            {"old_text": "fn dispatch() {\n    let a = 1;\n    let b = 2;\n}", "new_text": "fn dispatch() {\n    let a = 10;\n    let b = 2;\n}"},
            {"old_text": "    let a = 1;\n    let b = 2;", "new_text": "    let a = 1;\n    let b = 20;"}
        ]
    }]);
    let out = recode_tools::prepare(&preview_call(edits), &root)
        .unwrap()
        .run(&root);
    assert!(out.is_error);
    let text = out.text();
    assert!(
        text.contains("replacement 1") && text.contains("replacement 2"),
        "overlap error must name the conflicting replacement indices; got:\n{text}"
    );
    assert!(
        text.contains("lines 2-5") && text.contains("let b = 2;"),
        "overlap error must show the line range and merged current snippet; got:\n{text}"
    );
}

#[cfg(unix)]
#[test]
fn pending_ci_checks_emit_structured_semantics_target_and_strip_spinners() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let bin = write_fake_gh(
        &root,
        r#"#!/bin/sh
printf '⣾\n⣽\n⣻\n⢿\nSome checks are still pending\n0 cancelled, 0 failing, 2 successful, 0 skipped, and 1 pending checks\nbuild-linux\tpending\t1m20s\n'
exit 8
"#,
    );

    // 1. Direct `gh pr checks 48` exiting with documented code 8.
    let cmd_ec8 = format!(
        "PATH=\"{}:$PATH\" gh pr checks 48 -R owner/repo",
        bin.display()
    );
    let out1 = exec_no_booth(&root, &cmd_ec8);
    assert_eq!(out1.data["exit_code"], 8);
    assert_eq!(out1.data["exit_semantics"], "ci_pending");
    assert_eq!(out1.data["ci_target"], "pr#48");
    assert_eq!(out1.data["ci_watch"], false);
    assert!(
        !out1.text().contains('⣾') && !out1.text().contains('⢿'),
        "braille spinner lines should be stripped; got:\n{}",
        out1.text()
    );

    // 2. `gh pr checks 48 || true` masking exit code 8 to 0.
    let cmd_or_true = format!(
        "PATH=\"{}:$PATH\" gh pr checks 48 -R owner/repo 2>&1 || true",
        bin.display()
    );
    let out2 = exec_no_booth(&root, &cmd_or_true);
    assert_eq!(out2.data["exit_code"], 0);
    assert_eq!(out2.data["exit_semantics"], "ci_pending");
    assert_eq!(out2.data["ci_target"], "pr#48");
    assert_eq!(out2.data["ci_watch"], false);
}

#[test]
fn command_semantics_distinguish_expected_nomatch_sigpipe_141_and_masked_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("sample.txt"), "alpha\nbeta\ngamma\n").unwrap();

    // 1. Expected nonzero: grep finding no match (exit 1, clean stderr).
    let grep_out = exec_no_booth(&root, "grep -n 'not_present_anywhere' sample.txt");
    assert_eq!(grep_out.data["exit_code"], 1);
    assert_eq!(grep_out.data["exit_semantics"], "no_match");

    // 2. Actual failure: bash -euo pipefail + `| head` causing SIGPIPE exit 141.
    let sigpipe_out = exec_no_booth(
        &root,
        "bash -euo pipefail -c 'yes line_payload | head -n 1; echo AFTER_HEAD'",
    );
    assert_eq!(sigpipe_out.data["exit_code"], 141);
    assert_eq!(sigpipe_out.data["exit_semantics"], "sigpipe_aborted");
    assert!(
        sigpipe_out.text().to_ascii_lowercase().contains("sigpipe")
            && sigpipe_out.text().to_ascii_lowercase().contains("pipefail"),
        "SIGPIPE 141 should include an actionable recovery note; got:\n{}",
        sigpipe_out.text()
    );

    // 3. Actual failure masked to exit 0 by `;` or `|| true`.
    let masked_out = exec_no_booth(&root, "echo 'Unknown JSON field: \"jobs\"' >&2; echo done");
    assert_eq!(masked_out.data["exit_code"], 0);
    assert_eq!(masked_out.data["exit_semantics"], "masked_failure");
    assert!(
        masked_out.text().to_ascii_lowercase().contains("masked"),
        "masked stderr failure should surface a warning; got:\n{}",
        masked_out.text()
    );
}
