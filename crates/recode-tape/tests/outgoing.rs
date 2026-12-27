//! What a `git push` would send is looked at first, as Git has it and not as the folder does.

mod outgoing_repo;

use outgoing_repo::{Repo, found, key, not_checked, passes, pattern, setting};
use recode_tape::outgoing::{
    Checked, Found, MAX_SCANNED_BYTES, OutgoingError, Public, check, check_default, check_new,
};
use std::fs;

#[test]
fn a_key_in_a_new_commit_is_found_and_never_repeated() {
    let repo = Repo::new();
    repo.write("src/a b.js", setting());
    repo.commit("work");
    let lines = found(repo.check());
    assert_eq!(lines, ["src/a b.js: 1 credential pattern(s) detected"]);

    let error = repo.check().unwrap_err().to_string();
    assert!(error.contains("nothing was pushed"), "{error}");
    assert!(error.contains("src/a b.js"), "{error}");
    assert!(error.contains("push with git yourself"), "{error}");
}

#[test]
fn a_key_that_a_later_commit_removes_is_still_sent_and_found() {
    let repo = Repo::new();
    repo.write("config.js", setting());
    repo.commit("add");
    fs::remove_file(repo.work.join("config.js")).unwrap();
    repo.commit("remove");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
    let lines = found(repo.check());
    assert_eq!(lines, ["config.js: 1 credential pattern(s) detected"]);
}

#[test]
fn a_key_in_a_commit_message_is_found() {
    let repo = Repo::new();
    repo.write("a.txt", "a\n");
    repo.commit(&format!("use {}", key()));
    let id = repo.git(&["rev-parse", "--short=12", "HEAD"]);
    let expected = format!("the message of commit {id}: 1 credential pattern(s) detected");
    assert_eq!(found(repo.check()), [expected]);
}

#[test]
fn what_the_remote_has_is_not_reported_again_and_another_remote_does_not_count() {
    let repo = Repo::new();
    repo.write("old.js", setting());
    repo.commit("old");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.write("new.txt", "nothing in it\n");
    repo.commit("new");
    passes(repo.check());

    repo.remote("public");
    let lines = found(check(&repo.work, "HEAD", "public"));
    assert_eq!(lines, ["old.js: 1 credential pattern(s) detected"]);
}

#[test]
fn what_git_would_not_send_is_not_reported() {
    let repo = Repo::new();
    repo.write(".gitignore", "local.env\n");
    repo.write("clean.txt", "nothing in it\n");
    repo.commit("clean");
    repo.write("local.env", format!("API_KEY={}\n", key()));
    repo.write("not-added.js", setting());
    passes(repo.check());
    repo.git(&["push", "-q", "origin", "main"]);
    passes(repo.check());
}

#[test]
fn a_link_and_a_file_that_is_no_text_are_looked_at() {
    let repo = Repo::new();
    let bytes = [b"\xff\xfe\x00\x80 ".as_slice(), key().as_bytes()].concat();
    repo.write("data.bin", bytes);
    #[cfg(unix)]
    std::os::unix::fs::symlink("elsewhere", repo.work.join("link")).unwrap();
    repo.commit("binary");
    let lines = found(repo.check());
    assert_eq!(lines, ["data.bin: 1 credential pattern(s) detected"]);
}

#[test]
fn a_file_too_large_to_scan_was_not_checked() {
    let repo = Repo::new();
    let large = fs::File::create(repo.work.join("large.bin")).unwrap();
    large.set_len(MAX_SCANNED_BYTES + 1).unwrap();
    repo.commit("large");
    let error = not_checked(repo.check());
    assert!(error.contains("large.bin: not checked"), "{error}");
    assert!(error.contains("nothing was pushed"), "{error}");
}

