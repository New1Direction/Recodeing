//! A link that took the place of a thread's worktree leads nowhere: not its agents, not Git, not what is shown. Neither
//! does the way up from a worktree that lost its `.git`.

use super::loss_tests::{Place, Run, git};
use super::pull_request::commit_and_push;
use super::push;
use super::run::run_attempt;
use crate::chat_visuals_assets::ship_api::ship_run::open_pull_request;
use crate::theirs::{MOVED, NO_GIT, PRIVATE, SWAPS, Theirs};
use serde_json::json;
use std::fs;
use std::os::unix::fs::symlink;

#[tokio::test]
async fn no_agent_starts_behind_a_link() {
    // The second one gets a worktree of its own for its stronger agent.
    for (strategy, swap) in [
        ("single", SWAPS[0]),
        ("single", SWAPS[1]),
        ("cascade", SWAPS[1]),
    ] {
        let run = Run::new(strategy, "echo work > new.txt").await;
        let folder = &run.context.work_dir;
        let theirs = Theirs::like(folder, &run.context.branch);
        swap(&theirs, folder);

        run_attempt(&run.context, &run.worker).await;

        let thread = run.thread();
        assert_eq!(thread.status, "failed", "{strategy}");
        assert!(thread.output_tail.contains(MOVED), "{}", thread.output_tail);
        theirs.assert_untouched();
    }
}

