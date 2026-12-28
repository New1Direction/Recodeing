//! What is pushed is what was looked at, and it gets where a plain `git push` would put it.
#![cfg(unix)]

mod held_names;
mod outgoing_repo;

use outgoing_repo::{Repo, found, git, key, passes, pattern, setting};
use recode_core::Coded;
use recode_tape::outgoing::{Checked, Found, OutgoingError, check, check_as, check_default};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn run(mut command: Command) {
    let output = command.output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{command:?}: {error}");
}

/// The branches and tags of the repository at `folder`, each with its ID.
fn refs(folder: &Path) -> String {
    git(
        folder,
        &["for-each-ref", "--format=%(objectname) %(refname)"],
    )
}

fn there(repo: &Repo, name: &str) -> String {
    let bare = repo.top.path().join("origin.git");
    git(&bare, &["rev-parse", "--verify", name])
}

#[test]
fn a_commit_made_since_the_check_is_not_pushed() {
    let repo = Repo::new();
    let looks: [&dyn Fn() -> Result<Checked, OutgoingError>; 4] = [
        &|| check(&repo.work, "HEAD", "origin"),
        &|| check(&repo.work, "refs/heads/main", "origin"),
        &|| check_as(&repo.work, "refs/heads/main", "main", "origin"),
        &|| check_default(&repo.work),
    ];
    for (at, look) in looks.into_iter().enumerate() {
        repo.write("work.txt", format!("{at}\n"));
        repo.commit("work");
        let looked_at = repo.git(&["rev-parse", "HEAD"]);
        let checked = look().unwrap();
        assert_eq!(checked.id(), looked_at);

        repo.write("late.js", setting());
        repo.commit("late");
        run(checked.push());
        assert_eq!(there(&repo, "refs/heads/main"), looked_at, "{at}");
        repo.git(&["reset", "-q", "--hard", &looked_at]);
    }
}

#[test]
fn the_name_of_the_branch_that_is_checked_out_is_looked_at() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "-b", &format!("fix-{}", key())]);
    repo.git(&["config", "push.default", "current"]);
    let named = [pattern("the name of the branch")];
    assert_eq!(found(repo.check()), named);
    assert_eq!(found(check_default(&repo.work)), named);
    // The name that a commit gets there counts, and not the one it has here.
    let there = format!("fix-{}", key());
    assert_eq!(found(check_as(&repo.work, "HEAD", &there, "origin")), named);
    passes(check_as(&repo.work, "HEAD", "fix", "origin"));
}

#[test]
fn the_push_does_what_git_does_for_a_branch_by_its_name() {
    let repo = Repo::new();
    let hook = repo.work.join(".git/hooks/pre-push");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\ncat > .git/hook-read\ntest ! -e .git/stop\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    repo.git(&["config", "branch.autoSetupRebase", "always"]);
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("side.txt", "side\n");
    repo.commit("side");
    let id = repo.git(&["rev-parse", "HEAD"]);
    let settings = || {
        let of_side = r"^branch\.side\.";
        let listed = Command::new("git")
            .current_dir(&repo.work)
            .args(["config", "--get-regexp", of_side])
            .output();
        String::from_utf8(listed.unwrap().stdout).unwrap()
    };
    let before = settings();

    fs::write(repo.work.join(".git/stop"), "").unwrap();
    let checked = repo.check().unwrap();
    assert!(!checked.push().output().unwrap().status.success());
    fs::remove_file(repo.work.join(".git/stop")).unwrap();

    run(checked.push());
    checked.pushed().unwrap();
    let read = fs::read_to_string(repo.work.join(".git/hook-read")).unwrap();
    assert!(read.contains(&format!("{id} refs/heads/side ")), "{read}");
    // `gh` finds the pull request's branch with this.
    assert_eq!(repo.git(&["rev-parse", "origin/side"]), id);
    assert_eq!(settings(), before, "nobody asked for it");

    checked.following().pushed().unwrap();
    assert_eq!(
        repo.git(&["rev-parse", "--symbolic-full-name", "@{u}"]),
        "refs/remotes/origin/side"
    );
    let ours = settings();
    repo.git(&["branch", "--unset-upstream"]);
    repo.git(&["config", "--unset-all", "branch.side.rebase"]);
    repo.git(&["push", "-q", "-u", "origin", "side"]);
    let sorted = |text: &str| -> BTreeSet<String> { text.lines().map(str::to_owned).collect() };
    assert_eq!(sorted(&ours), sorted(&settings()));
}