#[test]
fn a_repository_that_git_cannot_read_is_an_error() {
    let repo = Repo::new();
    let empty = tempfile::tempdir().unwrap();
    // No repository is above it, whatever the temporary folder is in.
    fs::write(empty.path().join(".git"), "gitdir: nowhere\n").unwrap();
    not_checked(check(empty.path(), "HEAD", "origin"));
    not_checked(check_default(empty.path()));
    not_checked(check(&empty.path().join("gone"), "HEAD", "origin"));
    not_checked(check(&repo.work, "no-such-branch", "origin"));
    for rev in ["--all", "^HEAD", "HEAD..HEAD", ""] {
        not_checked(check(&repo.work, rev, "origin"));
    }

    // Git lists the file and then has no content for it.
    repo.write("gone.txt", "these bytes are lost\n");
    repo.commit("lost");
    let id = repo.git(&["rev-parse", "HEAD:gone.txt"]);
    let object = repo.work.join(".git/objects").join(&id[..2]).join(&id[2..]);
    fs::remove_file(object).unwrap();
    let error = not_checked(repo.check());
    assert!(error.contains(&id), "{error}");
}

#[test]
fn a_commit_that_stands_in_for_another_does_not_hide_it() {
    let repo = Repo::new();
    repo.write("config.js", setting());
    repo.commit("add");
    let sent = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["checkout", "-q", "-b", "clean", "origin/main"]);
    repo.write("config.js", "clean\n");
    repo.commit("clean");
    repo.git(&["replace", &sent, "clean"]);
    let lines = found(check(&repo.work, "refs/heads/main", "origin"));
    assert_eq!(lines, ["config.js: 1 credential pattern(s) detected"]);
}

#[test]
fn a_long_list_is_shortened_and_a_name_cannot_carry_a_key() {
    let repo = Repo::new();
    for at in 0..40 {
        repo.write(
            &format!("keys/{at:02}.js"),
            format!("{}// {at}\n", setting()),
        );
    }
    repo.write(&format!("a-{}/{}.js", key(), "n".repeat(200)), setting());
    repo.commit("many");
    let lines = found(repo.check());
    assert_eq!(lines.len(), 16);
    // 41 files and the name of the folder.
    assert_eq!(lines[15], "Other files: 27 more");
    assert!(repo.check().unwrap_err().to_string().len() < 5000);
}

#[test]
fn text_that_is_meant_to_be_public_is_left_out_of_its_file_and_nowhere_else() {
    let repo = Repo::new();
    let text = format!("\"token\":\"{}\"", key());
    let text = text.as_str();
    repo.write("sdk.js", format!("start({{{text}}})\n"));
    repo.write("again.js", format!("start({{{text}}}, 2)\n"));
    repo.commit("sdk");
    let of = |file| Public { file, text };
    let without = |public: &[Public]| check_new(&repo.work, "refs/heads/main", "elsewhere", public);
    passes(without(&[of("sdk.js"), of("again.js")]));
    assert_eq!(found(without(&[of("sdk.js")])), [pattern("again.js")]);

    repo.write("lib/sdk.js", format!("again({{{text}}})\n"));
    repo.commit("other");
    let lines = found(without(&[of("sdk.js"), of("again.js")]));
    assert_eq!(lines, [pattern("lib/sdk.js")]);
}

#[test]
fn a_push_that_names_nothing_is_followed_to_its_remote_and_branches() {
    let repo = Repo::new();
    repo.write("old.js", setting());
    repo.commit("old");
    repo.git(&["push", "-q", "origin", "main"]);
    passes(check_default(&repo.work));

    // Another remote gets what `origin` already had.
    repo.remote("fork");
    for name in ["remote.pushDefault", "branch.main.pushRemote"] {
        repo.git(&["config", name, "fork"]);
        assert_eq!(found(check_default(&repo.work)).len(), 1, "{name}");
        repo.git(&["config", "--unset", name]);
    }
    passes(check_default(&repo.work));

    // A branch that is not checked out goes along only if the settings say so.
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.git(&["push", "-q", "origin", "side"]);
    repo.write("side.js", format!("// side\n{}", setting()));
    repo.commit("side");
    repo.git(&["checkout", "-q", "main"]);
    passes(check_default(&repo.work));
    let settings = [
        ("push.default", "matching"),
        ("remote.origin.push", "refs/heads/*:refs/heads/*"),
        ("remote.origin.push", "+side:refs/heads/side"),
        ("remote.origin.push", ":"),
        ("remote.origin.mirror", "true"),
    ];
    for (name, value) in settings {
        repo.git(&["config", name, value]);
        let lines = found(check_default(&repo.work));
        let expected = ["side.js: 1 credential pattern(s) detected"];
        assert_eq!(lines, expected, "{name}={value}");
        repo.git(&["config", "--unset", name]);
    }
    passes(check_default(&repo.work));
}

