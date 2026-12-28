use super::*;
use std::process::Command as Program;

/// Runs `script` in `folder` as someone else than the owner of this machine.
fn sh(folder: &Path, script: &str) -> String {
    let who = "export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid \
               GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid; set -e; ";
    let done = Program::new("/bin/sh")
        .args(["-c", &format!("{who}{script}")])
        .current_dir(folder)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{script}: {said}");
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// A project with one commit, and the folder it is in.
fn project() -> (tempfile::TempDir, PathBuf) {
    let top = tempfile::tempdir().unwrap();
    sh(
        top.path(),
        "git init -q p; cd p; echo a > a; git add a; git commit -qm one",
    );
    let project = top.path().join("p");
    (top, project)
}

/// A name for the agent, which is also a file name that all tests share.
fn agent(name: &str) -> String {
    format!("orb_{name}_{}", std::process::id())
}

fn bundle(bundle_path: &Path, bundle_bytes: u64, is_shallow: bool) -> WorkspaceBundle {
    WorkspaceBundle {
        bundle_path: bundle_path.to_owned(),
        snapshot_sha: "0".repeat(40),
        bundle_bytes,
        included_dirty: false,
        is_shallow,
        left_out: Vec::new(),
    }
}

#[test]
fn a_project_that_does_not_fit_is_not_left_out_in_silence() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("in.bundle");
    fs::write(&path, "bundle").unwrap();
    let sent = |bytes, most| sendable(&bundle(&path, bytes, false), most);
    assert_eq!(sent(6, Some(1024)).unwrap(), b"bundle");
    assert_eq!(sent(1 << 30, None).unwrap(), b"bundle");
    let error = sent(50_000, Some(48 * 1024)).unwrap_err();
    assert!(
        error.contains("49 KB") && error.contains("48 KB"),
        "{error}"
    );
    let error = sendable(&bundle(&path, 6, true), None).unwrap_err();
    assert!(error.contains("--unshallow"), "{error}");
}

/// Git takes nothing at all when one folder is a repository without a commit, and the agent began at the
/// last commit then.
#[tokio::test]
async fn a_repository_inside_does_not_keep_the_edits_out() {
    let (top, project) = project();
    sh(
        &project,
        "echo edit >> a; echo n > new; git init -q empty; echo s > empty/s; \
         git init -q full; cd full; echo f > f; git add f; git commit -qm f",
    );
    let packed = pack_workspace_bundle(&project, &agent("inside"))
        .await
        .unwrap();
    assert!(packed.included_dirty);
    let left_out = packed.left_out.join("\n");
    assert!(
        left_out.contains("empty") && left_out.contains("full"),
        "{left_out}"
    );
    let bundle = packed.bundle_path.display();
    let files = sh(
        top.path(),
        &format!(
            "git init -q there; cd there; git fetch -q {bundle} '+refs/*:refs/x/*'; \
             git checkout -q {}; cat a new",
            packed.snapshot_sha
        ),
    );
    assert_eq!(files, "a\nedit\nn");
    assert_eq!(sh(&project, "git diff --cached --name-only"), "");
}

#[tokio::test]
async fn a_shallow_clone_is_known_as_one() {
    let (top, project) = project();
    sh(&project, "echo b > b; git add b; git commit -qm two");
    sh(
        top.path(),
        "git clone -q --depth 1 \"file://$PWD/p\" shallow",
    );
    let shallow = pack_workspace_bundle(&top.path().join("shallow"), &agent("shallow")).await;
    assert!(shallow.unwrap().is_shallow);
    let whole = pack_workspace_bundle(&project, &agent("whole")).await;
    assert!(!whole.unwrap().is_shallow);
}

/// It would go to the other machine.
#[cfg(unix)]
#[test]
fn what_a_link_in_the_place_of_the_bundle_leads_to_is_not_sent() {
    let folder = tempfile::tempdir().unwrap();
    let (private, path) = (
        folder.path().join("private"),
        folder.path().join("in.bundle"),
    );
    fs::write(&private, "for nobody else").unwrap();
    std::os::unix::fs::symlink(&private, &path).unwrap();
    let error = sendable(&bundle(&path, 15, false), None).unwrap_err();
    assert!(error.contains("Nothing was started"), "{error}");
}

/// A bundle as an agent sends it back: two commits on top of the project, one on a branch of its own.
fn returned(top: &Path) -> PathBuf {
    sh(
        top,
        "git clone -q p there; cd there; git checkout -qb orb/1; echo 1 > one; git add one; \
         git commit -qm 'on its branch'; git checkout -q -b side HEAD~1; echo 2 > two; git add two; \
         git commit -qm 'on another'; git bundle create -q ../out.bundle HEAD --branches",
    );
    top.join("out.bundle")
}

#[tokio::test]
async fn work_on_another_branch_comes_back_too() {
    let (top, project) = project();
    let source = returned(top.path());
    let landed = import_source_into_branch(&project, &source, "orb/1")
        .await
        .unwrap();
    assert_eq!(landed.branch, "orb/1");
    assert_eq!(landed.others, ["orb/1-2"]);
    let subject = |branch: &str| sh(&project, &format!("git log -1 --format=%s {branch}"));
    assert_eq!(subject("orb/1"), "on another");
    assert_eq!(subject("orb/1-2"), "on its branch");
    assert_eq!(
        sh(&project, "git for-each-ref refs/recode-orb-back"),
        "",
        "nothing is left behind"
    );
    let again = import_source_into_branch(&project, &source, "orb/1").await;
    let again = again.unwrap();
    assert_eq!((again.branch, again.others), (landed.branch, landed.others));
}