/// Git's own files of the repository in `folder` that a push changes, without the reflogs.
fn state(folder: &Path) -> (String, String, String) {
    let settings = git(&folder.join("work"), &["config", "--local", "--list"]);
    let mut settings: Vec<_> = settings.lines().collect();
    settings.sort_unstable();
    (
        refs(&folder.join("origin.git")),
        refs(&folder.join("work")),
        settings.join("\n"),
    )
}

fn copied(folder: &Path) -> tempfile::TempDir {
    let to = tempfile::tempdir().unwrap();
    for name in ["work", "origin.git"] {
        let mut copy = Command::new("cp");
        copy.arg("-R").arg(folder.join(name)).arg(to.path());
        run(copy);
    }
    to
}

#[test]
fn a_push_that_names_nothing_ends_as_git_would_have_ended_it() {
    let repo = Repo::new();
    repo.git(&["config", "remote.origin.url", "../origin.git"]);
    repo.git(&["tag", "-a", "v1", "-m", "one"]);
    for branch in ["side", "gone", "new"] {
        repo.git(&["checkout", "-q", "-b", branch, "main"]);
        if branch != "new" {
            repo.git(&["push", "-q", "origin", branch]);
        }
        repo.write(&format!("{branch}.txt"), "more\n");
        repo.commit(branch);
    }
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["branch", "-q", "-D", "gone"]);
    repo.write("main.txt", "more\n");
    repo.commit("main");

    let old_file = "URL: ../origin.git\nPush: refs/heads/side:refs/heads/moved\n";
    // The branch that is checked out, and what is set.
    let cases: &[(&str, &[(&str, &str)])] = &[
        ("main", &[]),
        ("main", &[("push.default", "current")]),
        ("main", &[("push.default", "upstream")]),
        ("side", &[]),
        ("side", &[("push.default", "current")]),
        ("side", &[("push.default", "nothing")]),
        ("side", &[("push.default", "upstream")]),
        ("side", &[("push.autoSetupRemote", "true")]),
        (
            "new",
            &[
                ("push.autoSetupRemote", "true"),
                ("push.default", "upstream"),
            ],
        ),
        (
            "new",
            &[
                ("push.autoSetupRemote", "true"),
                ("push.default", "nothing"),
            ],
        ),
        (
            "new",
            &[
                ("branch.new.remote", "origin"),
                ("branch.new.merge", "refs/heads/other"),
            ],
        ),
        (
            "new",
            &[
                ("branch.new.remote", "origin"),
                ("branch.new.merge", "refs/heads/other"),
                ("push.default", "upstream"),
            ],
        ),
        ("new", &[("branch.new.pushRemote", "../origin.git")]),
        (
            "side",
            &[
                ("remote.pushDefault", "../origin.git"),
                ("push.default", "upstream"),
            ],
        ),
        ("side", &[("push.default", "matching")]),
        ("side", &[("remote.origin.push", ":")]),
        (
            "side",
            &[("remote.origin.push", "refs/heads/*:refs/heads/mine/*")],
        ),
        ("side", &[("remote.origin.push", "+new:refs/heads/side")]),
        ("side", &[("remote.origin.push", ":refs/heads/gone")]),
        ("side", &[("remote.origin.push", "refs/tags/*:refs/tags/*")]),
        ("side", &[("remote.origin.push", "HEAD")]),
        ("side", &[("remote.origin.mirror", "true")]),
        ("HEAD~0", &[]),
        ("HEAD~0", &[("remote.origin.push", "side")]),
        ("main", &[(".git/remotes/origin", old_file)]),
    ];
    for (branch, settings) in cases {
        repo.git(&["checkout", "-q", branch]);
        let [by_git, by_us] = [(); 2].map(|()| copied(repo.top.path()));
        for folder in [&by_git, &by_us] {
            let work = folder.path().join("work");
            for (name, value) in *settings {
                if name.starts_with(".git/") {
                    git(&work, &["config", "--unset-all", "remote.origin.url"]);
                    fs::create_dir_all(work.join(name).parent().unwrap()).unwrap();
                    fs::write(work.join(name), value).unwrap();
                } else {
                    git(&work, &["config", name, value]);
                }
            }
        }
        let mut plain = Command::new("git");
        plain.arg("push").current_dir(by_git.path().join("work"));
        let went_well = plain.output().unwrap().status.success();
        let work = by_us.path().join("work");
        let same = match check_default(&work) {
            Ok(checked) => {
                let pushed = checked.push().output().unwrap().status.success();
                if pushed {
                    checked.pushed().unwrap();
                }
                pushed == went_well
            }
            Err(error) => {
                assert_eq!(error.code(), "outgoing_no_branch", "{error}");
                !went_well
            }
        };
        assert!(
            same,
            "{branch} {settings:?}: git push went well: {went_well}"
        );
        assert_eq!(
            state(by_us.path()),
            state(by_git.path()),
            "{branch} {settings:?}"
        );
    }
}