/// A repository whose old key is at `origin`, with a new commit that has nothing in it.
fn with_an_old_key() -> Repo {
    let repo = Repo::new();
    repo.write("old.js", setting());
    repo.commit("old");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.write("new.txt", "nothing in it\n");
    repo.commit("new");
    passes(repo.check());
    repo
}

/// Why every commit was looked at, for a push that the old key stops.
fn stopped_by_the_old_key(result: Result<Checked, OutgoingError>) -> String {
    let error = result.unwrap_err();
    let message = error.to_string();
    let OutgoingError::Credential { places, whole } = error else {
        panic!("{message}");
    };
    assert_eq!(places, [pattern("old.js")]);
    let whole = whole.expect("a reason to look at old commits");
    assert!(message.contains(&whole), "{message}");
    assert!(whole.starts_with("Every commit was looked at"), "{whole}");
    whole
}

#[test]
fn another_repository_behind_the_push_address_has_the_whole_history_looked_at() {
    let repo = with_an_old_key();
    repo.git(&["init", "-q", "--bare", "../public.git"]);
    let origin = repo.git(&["remote", "get-url", "origin"]);
    let public = origin.replace("origin.git", "public.git");
    let rewritten = format!("url.{public}.pushInsteadOf");
    for (name, value) in [
        ("remote.origin.pushurl", public.as_str()),
        (rewritten.as_str(), origin.as_str()),
    ] {
        repo.git(&["config", name, value]);
        for result in [repo.check(), check_default(&repo.work)] {
            let why = stopped_by_the_old_key(result);
            assert!(why.contains("`origin`"), "{why}");
            assert!(why.contains("has none of the commits"), "{why}");
        }
        repo.git(&["config", "--unset", name]);
        passes(repo.check());
    }

    // The first of two addresses has it all, and the second one has not.
    repo.git(&["config", "remote.origin.pushurl", &origin]);
    passes(repo.check());
    repo.git(&["config", "--add", "remote.origin.pushurl", &public]);
    stopped_by_the_old_key(repo.check());
    repo.git(&["push", "-q", &public, "main"]);
    passes(repo.check());
}

#[test]
fn a_second_address_of_the_same_repository_does_not_bring_old_commits_back() {
    let repo = with_an_old_key();
    let origin = repo.git(&["remote", "get-url", "origin"]);
    let same = format!("file://{origin}");
    let rewritten = format!("url.{same}.pushInsteadOf");
    let both_pass = |name: &str| {
        for result in [repo.check(), check_default(&repo.work)] {
            assert!(result.is_ok(), "{name}: {result:?}");
        }
    };
    for (name, value) in [
        ("remote.origin.pushurl", same.as_str()),
        (rewritten.as_str(), origin.as_str()),
        // An address in place of a name, as `gh pr checkout` sets it.
        ("branch.main.pushRemote", same.as_str()),
    ] {
        repo.git(&["config", name, value]);
        both_pass(name);
        repo.git(&["config", "--unset", name]);
    }
    // A remote that was never fetched from.
    repo.git(&["remote", "add", "again", &same]);
    passes(check(&repo.work, "HEAD", "again"));

    // A new key is found all the same, and the old one is not named beside it.
    repo.git(&["config", "remote.origin.pushurl", &same]);
    repo.write("new.js", format!("// new\n{}", setting()));
    repo.commit("a key");
    let error = repo.check().unwrap_err();
    assert!(!error.to_string().contains("Every commit"), "{error}");
    assert_eq!(found(Err(error)), [pattern("new.js")]);
}

