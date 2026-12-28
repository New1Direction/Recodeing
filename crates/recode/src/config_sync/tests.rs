use super::*;
use recode_core::Coded;
use std::fs;

fn set_git_identity(dir: &Path) {
    run_git_checked(dir, &["config", "user.name", "Recode Config"]).unwrap();
    run_git_checked(dir, &["config", "user.email", "config@local"]).unwrap();
}

/// What a bare repository has. Git uses one only when it is named.
fn refs_in(repository: &Path) -> String {
    run_git_checked(repository, &["--git-dir", ".", "for-each-ref"]).unwrap()
}

#[test]
fn a_login_in_a_command_or_in_what_git_says_is_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let url = "https://someone:not-a-real-one@example.invalid/x";
    run_git_checked(dir.path(), &["init"]).unwrap();
    let alias = format!("!echo no answer from {url} >&2; false");
    run_git_checked(dir.path(), &["config", "alias.fail", &alias]).unwrap();
    let error = run_git_checked(dir.path(), &["fail", url]).unwrap_err();
    let error = error.to_string();
    assert!(error.starts_with("git fail https://"), "{error}");
    assert!(error.contains("no answer from https://"), "{error}");
    assert!(!error.contains("not-a-real-one"), "{error}");
}

#[test]
fn a_key_in_a_commit_made_by_hand_is_not_pushed_after_it_was_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("remote.git");
    fs::create_dir_all(&remote).unwrap();
    run_git_checked(&remote, &["init", "--bare"]).unwrap();
    let tips = || refs_in(&remote);
    let key = format!("sk-ant-api03-{}", "A".repeat(48));
    let commit = |dir: &Path, name: &str, text: Option<&str>| {
        match text {
            Some(text) => fs::write(dir.join(name), text).unwrap(),
            None => fs::remove_file(dir.join(name)).unwrap(),
        }
        run_git_checked(dir, &["add", "-A"]).unwrap();
        run_git_checked(dir, &["commit", "-m", "by hand"]).unwrap();
    };

    // The first push names the remote, and the later ones follow the branch.
    for pushed_before in [false, true] {
        let dir = tmp.path().join(format!("machine-{pushed_before}"));
        init_config_repo(&dir, Some(&remote.display().to_string())).unwrap();
        set_git_identity(&dir);
        run_git_checked(&dir, &["checkout", "-B", "sync"]).unwrap();
        if pushed_before {
            commit(&dir, "settings.json", Some("{}\n"));
            push_config_repo(&dir, None, false).unwrap();
            assert!(tips().contains("refs/heads/sync"));
        }
        let before = tips();
        commit(
            &dir,
            "notes.json",
            Some(&format!("{{\"note\": \"{key}\"}}\n")),
        );
        commit(&dir, "notes.json", None);

        let error = push_config_repo(&dir, None, false).unwrap_err();
        let refused = error.downcast_ref::<outgoing::OutgoingError>().unwrap();
        assert_eq!(refused.code(), "outgoing_credential", "{error}");
        assert!(error.to_string().contains("notes.json"), "{error}");
        assert!(!error.to_string().contains(&key), "{error}");
        assert_eq!(tips(), before);
    }
}

#[test]
fn a_branch_named_like_a_key_is_not_pushed_and_a_pushed_one_is_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("remote.git");
    fs::create_dir_all(&remote).unwrap();
    run_git_checked(&remote, &["init", "--bare"]).unwrap();
    let dir = tmp.path().join("machine");
    init_config_repo(&dir, Some(&remote.display().to_string())).unwrap();
    set_git_identity(&dir);
    fs::write(dir.join("settings.json"), "{}\n").unwrap();
    let key = format!("sk-ant-api03-{}", "A".repeat(48));
    run_git_checked(&dir, &["checkout", "-B", &key]).unwrap();
    let error = push_config_repo(&dir, None, false).unwrap_err();
    assert!(error.is::<outgoing::OutgoingError>(), "{error:#}");
    let told = format!("{error:#}");
    assert!(told.starts_with("Your changes are committed"), "{told}");
    assert!(told.contains("nothing was pushed"), "{told}");
    assert!(!told.contains(&key), "{told}");
    assert_eq!(refs_in(&remote), "");
    // Nothing is new to commit now, so the error is about the push alone.
    let again = push_config_repo(&dir, None, false).unwrap_err();
    assert!(!again.to_string().contains("committed"), "{again}");

    run_git_checked(&dir, &["checkout", "-B", "sync"]).unwrap();
    push_config_repo(&dir, None, false).unwrap();
    let followed = ["rev-parse", "--abbrev-ref", "@{upstream}"];
    assert_eq!(run_git_checked(&dir, &followed).unwrap(), "origin/sync");
}