#[tokio::test]
async fn pulling_a_worktree_preserves_another_fetch_in_progress() {
    let (top, project) = project();
    // Pause a pull after it fetched the previous commit and before it has read its temporary ref.
    sh(
        &project,
        "git fetch -q . HEAD; git update-ref refs/recode-orb-back/orb/1/head HEAD; \
         git worktree add -qb orb/1 ../agent; cd ../agent; echo b > b; git add b; git commit -qm two",
    );
    let pending = || sh(&project, "git for-each-ref refs/recode-orb-back");
    let before = pending();
    assert!(!before.is_empty());
    let landed = import_source_into_branch(&project, &top.path().join("agent"), "orb/1")
        .await
        .unwrap();
    assert_eq!(landed.branch, "orb/1");
    assert_eq!(landed.commit, sh(&project, "git rev-parse --short orb/1"));
    assert_eq!(
        pending(),
        before,
        "the first pull must still see its commit"
    );
    assert_eq!(sh(&project, "git log -1 --format=%s FETCH_HEAD"), "one");
}

#[tokio::test]
async fn pulling_again_does_not_take_your_commits_off_the_branch() {
    let (top, project) = project();
    let source = returned(top.path());
    let land = || import_source_into_branch(&project, &source, "orb/1");
    land().await.unwrap();
    sh(
        &project,
        "git checkout -q orb/1; echo mine > mine; git add mine; git commit -qm mine",
    );
    assert_eq!(land().await.unwrap().branch, "orb/1");
    assert_eq!(sh(&project, "git log -1 --format=%s orb/1"), "mine");
    assert_eq!(sh(&project, "git status --porcelain"), "");

    // Commits that do not go with the agent's stay too, and its work gets a branch of its own.
    sh(
        &project,
        "git reset -q --hard HEAD~2; echo b > b; git add b; git commit -qm apart",
    );
    let landed = land().await.unwrap();
    assert_eq!(landed.branch, "orb/1-3", "`-2` has its other branch");
    assert_eq!(sh(&project, "git log -1 --format=%s orb/1"), "apart");
    assert_eq!(sh(&project, "git status --porcelain"), "");
}

#[test]
fn an_empty_repository_is_named_once_even_if_git_reports_it_twice() {
    let reason = "'empty folder/' does not have a commit checked out";
    let first = format!("error: {reason}\n");
    assert_eq!(staging_errors(&first), [reason]);
    let both = format!("{first}error: unable to index file 'empty folder/'\n");
    assert_eq!(staging_errors(&both), [reason]);
    let other = "unable to index file 'another'";
    assert_eq!(
        staging_errors(&format!("{first}error: {other}\n")),
        [reason, other]
    );
    assert_eq!(staging_errors(&format!("error: {other}\n")), [other]);
}

#[tokio::test]
async fn what_an_agent_left_is_committed_and_the_rest_is_named() {
    let (_top, project) = project();
    sh(
        &project,
        "echo edit >> a; echo n > new; git init -q empty; echo s > empty/s",
    );
    let left_out = commit_what_is_left(&project, &project).await.unwrap();
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert!(left_out[0].contains("empty"), "{left_out:?}");
    let files = sh(&project, "git show --name-only --format= HEAD");
    assert_eq!(files, "a\nnew");
    assert!(
        commit_what_is_left(&project, &project).await.is_ok(),
        "nothing new"
    );
}

/// The folder for temporary files can be in a project.
#[tokio::test]
async fn nothing_is_committed_around_a_folder_that_lost_its_git() {
    let (_top, project) = project();
    sh(&project, "git clone -q . tmp/agent; echo edit >> a");
    let folder = project.join("tmp/agent");
    std::fs::remove_dir_all(folder.join(".git")).unwrap();
    std::fs::write(folder.join("new"), "work\n").unwrap();
    let is_now = || sh(&project, "git status --porcelain; git rev-parse HEAD");
    let before = is_now();

    let committed = commit_what_is_left(&project, &folder).await;
    let landed = import_source_into_branch(&project, &folder, "recode/agent").await;

    assert_eq!(is_now(), before);
    assert!(committed.is_err(), "{committed:?}");
    // The commit that the project is at is none of the agent's.
    assert!(landed.is_err(), "{landed:?}");
    assert_eq!(sh(&project, "git branch --list 'recode/*'"), "");
}

/// Linux gives a copy the time of now.
#[tokio::test]
async fn an_edit_in_the_moment_of_the_last_commit_is_packed() {
    let (top, project) = project();
    let index = project.join(".git/index");
    // The file has the length and the time that the index knows, as after an edit in the same moment.
    let then = std::time::SystemTime::now() - Duration::from_secs(60);
    let set = |file: &Path| {
        let file = fs::File::options().write(true).open(file).unwrap();
        file.set_modified(then).unwrap();
    };
    set(&project.join("a"));
    sh(
        &project,
        "git update-index --refresh -q; git ls-files -s > /dev/null",
    );
    fs::write(project.join("a"), "b\n").unwrap();
    set(&project.join("a"));
    set(&index);
    let packed = pack_workspace_bundle(&project, &agent("moment"))
        .await
        .unwrap();
    let read = format!(
        "git init -q there; cd there; git fetch -q {} '+refs/*:refs/x/*'; git show {}:a",
        packed.bundle_path.display(),
        packed.snapshot_sha
    );
    assert_eq!(sh(top.path(), &read), "b");
}
