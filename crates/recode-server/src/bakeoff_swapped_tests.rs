//! A link that took the place of a variant's folder leads nowhere: not its agent, not its check, not Git.

use super::bakeoff_base::add_worktrees;
use super::loss_tests::changed_project;
use super::{BakeoffRecord, change_records, find_record, run_variant_worker};
use crate::tests::{temp_dirs, test_state};
use crate::theirs::{MOVED, SWAPS, Theirs, program};
use serde_json::json;
use std::fs;
use std::os::unix::fs::symlink;
use std::sync::Arc;

#[tokio::test]
async fn a_variant_does_nothing_behind_a_link() {
    for swap in SWAPS {
        let (_temp, project) = changed_project();
        let around = tempfile::tempdir().unwrap();
        let sides = add_worktrees(around.path(), &project, "bake_1", "HEAD").await;
        let [(folder, branch), _] = sides.unwrap();
        let worker = around.path().join("worker");
        program(&worker, "echo work > new.txt");
        let mut state = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!());
        state.dirs_override = Some(temp_dirs(&around.path().join("home")));
        state.config.executable = worker;
        let state = Arc::new(state);
        let variant = json!({
            "side": "a", "spec": { "label": "A" }, "branch": branch, "worktree_dir": folder,
            "status": "RUNNING", "duration_ms": 0, "verified": null, "has_web_preview": false,
            "files_changed": [], "insertions": 0, "deletions": 0, "log_tail": ""
        });
        let record: BakeoffRecord = serde_json::from_value(json!({
            "id": "bake_1", "prompt": "Change a page", "project_path": project, "base_sha": "HEAD",
            "verify_command": "touch checked", "created_unix": 1, "applied_winner": null,
            "variant_a": variant, "variant_b": variant
        }))
        .unwrap();
        let listed = change_records(&state, |all| {
            all.push(record.clone());
            Ok(())
        });
        assert!(listed.is_ok());
        let theirs = Theirs::like(&folder, &branch);
        swap(&theirs, &folder);

        let BakeoffRecord {
            base_sha,
            prompt,
            verify_command,
            variant_a,
            ..
        } = record;
        let spec = variant_a.spec;
        let id = "bake_1".to_owned();
        let shared = Arc::clone(&state);
        run_variant_worker(
            shared,
            id,
            project,
            true,
            folder,
            base_sha,
            spec,
            prompt,
            verify_command,
        )
        .await;

        let ended = find_record(&state, "bake_1").ok().unwrap().variant_a;
        assert_eq!(ended.status, "READY");
        assert_eq!(ended.verified, Some(false));
        assert_eq!(ended.files_changed, Vec::<String>::new());
        for said in [ended.log_tail, ended.changes_unknown.unwrap_or_default()] {
            assert!(said.contains(MOVED), "{said}");
        }
        theirs.assert_untouched();
    }
}

#[tokio::test]
async fn variants_get_no_folders_behind_a_link() {
    let (_temp, project) = changed_project();
    let theirs = Theirs::like(&project, "main");
    for linked in ["recode-bakeoffs", "recode-bakeoffs/bake_1"] {
        let around = tempfile::tempdir().unwrap();
        let link = around.path().join(linked);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(theirs.around(), &link).unwrap();

        let made = add_worktrees(around.path(), &project, "bake_1", "HEAD").await;

        made.unwrap_err();
        theirs.assert_untouched();
    }
}

/// Some people keep their temporary files on another disk.
#[tokio::test]
async fn variants_get_folders_where_the_folder_for_temporary_files_is_behind_a_link() {
    let (_temp, project) = changed_project();
    let around = tempfile::tempdir().unwrap();
    let (disk, temp) = (around.path().join("disk"), around.path().join("temp"));
    fs::create_dir(&disk).unwrap();
    symlink(&disk, &temp).unwrap();

    let sides = add_worktrees(&temp, &project, "bake_2", "HEAD").await;

    for (folder, _) in sides.unwrap() {
        assert!(folder.starts_with(disk.canonicalize().unwrap()));
        assert_eq!(
            fs::read_to_string(folder.join("page.txt")).unwrap(),
            "old\n"
        );
    }
}