#[test]
fn a_settings_file_of_old_counts_where_a_link_leads_to_the_repository() {
    let repo = Repo::new();
    repo.git(&["branch", "side"]);
    repo.git(&["config", "--unset-all", "remote.origin.url"]);
    let old_file = "URL: ../origin.git\nPush: refs/heads/side:refs/heads/moved\n";
    repo.write(".git/remotes/origin", old_file);
    held_names::keep_repository_at(&repo.work, &repo.top.path().join("kept"));

    for name in held_names::names_of(&repo.work.canonicalize().unwrap()) {
        let push = check_default(&name).unwrap().push();
        let sent = push.get_args().last().unwrap().to_string_lossy();
        assert!(sent.ends_with(":refs/heads/moved"), "{name:?}: {push:?}");
    }
}

#[test]
fn a_look_runs_nothing_that_the_project_names() {
    for is_known in [true, false] {
        let repo = Repo::new();
        repo.write("old.js", setting());
        repo.commit("old");
        repo.git(&["push", "-q", "origin", "main"]);
        let ran = repo.top.path().join("ran");
        let program = format!("touch {};", ran.display());
        repo.git(&["config", "core.sshCommand", &program]);
        repo.git(&["config", "ssh.variant", "simple"]);
        // Another address to push to, or one that was never fetched from.
        if is_known {
            repo.git(&["config", "remote.origin.pushurl", "ssh://host.invalid/x"]);
        } else {
            repo.git(&["config", "remote.origin.url", "ssh://host.invalid/x"]);
            repo.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
        }
        let mut look = Found::default();
        look.look_at("old.js", &setting());
        look.leave_out_sent(&repo.work, "origin").unwrap();
        assert!(!ran.exists(), "it ran");
        assert_eq!(look.lines().is_empty(), is_known);

        // A push asks, with the program that it will use.
        assert!(repo.check().is_err());
        assert!(ran.exists(), "nobody was asked");
    }
}

/// A clone of `repo` without what `filter` leaves out, and how many packs it has.
fn partial(repo: &Repo, filter: &str) -> std::path::PathBuf {
    let bare = repo.top.path().join("origin.git");
    for setting in ["uploadpack.allowFilter", "uploadpack.allowAnySHA1InWant"] {
        git(&bare, &["config", setting, "true"]);
    }
    let address = format!("file://{}", bare.display());
    let clone = repo.top.path().join("partial");
    let to = clone.to_str().unwrap();
    git(
        repo.top.path(),
        &["clone", "-q", "-b", "main", filter, &address, to],
    );
    for (name, value) in [("user.name", "t"), ("user.email", "t@example.invalid")] {
        git(&clone, &["config", name, value]);
    }
    clone
}