#[test]
fn an_address_is_never_an_option_or_a_reason_to_run_another_program() {
    let repo = with_an_old_key();
    repo.remote("fork");
    let ran = repo.top.path().join("ran");
    let shown = ran.to_str().unwrap();
    let asked = |address: &str| {
        repo.git(&["config", "remote.origin.pushurl", address]);
        let why = stopped_by_the_old_key(repo.check());
        assert!(!ran.exists(), "{address} ran something");
        assert!(why.contains("could not be asked"), "{address}: {why}");
        why
    };
    asked(&format!("--upload-pack=touch {shown}"));
    asked("-x");
    asked("../no-such-repository");
    // Git does not start this helper by itself, neither for a push.
    let helper = format!("ext::touch {shown}");
    asked(&helper);
    // Now it would, but a push to this remote starts one of another name.
    repo.git(&["config", "protocol.ext.allow", "always"]);
    repo.git(&["config", "remote.origin.vcs", "none"]);
    assert!(asked(&helper).contains("helper of its own"));
    repo.git(&["config", "--unset", "remote.origin.vcs"]);

    // To a push this is a folder, and to `git ls-remote` it is the remote.
    repo.git(&["push", "-q", "fork", "main"]);
    assert!(asked("fork").contains("another address"));
}

#[test]
fn a_tag_called_like_the_branch_does_not_hide_where_it_goes() {
    let repo = Repo::new();
    repo.write("old.js", setting());
    repo.commit("old");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.remote("fork");
    repo.git(&["config", "branch.main.pushRemote", "fork"]);
    repo.git(&["tag", "main", "HEAD~1"]);
    assert_eq!(found(check_default(&repo.work)), [pattern("old.js")]);
}

#[test]
fn the_name_of_a_file_a_folder_or_a_branch_is_looked_at_and_not_shown() {
    let repo = Repo::new();
    let hidden = "(name not shown)";
    repo.write(&format!("notes/{}.txt", key()), "nothing in it\n");
    repo.write(&format!("{}/deep/a.txt", key()), "nothing in it\n");
    repo.commit("names");
    let named = |place: &str| format!("{place}: the name may be a credential");
    let expected = [named(hidden), named(&format!("notes/{hidden}"))];
    assert_eq!(found(repo.check()), expected);

    // Once they are there, a new file beside them is no reason to stop.
    repo.git(&["push", "-q", "origin", "main"]);
    repo.write("notes/b.txt", "nothing in it\n");
    repo.write(&format!("{}/deep/b.txt", key()), "nothing in it\n");
    repo.commit("beside them");
    passes(repo.check());

    let branch = format!("fix-{}", key());
    repo.git(&["branch", &branch]);
    let result = check(&repo.work, &format!("refs/heads/{branch}"), "origin");
    assert_eq!(found(result), [pattern("the name of the branch")]);
}

#[test]
fn only_what_the_remote_does_not_have_in_a_file_counts() {
    let repo = Repo::new();
    let old = format!("{}DB_PASSWORD=hunter2\n", setting());
    repo.write("a b/old.js", &old);
    repo.write("same.js", &old);
    repo.commit("old");
    repo.git(&["push", "-q", "origin", "main"]);

    repo.write("a b/old.js", format!("// a new first line\n{old}"));
    repo.write("same.js", format!("{old}// a new last line\n"));
    repo.commit("edit");
    passes(repo.check());

    // The remote's last version has none, and an earlier one is there all the same.
    repo.write("a b/old.js", "clean\n");
    repo.commit("clean");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.write("a b/old.js", format!("{old}// back\n"));
    repo.commit("back");
    passes(repo.check());

    repo.write("a b/old.js", format!("{old}API_TOKEN=hunter3\n"));
    repo.commit("another");
    assert_eq!(found(repo.check()), [pattern("a b/old.js")]);
    repo.write("a b/old.js", old.replace("AAAA'", "AAAB'"));
    repo.commit("changed");
    let expected = "a b/old.js: 2 credential pattern(s) detected";
    assert_eq!(found(repo.check()), [expected]);

    // Another remote has none of it.
    repo.git(&["reset", "-q", "--hard", "origin/main"]);
    repo.remote("public");
    let result = check(&repo.work, "HEAD", "public");
    let expected = ["a b/old.js", "same.js"];
    let expected = expected.map(|name| format!("{name}: 2 credential pattern(s) detected"));
    assert_eq!(found(result), expected);
}

