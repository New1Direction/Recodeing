//! What goes out beside the commits: a text for GitHub, and a folder that a program uploads.
#![cfg(unix)]

mod outgoing_repo;

use outgoing_repo::{Repo, key, pattern, setting};
use recode_core::Coded;
use recode_tape::outgoing::{OutgoingError, check_folder, check_texts};
use std::fs;
use std::os::unix::fs::symlink;

#[track_caller]
fn places(result: Result<(), OutgoingError>) -> Vec<String> {
    let error = result.unwrap_err();
    assert_eq!(error.code(), "outgoing_credential", "{error}");
    let message = error.to_string();
    assert!(message.contains("nothing was sent"), "{message}");
    assert!(!message.contains(&key()), "{message}");
    assert!(!message.contains("git yourself"), "{message}");
    match error {
        OutgoingError::Unsent { places, .. } => places,
        other => panic!("{other}"),
    }
}

#[test]
fn a_text_for_github_is_looked_at() {
    let (title, text) = (
        "the title of the pull request",
        "the text of the pull request",
    );
    let body = format!(
        "Set `OPENAI_API_KEY=your-key-here` first.\n\nI used {}.",
        key()
    );
    let refused = check_texts(&[(title, "Add a setting"), (text, &body)]);
    assert_eq!(places(refused), [pattern(text)]);
    let refused = check_texts(&[(title, &key()), (text, "nothing in it")]);
    assert_eq!(places(refused), [pattern(title)]);
    check_texts(&[
        (title, "Add a setting"),
        (text, "Set `OPENAI_API_KEY=your-key-here`."),
    ])
    .unwrap();
    check_texts(&[]).unwrap();
}

#[test]
fn every_file_of_a_folder_that_is_uploaded_is_looked_at() {
    let repo = Repo::new();
    let origin = Some("origin");
    repo.write(".gitignore", ".env.production\nout/\n");
    repo.write("old.js", setting());
    repo.commit("old");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.write("old.js", format!("// more\n{}", setting()));
    repo.commit("more");
    // `.git` has the key too, and is not taken along.
    repo.git(&["config", "x.y", &key()]);
    check_folder(&repo.work, origin).unwrap();
    // Without a remote nobody has it.
    assert_eq!(places(check_folder(&repo.work, None)), [pattern("old.js")]);

    repo.write("src/new.js", setting());
    repo.commit("new");
    assert_eq!(
        places(check_folder(&repo.work, origin)),
        [pattern("src/new.js")]
    );
    repo.git(&["reset", "-q", "--hard", "HEAD^"]);

    // What is in no commit, whether Git ignores it or not.
    for name in [".env.production", "out/app.js", "not-added.js"] {
        repo.write(name, setting());
        assert_eq!(places(check_folder(&repo.work, origin)), [pattern(name)]);
        fs::remove_file(repo.work.join(name)).unwrap();
    }
    let named = format!("out/{}.txt", key());
    repo.write(&named, "nothing in it\n");
    let expected = "out/(name not shown): the name may be a credential";
    assert_eq!(places(check_folder(&repo.work, origin)), [expected]);
    fs::remove_dir_all(repo.work.join("out")).unwrap();
    check_folder(&repo.work, origin).unwrap();

    // The remote had this file once, and in the folder it is one that no commit has.
    repo.git(&["rm", "-q", "old.js"]);
    repo.commit("gone");
    check_folder(&repo.work, origin).unwrap();
    repo.write("old.js", setting());
    assert_eq!(
        places(check_folder(&repo.work, origin)),
        [pattern("old.js")]
    );
}

#[test]
fn a_link_that_leads_out_of_an_uploaded_folder_was_not_checked() {
    let repo = Repo::new();
    symlink("README.md", repo.work.join("inside")).unwrap();
    symlink("nowhere", repo.work.join("dangling")).unwrap();
    repo.commit("links");
    check_folder(&repo.work, Some("origin")).unwrap();

    let outside = repo.top.path().join("login.txt");
    fs::write(&outside, setting()).unwrap();
    symlink("../login.txt", repo.work.join("login")).unwrap();
    repo.commit("a link");
    let error = check_folder(&repo.work, Some("origin")).unwrap_err();
    assert_eq!(error.code(), "outgoing_not_checked");
    let reason = error.reason();
    assert!(reason.contains("login: not checked"), "{reason}");
    assert!(reason.contains("outside the folder"), "{reason}");
}

#[test]
fn a_link_into_the_repository_itself_was_not_checked() {
    let repo = Repo::new();
    let address = "https://someone:hunter2@host.invalid/x.git";
    repo.git(&["remote", "set-url", "origin", address]);
    fs::create_dir(repo.work.join("public")).unwrap();
    for (name, target) in [
        ("public/settings.txt", "../.git/config"),
        ("public/repository", "../.git"),
        ("again", "public/settings.txt"),
    ] {
        symlink(target, repo.work.join(name)).unwrap();
        repo.commit("a link");
        let error = check_folder(&repo.work, None).unwrap_err();
        assert_eq!(error.code(), "outgoing_not_checked");
        let reason = error.reason();
        assert!(reason.contains(&format!("{name}: not checked")), "{reason}");
        assert!(reason.contains("own files of Git"), "{reason}");
        fs::remove_file(repo.work.join(name)).unwrap_or_default();
        if name == "public/settings.txt" {
            symlink(target, repo.work.join(name)).unwrap();
        }
    }
}