#[test]
fn config_sync_roundtrips_two_machines_and_blocks_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("remote.git");
    fs::create_dir_all(&remote).unwrap();
    run_git_checked(&remote, &["init", "--bare"]).unwrap();

    let machine_a = tmp.path().join("machine-a");
    let st_init = init_config_repo(&machine_a, Some(&remote.display().to_string())).unwrap();
    assert!(st_init.initialized);
    set_git_identity(&machine_a);
    fs::write(
        machine_a.join("settings.json"),
        "{ \"ui\": { \"theme\": \"omarchy\" } }\n",
    )
    .unwrap();

    let st_push = push_config_repo(&machine_a, Some("initial config"), false).unwrap();
    assert!(st_push.changed_files.is_empty());

    // Machine B initializes and pulls directly without manual fetch/checkout.
    let machine_b = tmp.path().join("machine-b");
    init_config_repo(&machine_b, Some(&remote.display().to_string())).unwrap();
    set_git_identity(&machine_b);
    let branch = st_push.branch.clone().unwrap_or_else(|| "main".to_string());
    let st_pull = pull_config_repo(&machine_b).unwrap();
    assert_eq!(st_pull.branch.as_deref(), Some(branch.as_str()));
    assert!(
        fs::read_to_string(machine_b.join("settings.json"))
            .unwrap()
            .contains("\"omarchy\"")
    );
    // Steady-state subsequent pull succeeds cleanly too.
    let st_pull_again = pull_config_repo(&machine_b).unwrap();
    assert_eq!(st_pull_again.branch.as_deref(), Some(branch.as_str()));

    // Injecting a real-looking secret token must block push completely.
    let leaked = "sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqr1234567890";
    fs::write(
        machine_a.join("notes.json"),
        format!("{{ \"note\": \"{leaked}\" }}\n"),
    )
    .unwrap();
    let err = push_config_repo(&machine_a, None, false).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("notes.json"), "{msg}");
    assert!(
        !msg.contains(leaked),
        "secret must never be echoed in error"
    );

    // Secret-named file in tracked/unignored path also refuses push if tracked/unignored.
    fs::remove_file(machine_a.join("notes.json")).unwrap();
    fs::write(machine_a.join("custom.env"), "FOO=bar\n").unwrap();
    // Force-check forbidden filename scanner directly on `.env` even when gitignored if tracked:
    run_git_checked(&machine_a, &["add", "-f", "custom.env"]).unwrap();
    // `.env` extension -> verify scanner notices `.env` / forbidden names when tracked.
    fs::write(machine_a.join(".env"), "BAR=baz\n").unwrap();
    let _ = run_git(&machine_a, &["add", "-f", ".env"]);
    let err_env = push_config_repo(&machine_a, None, false).unwrap_err();
    assert!(err_env.to_string().contains(".env"), "{err_env}");
}

#[test]
fn a_new_address_has_nothing_of_what_the_old_one_had() {
    let tmp = tempfile::tempdir().unwrap();
    let [old, new] = ["old.git", "new.git"].map(|name| {
        let bare = tmp.path().join(name);
        fs::create_dir_all(&bare).unwrap();
        run_git_checked(&bare, &["init", "--bare"]).unwrap();
        bare.display().to_string()
    });
    let dir = tmp.path().join("machine");
    init_config_repo(&dir, Some(&old)).unwrap();
    set_git_identity(&dir);
    run_git_checked(&dir, &["checkout", "-B", "sync"]).unwrap();
    // The old one has a key in its history, from before Recodeing looked.
    let key = format!("sk-ant-api03-{}", "A".repeat(48));
    for text in [key.as_str(), "nothing"] {
        fs::write(dir.join("notes.json"), text).unwrap();
        run_git_checked(&dir, &["add", "-A"]).unwrap();
        run_git_checked(&dir, &["commit", "-m", "by hand"]).unwrap();
    }
    run_git_checked(&dir, &["push", "-u", "origin", "sync"]).unwrap();
    let default = ["remote", "set-head", "origin", "sync"];
    run_git_checked(&dir, &default).unwrap();
    let known = || run_git_checked(&dir, &["for-each-ref", "refs/remotes"]).unwrap();

    // The same address again changes nothing.
    let status = init_config_repo(&dir, Some(&old)).unwrap();
    assert_eq!(known().lines().count(), 2);
    assert_eq!((status.ahead, status.behind), (Some(0), Some(0)));

    let status = init_config_repo(&dir, Some(&new)).unwrap();
    assert_eq!(status.remote.as_deref(), Some(new.as_str()));
    assert_eq!(known(), "");
    assert_eq!((status.ahead, status.behind), (None, None));

    let error = push_config_repo(&dir, None, false).unwrap_err();
    let refused = error.downcast_ref::<outgoing::OutgoingError>().unwrap();
    assert_eq!(refused.code(), "outgoing_credential", "{error}");
    assert!(error.to_string().contains("notes.json"), "{error}");
    assert!(!error.to_string().contains(&key), "{error}");
    assert_eq!(refs_in(Path::new(&new)), "");
}