#[test]
fn earlier_versions_that_only_the_remote_has_are_not_fetched() {
    let repo = Repo::new();
    for at in 0..12 {
        repo.write("config.js", format!("// {at}\n"));
        repo.commit("version");
    }
    repo.write("now.js", setting());
    repo.commit("now");
    repo.git(&["push", "-q", "origin", "main"]);
    for filter in ["--filter=blob:none", "--filter=tree:0"] {
        let clone = partial(&repo, filter);
        let packs = || {
            fs::read_dir(clone.join(".git/objects/pack"))
                .unwrap()
                .count()
        };
        // The version that is checked out is here.
        fs::write(clone.join("now.js"), format!("// more\n{}", setting())).unwrap();
        git(&clone, &["commit", "-q", "-am", "more"]);
        if filter == "--filter=blob:none" {
            passes(check(&clone, "HEAD", "origin"));
        }

        let new = format!("DB_PASSWORD=hunter2 // {}\n", key().len());
        fs::write(clone.join("config.js"), new).unwrap();
        git(&clone, &["commit", "-q", "-am", "a key"]);
        let before = packs();
        let error = check(&clone, "HEAD", "origin").unwrap_err();
        assert_eq!(packs(), before, "{filter} fetched something");
        let message = error.to_string();
        assert!(message.contains("config.js"), "{message}");
        assert!(message.contains("a partial clone"), "{message}");
        assert!(message.contains("--refetch"), "{message}");
        fs::remove_dir_all(&clone).unwrap();
    }
}

#[test]
fn a_text_that_only_a_merged_branch_had_is_not_new() {
    let repo = Repo::new();
    repo.write("a.js", "one\n");
    repo.commit("a");
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("a.js", setting());
    repo.commit("side");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("b.txt", "b\n");
    repo.commit("b");
    repo.git(&["merge", "-q", "-s", "ours", "-m", "merge", "side"]);
    repo.git(&["push", "-q", "origin", "main"]);
    repo.write("a.js", format!("one\n{}", setting()));
    repo.commit("again");
    passes(repo.check());
}

#[test]
fn a_text_that_the_remote_has_in_one_file_is_new_in_another() {
    let repo = Repo::new();
    repo.write("server.js", setting());
    repo.commit("server");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.write("server.js", format!("// more\n{}", setting()));
    repo.write("page.js", format!("// a copy\n{}", setting()));
    repo.commit("both");
    assert_eq!(found(repo.check()), [pattern("page.js")]);
}

#[test]
fn a_key_in_utf_16_is_found_and_known_again() {
    let repo = Repo::new();
    let wide = |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    repo.write("settings.reg", wide(&setting()));
    repo.commit("wide");
    assert_eq!(found(repo.check()), [pattern("settings.reg")]);
    repo.git(&["push", "-q", "origin", "main"]);
    repo.write("settings.reg", wide(&format!("; more\r\n{}", setting())));
    repo.commit("more");
    passes(repo.check());
}

#[test]
fn a_login_in_an_address_is_not_repeated() {
    let repo = Repo::new();
    repo.write("k.js", setting());
    repo.commit("k");
    let token = ["glpat", "ABCDEFGHIJKLMNOPQRST"].join("-");
    for login in [
        token.clone(),
        format!("oauth2:{token}"),
        format!("{token}:"),
    ] {
        let address = format!("https://{login}@127.0.0.1:1/x.git");
        repo.git(&["config", "branch.main.pushRemote", &address]);
        let message = check_default(&repo.work).unwrap_err().to_string();
        assert!(message.contains("https://127.0.0.1:1/x.git"), "{message}");
        assert!(!message.contains(&token), "{message}");
    }
}