/// Taking an attempt over begins with a reset of the thread's worktree.
#[tokio::test]
async fn a_better_attempt_does_not_take_the_place_of_your_own_changes() {
    // What the first agent runs puts a link to the project in the place of its worktree, or takes its `.git` away.
    let link = r#"own=$(pwd -P); mv "$own" "$own.moved"; ln -s "${own%/.recode/*}" "$own""#;
    for (first, reason) in [(link, MOVED), ("rm .git", NO_GIT)] {
        let worker =
            format!(r#"case "$*" in *strong*) echo work > new.txt;; *) {first}; exit 1;; esac"#);
        let run = Run::new("cascade", &worker).await;
        for name in ["calc.py", "notes.txt"] {
            fs::write(run.project.join(name), "mine\n").unwrap();
        }
        let commits = git(&run.project, &["for-each-ref", "refs/heads/m*"]);

        run_attempt(&run.context, &run.worker).await;

        for name in ["calc.py", "notes.txt"] {
            let kept = fs::read_to_string(run.project.join(name));
            assert_eq!(kept.unwrap_or_default(), "mine\n", "{first}: {name}");
        }
        assert_eq!(
            git(&run.project, &["for-each-ref", "refs/heads/m*"]),
            commits
        );
        let kept = run.best_attempt_is_kept();
        let said = run.thread().error.unwrap_or_default();
        assert!(said.contains(reason), "{said}: {}", kept.display());
    }
}

/// The next repository that Git finds is the project then.
#[tokio::test]
async fn your_project_is_not_taken_for_a_worktree_that_lost_its_git() {
    let place = Place::new().await;
    let (id, folder, branch) = place.ended_thread().await;
    fs::write(place.project.join("calc.py"), format!("{PRIVATE}\n")).unwrap();
    fs::remove_file(folder.join(".git")).unwrap();
    let is_now = || {
        let asked = [&["status", "--porcelain"][..], &["for-each-ref"]];
        asked.map(|args| git(&place.project, args))
    };
    let before = is_now();

    let shown = place.get(&format!("/{id}/diff")).await;
    let check = json!({ "verify_command": "true" });
    let (checked, check) = place.post(&format!("/{id}/verify"), check).await;
    let (merged, merge) = place.post(&format!("/{id}/merge"), json!({})).await;
    let push = commit_and_push(&folder, &branch, "feat: a page").await;
    let push = push.unwrap_err().view();
    let (removed, remove) = place.delete(&format!("/{id}")).await;

    assert_eq!((checked, merged, removed), (400, 400, 409));
    for answer in [shown, check, merge, push, remove] {
        let said = answer.to_string();
        assert!(said.contains(NO_GIT) && !said.contains(PRIVATE), "{said}");
    }
    assert_eq!(is_now(), before);
    // The person can still be rid of it.
    let (removed, answer) = place.delete(&format!("/{id}?discard_work=true")).await;
    assert_eq!(removed, 200, "{answer}");
}

#[tokio::test]
async fn nothing_behind_a_link_is_shown_checked_merged_or_removed() {
    for swap in SWAPS {
        let place = Place::new().await;
        let (id, folder, branch) = place.ended_thread().await;
        let theirs = Theirs::like(&folder, &branch);
        swap(&theirs, &folder);

        let shown = place.get(&format!("/{id}/diff")).await;
        assert!(shown["diff"].as_str().unwrap().contains(MOVED), "{shown}");
        let check = json!({ "verify_command": "true" });
        let (status, checked) = place.post(&format!("/{id}/verify"), check).await;
        assert_eq!(status, 400, "{checked}");
        let (status, merged) = place.post(&format!("/{id}/merge"), json!({})).await;
        assert_eq!(status, 400, "{merged}");
        // The person can still be rid of it.
        let (status, removed) = place.delete(&format!("/{id}")).await;
        assert_eq!(status, 200, "{removed}");
        for answer in [shown, checked, merged, removed] {
            assert!(!answer.to_string().contains(PRIVATE), "{answer}");
        }
        theirs.assert_untouched();
    }
}

#[tokio::test]
async fn a_thread_is_rejected_without_a_look_behind_a_link() {
    for swap in SWAPS {
        let place = Place::new().await;
        let (id, folder, branch) = place.ended_thread().await;
        let theirs = Theirs::like(&folder, &branch);
        swap(&theirs, &folder);

        let (status, rejected) = place.post(&format!("/{id}/reject"), json!({})).await;

        assert_eq!(status, 200, "{rejected}");
        assert_eq!(rejected["thread"]["diff_files"], 0, "{rejected}");
        theirs.assert_untouched();
    }
}

#[tokio::test]
async fn nothing_behind_a_link_is_pushed() {
    let run = Run::new("single", "").await;
    let (folder, branch) = (&run.context.work_dir, &run.context.branch);
    let theirs = Theirs::like(folder, branch);
    theirs.take_place(folder);

    let together = commit_and_push(folder, branch, "feat: a page").await;
    let push = push::send(folder, &format!("refs/heads/{branch}")).await;
    let ask = open_pull_request(folder, "A page", "It is there.", false).await;

    for said in [
        together.unwrap_err().to_string(),
        push.unwrap_err().to_string(),
        ask.unwrap_err(),
    ] {
        assert!(said.contains(MOVED), "{said}");
    }
    theirs.assert_untouched();
}

#[tokio::test]
async fn a_thread_gets_no_worktree_behind_a_link() {
    for linked in [".recode", ".recode/worktrees"] {
        let place = Place::new().await;
        let theirs = Theirs::like(&place.project, "main");
        let link = place.project.join(linked);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(theirs.around(), &link).unwrap();

        let (status, answer) = place.post("", json!({ "prompt": "Change a file" })).await;

        assert_eq!(status, 400, "{answer}");
        let error = answer["error"].as_str().unwrap();
        assert!(error.starts_with("Not started"), "{error}");
        theirs.assert_untouched();
    }
}

/// The commands of an agent can take its worktree off Git's list as well. Git then removes the one that the link leads to.
#[tokio::test]
async fn the_work_of_another_thread_is_not_removed_through_a_link_to_it() {
    let place = Place::new().await;
    let (id, folder, _) = place.ended_thread().await;
    let (_, others, _) = place.ended_thread().await;
    let work = others.join("their work.txt");
    fs::write(&work, "work\n").unwrap();
    fs::rename(&folder, folder.with_extension("moved")).unwrap();
    symlink(&others, &folder).unwrap();
    let list = place.project.join(".git/worktrees");
    fs::remove_dir_all(list.join(folder.file_name().unwrap())).unwrap();

    let (rejected, _) = place.post(&format!("/{id}/reject"), json!({})).await;
    let (removed, _) = place.delete(&format!("/{id}?discard_work=true")).await;

    assert_eq!((rejected, removed), (200, 200));
    assert!(work.exists());
}