#[test]
fn files_that_are_not_committed_are_compared_with_the_remote_too() {
    let repo = Repo::new();
    repo.write("old.js", setting());
    repo.commit("old");
    repo.git(&["push", "-q", "origin", "main"]);
    let compared = |file: &str, text: &str| {
        let mut found = Found::default();
        found.look_at(file, text);
        found.leave_out_sent(&repo.work, "origin").unwrap();
        found.lines()
    };
    let nothing: [String; 0] = [];
    assert_eq!(
        compared("old.js", &format!("// more\n{}", setting())),
        nothing
    );
    assert_eq!(compared("new.js", &setting()), [pattern("new.js")]);
    let another = format!("{}API_TOKEN=hunter2\n", setting());
    assert_eq!(compared("old.js", &another), [pattern("old.js")]);
}

/// A project can be a folder of a repository. Git reads the name of a file as beginning there.
#[test]
fn what_the_remote_has_is_known_from_a_folder_of_the_repository_too() {
    let repo = Repo::new();
    let folder = repo.work.join("app/deep");
    let named = format!("app/deep/{}.txt", key());
    repo.write("app/deep/old.js", setting());
    repo.write(&named, "one\n");
    repo.commit("old");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.write("app/deep/old.js", format!("// more\n{}", setting()));
    repo.write(&named, "two\n");
    repo.commit("another line");
    let checked = check(&folder, "HEAD", "origin");
    assert!(checked.is_ok(), "{:?}", checked.err());

    let compared = |file: &str| {
        let mut found = Found::default();
        found.look_at(file, &setting());
        found.leave_out_sent(&folder, "origin").unwrap();
        found.lines()
    };
    let nothing: [String; 0] = [];
    assert_eq!(compared("old.js"), nothing);
    // Not the one with the same name at the top of the repository.
    repo.write("top.js", setting());
    repo.commit("top");
    repo.git(&["push", "-q", "origin", "main"]);
    assert_eq!(compared("top.js"), [pattern("top.js")]);

    repo.write("app/deep/new.js", format!("// new\n{}", setting()));
    repo.commit("new");
    let error = check(&folder, "HEAD", "origin").unwrap_err();
    let message = error.to_string();
    assert!(message.contains("app/deep/new.js"), "{message}");
    assert!(!message.contains("old.js"), "{message}");
}

#[test]
fn the_branches_of_a_remote_called_like_a_folder_of_another_do_not_count() {
    let repo = Repo::new();
    repo.write("old.js", setting());
    repo.commit("old");
    repo.git(&["push", "-q", "origin", "HEAD^:refs/heads/main"]);
    repo.check().unwrap_err();

    // Its branches are at `refs/remotes/origin/fork/*`.
    let bare = repo.top.path().join("fork.git");
    repo.git(&["init", "-q", "--bare", bare.to_str().unwrap()]);
    let branches = "refs/heads/*:refs/remotes/origin/fork/*";
    for name in ["origin/fork", "elsewhere"] {
        let settings = [("url", bare.to_str().unwrap()), ("fetch", branches)];
        for (variable, value) in settings {
            repo.git(&["config", &format!("remote.{name}.{variable}"), value]);
        }
        repo.git(&["push", "-q", name, "main"]);
        assert!(
            !repo
                .git(&["branch", "-r", "--list", "origin/fork/main"])
                .is_empty()
        );
        assert_eq!(found(repo.check()), [pattern("old.js")], "{name}");
        repo.git(&["config", "--remove-section", &format!("remote.{name}")]);
    }
}