#[test]
fn a_new_address_is_the_one_that_is_pushed_to() {
    let tmp = tempfile::tempdir().unwrap();
    let [old, new] = ["old.git", "new.git"].map(|name| {
        let bare = tmp.path().join(name);
        fs::create_dir_all(&bare).unwrap();
        run_git_checked(&bare, &["init", "--bare"]).unwrap();
        bare.display().to_string()
    });
    let has = |bare: &str| refs_in(Path::new(bare));
    // The second one is what an earlier version left: `origin` is the new address, and a push goes to the old.
    for (name, first) in [("one", &old), ("two", &new)] {
        let dir = tmp.path().join(name);
        init_config_repo(&dir, Some(first)).unwrap();
        set_git_identity(&dir);
        run_git_checked(&dir, &["checkout", "-B", name]).unwrap();
        run_git_checked(&dir, &["config", PUSH_ADDRESS, &old]).unwrap();

        let status = init_config_repo(&dir, Some(&new)).unwrap();
        assert_eq!(status.remote.as_deref(), Some(new.as_str()));
        assert_eq!(status.push_remote, None);
        push_config_repo(&dir, None, false).unwrap();

        assert_eq!(has(&old), "", "{name}: nothing went to the old address");
        assert!(has(&new).contains(&format!("refs/heads/{name}")), "{name}");
    }
}

#[test]
fn an_address_for_pushes_alone_is_shown_with_its_login_left_out() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let status = init_config_repo(dir, Some("https://host.invalid/a.git")).unwrap();
    assert_eq!(status.push_remote, None);
    assert!(!status_text(&status).contains("Pushes go to"));

    let other = "https://someone:s3cret@other.invalid/b.git";
    run_git_checked(dir, &["config", PUSH_ADDRESS, other]).unwrap();
    let shown = status_text(&collect_status(dir).unwrap());
    let line = shown.lines().find(|line| line.starts_with("Pushes go to"));
    assert!(line.unwrap().contains("other.invalid/b.git"), "{shown}");
    assert!(!shown.contains("s3cret"), "{shown}");

    let before = push_address(dir);
    init_config_repo(dir, Some("https://host.invalid/a.git")).unwrap();
    let told = moved_text(before.as_deref(), push_address(dir).as_deref()).unwrap();
    assert!(told.contains("other.invalid/b.git before"), "{told}");
    assert!(told.contains("host.invalid/a.git now"), "{told}");
    assert!(!told.contains("s3cret"), "{told}");
    assert_eq!(moved_text(Some("a"), Some("a")), None);
    assert_eq!(moved_text(None, Some("a")), None);
}

#[test]
fn a_first_pull_does_not_move_a_branch_that_is_here_already() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("remote.git");
    fs::create_dir_all(&remote).unwrap();
    run_git_checked(&remote, &["init", "--bare"]).unwrap();
    let address = remote.display().to_string();
    let first = tmp.path().join("first");
    init_config_repo(&first, Some(&address)).unwrap();
    set_git_identity(&first);
    run_git_checked(&first, &["checkout", "-B", "main"]).unwrap();
    push_config_repo(&first, None, false).unwrap();

    let dir = tmp.path().join("second");
    init_config_repo(&dir, Some(&address)).unwrap();
    set_git_identity(&dir);
    run_git_checked(&dir, &["checkout", "-B", "main"]).unwrap();
    fs::write(dir.join("own.json"), "{}\n").unwrap();
    run_git_checked(&dir, &["add", "own.json"]).unwrap();
    run_git_checked(&dir, &["commit", "-m", "only here"]).unwrap();
    let own = run_git_checked(&dir, &["rev-parse", "main"]).unwrap();
    // Another branch is checked out, and has no commit yet.
    run_git_checked(&dir, &["checkout", "--orphan", "empty"]).unwrap();
    let error = pull_config_repo(&dir).unwrap_err().to_string();
    assert!(error.contains("main"), "{error}");
    assert_eq!(run_git_checked(&dir, &["rev-parse", "main"]).unwrap(), own);
    assert!(dir.join(".gitignore").is_file());
}

#[test]
fn a_login_in_an_address_that_is_no_url_is_not_shown() {
    for address in [
        "https://someone:s3cret@host.invalid/x.git",
        "https://someone:s3cret@host.invalid:port/x.git",
        "https://s3cret@[host.invalid/x.git",
    ] {
        let shown = redact_remote(address);
        assert!(!shown.contains("s3cret"), "{shown}");
        assert!(shown.contains("host.invalid"), "{shown}");
    }
}
