//! What the remote has is what the place that the push goes to says, and not what Git noted under its name:
//! that can come from another address, or from another program.

mod outgoing_repo;

use outgoing_repo::{Repo, found, git, key, passes, pattern, setting};
use recode_tape::outgoing::{Found, OutgoingError, check_default};
use std::fs;
use std::path::{Path, PathBuf};

/// A repository whose `origin` has a key in `old.js`, and an empty one beside it.
fn with_a_key_at_origin() -> (Repo, PathBuf) {
    let repo = Repo::new();
    repo.write("old.js", setting());
    repo.commit("old");
    repo.git(&["push", "-q", "origin", "main"]);
    let public = bare(&repo, "public.git");
    (repo, public)
}

fn bare(repo: &Repo, name: &str) -> PathBuf {
    let bare = repo.top.path().join(name);
    repo.git(&["init", "-q", "--bare", bare.to_str().unwrap()]);
    bare
}

fn go_to(repo: &Repo, address: &Path) {
    let address = address.to_str().unwrap();
    repo.git(&["remote", "set-url", "origin", address]);
}

/// Every commit was looked at, and the sentence that says why.
#[track_caller]
fn stopped(repo: &Repo) -> String {
    let error = repo.check().unwrap_err();
    let OutgoingError::Credential { places, whole } = &error else {
        panic!("{error}");
    };
    assert_eq!(places, &[pattern("old.js")]);
    assert!(!error.to_string().contains(&key()), "{error}");
    whole.clone().expect("it says why old texts count")
}

#[test]
fn what_another_address_had_does_not_count_for_the_new_one() {
    let (repo, public) = with_a_key_at_origin();
    repo.git(&["config", "fetch.prune", "false"]);
    passes(repo.check());
    go_to(&repo, &public);
    let old = repo.git(&["rev-parse", "refs/remotes/origin/main"]);
    for fetch in [&["fetch", "-q", "origin"][..], &["fetch", "-q", "--prune"]] {
        assert!(stopped(&repo).contains("has none of the commits"));
        assert_eq!(found(check_default(&repo.work)), [pattern("old.js")]);
        // A plain fetch leaves the branches of the old address where they are.
        assert_eq!(repo.git(&["rev-parse", "refs/remotes/origin/main"]), old);
        repo.git(fetch);
    }
    assert!(stopped(&repo).contains("has none of the commits"));
    assert_eq!(git(&public, &["for-each-ref"]), "");
}

#[test]
fn an_address_that_was_changed_and_changed_back_has_only_what_it_has() {
    let repo = Repo::new();
    let public = repo.top.path().join("origin.git");
    let private = bare(&repo, "private.git");
    go_to(&repo, &private);
    repo.write("old.js", setting());
    repo.commit("old");
    // Now `refs/remotes/origin/main` has the key.
    repo.git(&["push", "-q", "origin", "main"]);
    go_to(&repo, &public);
    assert_eq!(found(repo.check()), [pattern("old.js")]);
    repo.git(&["reset", "-q", "--hard", "HEAD^"]);
    repo.write("new.txt", "nothing in it\n");
    repo.commit("new");
    passes(repo.check());
}

#[test]
fn a_repository_that_was_made_again_at_the_same_address_has_nothing_yet() {
    let (repo, _) = with_a_key_at_origin();
    let origin = repo.top.path().join("origin.git");
    fs::remove_dir_all(&origin).unwrap();
    bare(&repo, "origin.git");
    assert!(stopped(&repo).contains("has none of the commits"));
}

#[test]
fn branches_that_another_program_keeps_under_the_name_of_the_remote_do_not_count() {
    for (name, rule) in [
        ("fetch", "trunk:refs/remotes/origin/trunk"),
        ("branches", "branches/*:refs/remotes/origin/*"),
    ] {
        let repo = Repo::new();
        repo.git(&["remote", "remove", "origin"]);
        repo.write("old.js", setting());
        repo.commit("old");
        // What `git svn clone` leaves, before the move to a new home.
        repo.git(&["config", &format!("svn-remote.svn.{name}"), rule]);
        repo.git(&["update-ref", "refs/remotes/origin/trunk", "HEAD"]);
        let home = bare(&repo, "home.git");
        repo.git(&["remote", "add", "origin", home.to_str().unwrap()]);
        assert!(stopped(&repo).contains("has none of the commits"));
        assert_eq!(git(&home, &["for-each-ref"]), "");

        // A look, which asks nobody, does not take them for those of the remote either.
        let mut look = Found::default();
        look.look_at("old.js", &setting());
        look.leave_out_sent(&repo.work, "origin").unwrap();
        assert_eq!(look.lines(), [pattern("old.js")], "{name}");
    }
}

/// `origin` has the old key, and since the last fetch somebody pushed another commit there.
fn with_a_newer_commit_there() -> (Repo, String) {
    let (repo, _) = with_a_key_at_origin();
    let other = repo.top.path().join("other");
    let origin = repo.top.path().join("origin.git");
    let [origin, folder] = [&origin, &other].map(|path| path.to_str().unwrap());
    repo.git(&["clone", "-q", "-b", "main", origin, folder]);
    for setting in [
        ["user.name", "t"],
        ["user.email", "t@example.invalid"],
        ["commit.gpgsign", "false"],
    ] {
        git(&other, &["config", setting[0], setting[1]]);
    }
    fs::write(other.join("theirs.txt"), "theirs\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-q", "-m", "theirs"]);
    git(&other, &["push", "-q", "origin", "main"]);
    let theirs = git(&other, &["rev-parse", "HEAD"]);

    repo.git(&["checkout", "-q", "-b", "work"]);
    repo.write("new.txt", "nothing in it\n");
    repo.commit("new");
    (repo, theirs)
}

#[test]
fn a_newer_commit_there_does_not_bring_the_old_ones_back() {
    let (repo, theirs) = with_a_newer_commit_there();
    let refs = repo.git(&["for-each-ref"]);
    passes(repo.check());
    repo.write("new.js", format!("// new\n{}", setting()));
    repo.commit("a key");
    assert_eq!(found(repo.check()), [pattern("new.js")]);

    // It was only asked: nothing was fetched.
    let here = repo.git(&["cat-file", "--batch-all-objects", "--batch-check"]);
    assert!(!here.contains(&theirs), "{here}");
    assert!(!repo.work.join(".git/FETCH_HEAD").exists());
    let after = repo.git(&["for-each-ref", "refs/remotes"]);
    assert!(refs.contains(&after), "{after}");
}

#[test]
fn a_remote_that_cannot_say_what_it_has_is_not_believed_to_have_it() {
    let (repo, _) = with_a_newer_commit_there();
    // Only the second version of Git's protocol has that question.
    repo.git(&["config", "protocol.version", "0"]);
    let why = stopped(&repo);
    assert!(why.contains("newer commits"), "{why}");
    assert!(why.contains("`git fetch`"), "{why}");
    repo.git(&["fetch", "-q", "origin"]);
    passes(repo.check());
}
