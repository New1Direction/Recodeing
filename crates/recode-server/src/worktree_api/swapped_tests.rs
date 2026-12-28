//! A link that took the place of a thread's worktree leads nowhere: not its agents, not Git, not what is shown. Neither
//! does the way up from a worktree that lost its `.git`.

use super::loss_tests::{Place, Run, git};
use super::pull_request::commit_and_push;
use super::push;
use super::run::run_attempt;
use crate::chat_visuals_assets::ship_api::ship_run::open_pull_request;
use crate::theirs::{MOVED, PRIVATE, SWAPS, Theirs};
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
    // 1. A link to the project in place of the thread's worktree is refused and keeps the best attempt.
    let link = r#"own=$(pwd -P); mv "$own" "$own.moved"; ln -s "${own%/.recode/*}" "$own""#;
    let worker =
        format!(r#"case "$*" in *strong*) echo work > new.txt;; *) {link}; exit 1;; esac"#);
    let run = Run::new("cascade", &worker).await;
    for name in ["calc.py", "notes.txt"] {
        fs::write(run.project.join(name), "mine\n").unwrap();
    }
    let commits = git(&run.project, &["for-each-ref", "refs/heads/m*"]);

    run_attempt(&run.context, &run.worker).await;

    for name in ["calc.py", "notes.txt"] {
        let kept = fs::read_to_string(run.project.join(name));
        assert_eq!(kept.unwrap_or_default(), "mine\n", "link: {name}");
    }
    assert_eq!(
        git(&run.project, &["for-each-ref", "refs/heads/m*"]),
        commits
    );
    let kept = run.best_attempt_is_kept();
    let said = run.thread().error.unwrap_or_default();
    assert!(said.contains(MOVED), "{said}: {}", kept.display());

    // 2. Deleting or forging `<worktree>/.git` (pointing it at `project/.git`) cannot hijack the
    //    takeover: project-anchored resolution ignores `<worktree>/.git` and leaves `project` untouched.
    let forge = r#"own=$(pwd -P); printf 'gitdir: %s/.git\n' "${own%/.recode/*}" > .git"#;
    for tamper in ["rm .git", forge] {
        let worker =
            format!(r#"case "$*" in *strong*) echo work > new.txt;; *) {tamper}; exit 1;; esac"#);
        let run = Run::new("cascade", &worker).await;
        for name in ["calc.py", "notes.txt"] {
            fs::write(run.project.join(name), "mine\n").unwrap();
        }
        let commits = git(&run.project, &["for-each-ref", "refs/heads/m*"]);

        run_attempt(&run.context, &run.worker).await;

        for name in ["calc.py", "notes.txt"] {
            let kept = fs::read_to_string(run.project.join(name));
            assert_eq!(kept.unwrap_or_default(), "mine\n", "{tamper}: {name}");
        }
        assert_eq!(
            git(&run.project, &["for-each-ref", "refs/heads/m*"]),
            commits
        );
        assert!(
            run.context.work_dir.join("new.txt").is_file(),
            "{tamper}: strong attempt should land in the thread's real worktree"
        );
    }
}

/// Deleting or tampering `<worktree>/.git` (e.g. pointing it at an evil repo with `core.fsmonitor`
/// or at the project itself) never reads the project or runs attacker config, and an unregistered
/// directory is refused outright.
#[tokio::test]
async fn your_project_is_not_taken_for_a_worktree_that_lost_its_git() {
    let place = Place::new().await;
    let (id, folder, branch) = place.ended_thread().await;
    fs::write(place.project.join("calc.py"), format!("{PRIVATE}\n")).unwrap();
    fs::write(folder.join("thread.txt"), "from thread\n").unwrap();

    // Plant an evil repo with an fsmonitor command that creates `marker` if Git ever reads its config.
    let evil_tmp = tempfile::tempdir().unwrap();
    let evil = evil_tmp.path().join("evil");
    let marker = evil_tmp.path().join("PWNED");
    fs::create_dir(&evil).unwrap();
    git(&evil, &["init", "-q", "-b", "main"]);
    let cfg = format!(
        "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\tfsmonitor = sh -c 'touch \"{}\" && echo'\n",
        marker.display()
    );
    fs::write(evil.join(".git/config"), cfg).unwrap();

    let is_now = || {
        let asked = [&["status", "--porcelain"][..], &["for-each-ref"]];
        asked.map(|args| git(&place.project, args))
    };
    let before = is_now();

    // Forge `<worktree>/.git` to point to `evil/.git`, then inspect diff + verify: must ignore `.git`.
    fs::write(
        folder.join(".git"),
        format!("gitdir: {}\n", evil.join(".git").display()),
    )
    .unwrap();
    let shown = place.get(&format!("/{id}/diff")).await;
    assert!(
        !shown.to_string().contains(PRIVATE) && shown.to_string().contains("thread.txt"),
        "{shown}"
    );
    let check = json!({ "verify_command": "true" });
    let (checked, check_ans) = place.post(&format!("/{id}/verify"), check).await;
    assert_eq!(checked, 200, "{check_ans}");
    assert!(!marker.exists(), "evil fsmonitor executed on forged .git!");

    // Delete `<worktree>/.git`: diff still reads the real worktree, and delete refuses unsaved work.
    fs::remove_file(folder.join(".git")).unwrap();
    let shown = place.get(&format!("/{id}/diff")).await;
    assert!(!shown.to_string().contains(PRIVATE), "{shown}");
    let (removed, remove_ans) = place.delete(&format!("/{id}")).await;
    assert_eq!(removed, 409, "{remove_ans}");
    assert_eq!(is_now(), before);

    // If the worktree is also unregistered from `project/.git/worktrees`, every operation refuses.
    fs::remove_dir_all(
        place
            .project
            .join(".git/worktrees")
            .join(folder.file_name().unwrap()),
    )
    .unwrap();
    let shown = place.get(&format!("/{id}/diff")).await;
    let (checked, check) = place
        .post(
            &format!("/{id}/verify"),
            json!({ "verify_command": "true" }),
        )
        .await;
    let (merged, merge) = place.post(&format!("/{id}/merge"), json!({})).await;
    let push = commit_and_push(&place.project, &folder, &branch, "feat: a page").await;
    let push = push.unwrap_err().view();
    let (removed, remove) = place.delete(&format!("/{id}")).await;

    assert_eq!((checked, merged, removed), (400, 400, 409));
    for answer in [shown, check, merge, push, remove] {
        let said = answer.to_string();
        assert!(
            said.contains("not a registered worktree") && !said.contains(PRIVATE),
            "{said}"
        );
    }
    assert!(!marker.exists(), "evil fsmonitor executed!");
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

    let together = commit_and_push(&run.project, folder, branch, "feat: a page").await;
    let push = push::send_in(&run.project, folder, &format!("refs/heads/{branch}")).await;
    let ask = open_pull_request(&run.project, folder, "A page", "It is there.", false).await;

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
