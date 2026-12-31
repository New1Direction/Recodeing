//! Which paths are guarded, by category, by the settings, and in a project that holds the home folder.

use super::*;

fn dirs() -> GuardDirs {
    GuardDirs {
        home: vec![PathBuf::from("/home/ada")],
        roots: vec![PathBuf::from("/w/app")],
        config: vec![PathBuf::from("/home/ada/.config/recode")],
        data: vec![PathBuf::from("/home/ada/.local/share/recode")],
    }
}

fn set(settings: &GateSettings) -> GuardedSet {
    GuardedSet::new(settings, &dirs(), false).unwrap()
}

#[test]
fn a_project_inside_the_data_folder_may_change_its_own_files_and_nothing_else_there() {
    // A bot's or a swarm's working copy lives in Recodeing's data folder.
    let worktree = "/home/ada/.local/share/recode/bots/b1/tasks/t1/worktree";
    let inside = GuardDirs {
        roots: vec![PathBuf::from(worktree)],
        ..dirs()
    };
    let plain = GuardedSet::new(&GateSettings::default(), &inside, false).unwrap();
    let in_copy = at(&format!("{worktree}/src/main.rs"));
    assert!(plain.check(&in_copy).is_some(), "helpers keep refusing it");
    let guarded = plain
        .letting_project_copies_change_their_files(&inside, false)
        .unwrap();
    assert!(guarded.check(&in_copy).is_none());
    assert!(guarded.check(&at(worktree)).is_none());
    // The rest of the data folder, and the working copy's own settings, stay guarded.
    for path in [
        "/home/ada/.local/share/recode/secrets.json".to_string(),
        "/home/ada/.local/share/recode/bots/b1/bot.json".to_string(),
        "/home/ada/.local/share/recode/bots/b1/tasks/t1/worktree-other/x".to_string(),
        format!("{worktree}/.recode/settings.json"),
        format!("{worktree}/.env"),
    ] {
        assert!(guarded.check(&at(&path)).is_some(), "{path}");
    }
    // Only Recodeing's own working copies are lifted: a project started anywhere else in
    // those folders, such as among the pedals (programs that run) or the sign-in tokens,
    // stays guarded.
    for (root, inside) in [
        (
            "/home/ada/.config/recode/pedals/p",
            "/home/ada/.config/recode/pedals/p/run.sh",
        ),
        (
            "/home/ada/.local/share/recode/mcp-logins",
            "/home/ada/.local/share/recode/mcp-logins/s.json",
        ),
        (
            "/home/ada/.local/share/recode/pressings",
            "/home/ada/.local/share/recode/pressings/x",
        ),
        (
            "/home/ada/.local/share/recode/bots",
            "/home/ada/.local/share/recode/bots/b1/bot.json",
        ),
    ] {
        let elsewhere = GuardDirs {
            roots: vec![PathBuf::from(root)],
            ..dirs()
        };
        let guarded = GuardedSet::new(&GateSettings::default(), &elsewhere, false)
            .unwrap()
            .letting_project_copies_change_their_files(&elsewhere, false)
            .unwrap();
        assert!(guarded.check(&at(inside)).is_some(), "{inside}");
    }
    let swarm_copy = "/home/ada/.local/share/recode/swarms/s1/wt-builder";
    let in_swarm = GuardDirs {
        roots: vec![PathBuf::from(swarm_copy)],
        ..dirs()
    };
    let guarded = GuardedSet::new(&GateSettings::default(), &in_swarm, false)
        .unwrap()
        .letting_project_copies_change_their_files(&in_swarm, false)
        .unwrap();
    assert!(
        guarded
            .check(&at(&format!("{swarm_copy}/lib.rs")))
            .is_none()
    );

    // The folder of a branch of a chat holds other things beside its copy of the project.
    let group = "/home/ada/.local/share/recode/branches/bg_1";
    let copy = format!("{group}/2/app");
    let in_branch = GuardDirs {
        roots: vec![PathBuf::from(&copy)],
        ..dirs()
    };
    let guarded = GuardedSet::new(&GateSettings::default(), &in_branch, false)
        .unwrap()
        .letting_project_copies_change_their_files(&in_branch, false)
        .unwrap();
    for path in ["", "/lib.rs", "/start/app/lib.rs", "/.git/index"] {
        let path = format!("{copy}{path}");
        assert!(guarded.check(&at(&path)).is_none(), "{path}");
    }
    for path in [
        format!("{group}/group.json"),
        format!("{group}/lock"),
        format!("{group}/start/app/lib.rs"),
        format!("{group}/1/app/lib.rs"),
        format!("{group}/2/app2/lib.rs"),
        format!("{group}/2/other"),
        "/home/ada/.local/share/recode/branches/bg_2/2/app/lib.rs".to_string(),
        "/home/ada/.local/share/recode/recode.db".to_string(),
        "/home/ada/.local/share/recode/checkpoints/x.git/HEAD".to_string(),
        format!("{copy}/.env"),
        format!("{copy}/.recode/settings.json"),
    ] {
        assert!(guarded.check(&at(&path)).is_some(), "{path}");
    }

    // A project that holds the data folder does not lift its guard.
    let around = GuardDirs {
        roots: vec![PathBuf::from("/home/ada")],
        ..dirs()
    };
    let guarded = GuardedSet::new(&GateSettings::default(), &around, false)
        .unwrap()
        .letting_project_copies_change_their_files(&around, false)
        .unwrap();
    let secrets = at("/home/ada/.local/share/recode/secrets.json");
    assert!(guarded.check(&secrets).is_some());
}

fn at(path: &str) -> NormalPath {
    NormalPath {
        lexical: PathBuf::from(path),
        resolved: PathBuf::from(path),
    }
}

#[test]
fn every_built_in_category_guards_its_files() {
    let guarded = set(&GateSettings::default());
    let cases: &[(&str, Option<&str>)] = &[
        // env_files
        ("/w/app/.env", Some("env_files")),
        ("/w/app/.env.local", Some("env_files")),
        ("/w/app/services/api/.env.production", Some("env_files")),
        ("/w/app/.envrc", Some("env_files")),
        ("/w/app/.env.example", None),
        ("/w/app/.env.sample", None),
        ("/w/app/.env.template", None),
        ("/w/app/.env.dist", None),
        ("/w/app/src/env.rs", None),
        ("/w/app/.environment", None),
        ("/w/app/dotenv/.envoy.yaml", None),
        // private_keys
        ("/w/app/certs/server.pem", Some("private_keys")),
        ("/w/app/certs/server.key", Some("private_keys")),
        ("/w/app/deploy/cert.crt", Some("private_keys")),
        ("/w/app/android/release.keystore", Some("private_keys")),
        ("/w/app/store.p12", Some("private_keys")),
        ("/w/app/keys/id_ed25519", Some("private_keys")),
        ("/w/app/keys/id_rsa", Some("private_keys")),
        ("/w/app/keys/id_rsa.pub", None),
        ("/w/app/src/key.rs", None),
        ("/w/app/src/keys.json", None),
        // ssh
        ("/home/ada/.ssh/authorized_keys", Some("ssh")),
        ("/home/ada/.ssh/config", Some("ssh")),
        ("/home/ada/.ssh", Some("ssh")),
        ("/srv/backup/.ssh/known_hosts", Some("ssh")),
        // gnupg
        ("/home/ada/.gnupg/trustdb.gpg", Some("gnupg")),
        // cloud_credentials
        ("/home/ada/.aws/credentials", Some("cloud_credentials")),
        ("/home/ada/.aws/config", Some("cloud_credentials")),
        ("/home/ada/.kube/config", Some("cloud_credentials")),
        (
            "/home/ada/.config/gcloud/credentials.db",
            Some("cloud_credentials"),
        ),
        ("/home/ada/.docker/config.json", Some("cloud_credentials")),
        ("/w/app/.aws/notes.md", None),
        // git_hosting
        ("/home/ada/.config/gh/hosts.yml", Some("git_hosting")),
        ("/home/ada/.gitconfig", Some("git_hosting")),
        ("/home/ada/.git-credentials", Some("git_hosting")),
        // net_credentials
        ("/home/ada/.netrc", Some("net_credentials")),
        ("/home/ada/.npmrc", Some("net_credentials")),
        ("/home/ada/.pypirc", Some("net_credentials")),
        ("/home/ada/.cargo/credentials.toml", Some("net_credentials")),
        ("/w/app/.netrc", Some("net_credentials")),
        ("/w/app/.npmrc", None),
        // git_internals
        ("/w/app/.git/config", Some("git_internals")),
        ("/w/app/.git/hooks/pre-commit", Some("git_internals")),
        ("/w/app/.git/modules/lib/config", Some("git_internals")),
        (
            "/w/app/.git/modules/lib/hooks/post-checkout",
            Some("git_internals"),
        ),
        ("/w/app/.git/HEAD", None),
        ("/w/app/.gitignore", None),
        ("/w/app/.github/workflows/ci.yml", None),
        // product_settings
        (
            "/home/ada/.config/recode/settings.json",
            Some("product_settings"),
        ),
        (
            "/home/ada/.config/recode/pedals/audit/run",
            Some("product_settings"),
        ),
        (
            "/home/ada/.config/recode/rack/tool",
            Some("product_settings"),
        ),
        (
            "/home/ada/.local/share/recode/secrets.json",
            Some("product_settings"),
        ),
        (
            "/home/ada/.local/share/recode/takes/tk_1/tape.jsonl",
            Some("product_settings"),
        ),
        ("/w/app/.recode/settings.json", Some("product_settings")),
        ("/home/ada/.config/recode/riffs/x/SKILL.md", None),
        ("/w/app/.recode/presets/review.md", None),
        // shell_startup
        ("/home/ada/.zshrc", Some("shell_startup")),
        ("/home/ada/.bashrc", Some("shell_startup")),
        ("/home/ada/.bash_profile", Some("shell_startup")),
        ("/home/ada/.profile", Some("shell_startup")),
        ("/home/ada/.config/fish/config.fish", Some("shell_startup")),
        ("/etc/profile", Some("shell_startup")),
        ("/etc/profile.d/x.sh", Some("shell_startup")),
        ("/w/app/.zshrc", None),
        // ordinary files
        ("/w/app/src/main.rs", None),
        ("/w/app/README.md", None),
        ("/tmp/scratch.txt", None),
    ];
    for (path, want) in cases {
        let got = guarded.check(&at(path));
        assert_eq!(
            got.as_ref().map(|hit| hit.category.as_str()),
            *want,
            "{path}"
        );
    }
    // Every category in the module table is exercised above, or below.
    let in_home = [
        ("/home/ada/Library/LaunchAgents/me.plist", "autostart"),
        ("/home/ada/.config/autostart/me.desktop", "autostart"),
        ("/home/ada/.config/systemd/user/me.service", "autostart"),
        (
            "/home/ada/.config/google-chrome/Default/Cookies",
            "browser_profiles",
        ),
        (
            "/home/ada/Library/Application Support/Microsoft Edge/Default/Cookies",
            "browser_profiles",
        ),
        ("/home/ada/Library/Safari/History.db", "browser_profiles"),
        (
            "/home/ada/snap/firefox/common/.mozilla/x",
            "browser_profiles",
        ),
        (
            "/home/ada/Library/Keychains/login.keychain-db",
            "password_stores",
        ),
        (
            "/home/ada/Library/Group Containers/2BUA8C4S2C.com.1password/x",
            "password_stores",
        ),
        (
            "/home/ada/.local/share/keyrings/login.keyring",
            "password_stores",
        ),
    ];
    for id in category_ids() {
        assert!(
            cases.iter().any(|(_, want)| *want == Some(id))
                || in_home.iter().any(|(_, want)| *want == id),
            "no case for {id}"
        );
    }
    // These are for a project from which the file tools could get there.
    for root in ["/home/ada", "/home", "/"] {
        let around = GuardDirs {
            roots: vec![PathBuf::from(root)],
            ..dirs()
        };
        let guarded_there = GuardedSet::new(&GateSettings::default(), &around, false).unwrap();
        for (path, want) in in_home {
            let hit = guarded_there.check(&at(path));
            assert_eq!(hit.map(|hit| hit.category).as_deref(), Some(want), "{path}");
            assert!(guarded.check(&at(path)).is_none(), "{path} from {root}");
        }
        assert!(
            guarded_there
                .check(&at("/home/ada/Documents/a.txt"))
                .is_none()
        );
    }
}

#[test]
fn unguarding_by_glob_exempts_only_what_it_matches() {
    let settings = GateSettings {
        unguarded_files: vec![
            "**/.env.local".into(),
            "certs/*.pem".into(),
            "~/.zshrc".into(),
        ],
        ..GateSettings::default()
    };
    let guarded = set(&settings);
    assert!(guarded.check(&at("/w/app/.env.local")).is_none());
    assert!(guarded.check(&at("/w/app/sub/.env.local")).is_none());
    assert!(guarded.check(&at("/w/app/.env")).is_some());
    assert!(guarded.check(&at("/w/app/certs/dev.pem")).is_none());
    assert!(guarded.check(&at("/w/app/other/dev.pem")).is_some());
    assert!(guarded.check(&at("/elsewhere/certs/dev.pem")).is_some());
    assert!(guarded.check(&at("/home/ada/.zshrc")).is_none());
    assert!(guarded.check(&at("/home/ada/.bashrc")).is_some());
}

#[test]
fn unguarding_a_built_in_pattern_or_a_category_by_name() {
    let settings = GateSettings {
        unguarded_files: vec!["**/.env".into(), "private_keys".into()],
        ..GateSettings::default()
    };
    let guarded = set(&settings);
    // The exact built-in pattern removes just that pattern's files.
    assert!(guarded.check(&at("/w/app/.env")).is_none());
    assert!(guarded.check(&at("/w/app/.env.production")).is_some());
    // A category name switches the whole category off.
    assert!(guarded.check(&at("/w/app/certs/server.pem")).is_none());
    assert!(guarded.check(&at("/w/app/keys/id_rsa")).is_none());
    // Other categories are untouched: this key file is still inside ~/.ssh.
    assert_eq!(
        guarded
            .check(&at("/home/ada/.ssh/id_rsa"))
            .unwrap()
            .category,
        "ssh"
    );
    assert!(
        guarded
            .describe()
            .iter()
            .any(|line| line.starts_with("private_keys") && line.contains("off"))
    );
}

#[test]
fn added_globs_guard_and_cannot_be_unguarded() {
    let settings = GateSettings {
        guarded_files: vec![
            "migrations/**".into(),
            "*.lock".into(),
            "~/notes/private.md".into(),
            "/etc/hosts".into(),
        ],
        unguarded_files: vec!["*.lock".into()],
        ..GateSettings::default()
    };
    let guarded = set(&settings);
    let hit = guarded.check(&at("/w/app/migrations/001.sql")).unwrap();
    assert_eq!(hit.category, "settings");
    assert_eq!(hit.pattern, "migrations/**");
    assert!(guarded.check(&at("/other/migrations/001.sql")).is_none());
    assert!(guarded.check(&at("/w/app/Cargo.lock")).is_some());
    assert!(guarded.check(&at("/anywhere/yarn.lock")).is_some());
    assert!(guarded.check(&at("/home/ada/notes/private.md")).is_some());
    assert!(guarded.check(&at("/etc/hosts")).is_some());
    assert!(guarded.check(&at("/w/app/src/lib.rs")).is_none());
}

#[test]
fn both_forms_of_a_path_are_checked() {
    let guarded = set(&GateSettings::default());
    // A harmless-looking name that is a link into ~/.ssh.
    let hit = guarded
        .check(&NormalPath {
            lexical: PathBuf::from("/w/app/notes.txt"),
            resolved: PathBuf::from("/home/ada/.ssh/authorized_keys"),
        })
        .unwrap();
    assert_eq!(hit.category, "ssh");
    assert_eq!(hit.path, PathBuf::from("/w/app/notes.txt"));
    // A startup file that is a link into a dotfiles checkout.
    let hit = guarded
        .check(&NormalPath {
            lexical: PathBuf::from("/home/ada/.zshrc"),
            resolved: PathBuf::from("/home/ada/dotfiles/zshrc"),
        })
        .unwrap();
    assert_eq!(hit.category, "shell_startup");

    // Unguarding the name does not unguard what it points at.
    let settings = GateSettings {
        unguarded_files: vec!["notes.txt".into()],
        ..GateSettings::default()
    };
    let guarded = set(&settings);
    assert!(
        guarded
            .check(&NormalPath {
                lexical: PathBuf::from("/w/app/notes.txt"),
                resolved: PathBuf::from("/home/ada/.ssh/authorized_keys"),
            })
            .is_some()
    );
}

#[test]
fn case_folding_follows_the_filesystem() {
    let folded = GuardedSet::new(&GateSettings::default(), &dirs(), true).unwrap();
    assert!(folded.check(&at("/w/app/.ENV")).is_some());
    assert!(folded.check(&at("/HOME/ADA/.SSH/config")).is_some());
    assert!(folded.check(&at("/w/app/.Env.Example")).is_none());
    let exact = set(&GateSettings::default());
    assert!(exact.check(&at("/w/app/.ENV")).is_none());
}

#[test]
fn commands_may_not_read_credential_stores_that_exist_and_whose_category_is_on() {
    use std::fs;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let data = temp.path().join("data");
    for dir in [".ssh", ".aws", ".config/gh", ".kube"] {
        fs::create_dir_all(home.join(dir)).unwrap();
    }
    fs::create_dir_all(&data).unwrap();
    for file in [
        ".ssh/id_ed25519",
        ".aws/credentials",
        ".gitconfig",
        ".npmrc",
    ] {
        fs::write(home.join(file), "x").unwrap();
    }
    fs::write(data.join(recode_core::names::SECRETS_FILE), "{}").unwrap();
    fs::write(data.join("recode.db"), "").unwrap();
    // A dangling link holds no secret, and the booth could not pin it.
    std::os::unix::fs::symlink(temp.path().join("nowhere"), home.join(".netrc")).unwrap();
    let dirs = GuardDirs {
        home: vec![home.clone()],
        data: vec![data.clone()],
        ..GuardDirs::default()
    };
    let real = |path: PathBuf| fs::canonicalize(path).unwrap();

    let all = GuardedSet::new(&GateSettings::default(), &dirs, false).unwrap();
    let hidden = all.command_unreadable();
    for store in [".ssh", ".aws", ".config/gh", ".kube"] {
        assert!(
            hidden.contains(&real(home.join(store))),
            "{store}: {hidden:?}"
        );
    }
    assert!(hidden.contains(&real(data.join(recode_core::names::SECRETS_FILE))));
    // Read by git, npm and builds, or not a credential store: commands still read these.
    for kept in [
        home.join(".gitconfig"),
        home.join(".npmrc"),
        home.join(".netrc"),
        data.join("recode.db"),
        home.join(".azure"),
    ] {
        assert!(
            !hidden
                .iter()
                .any(|path| path.ends_with(kept.file_name().unwrap())),
            "{kept:?}"
        );
    }

    let settings = GateSettings {
        unguarded_files: vec!["ssh".into()],
        ..GateSettings::default()
    };
    let without_ssh = GuardedSet::new(&settings, &dirs, false).unwrap();
    let hidden = without_ssh.command_unreadable();
    assert!(
        !hidden.contains(&real(home.join(".ssh"))),
        "switched off: {hidden:?}"
    );
    assert!(hidden.contains(&real(home.join(".aws"))));
}

#[test]
fn commands_may_not_read_mcp_logins_leftover_key_copies_or_what_a_store_links_to() {
    use recode_core::names::{CHATGPT_AUTH_FILE, MCP_LOGINS_DIR, SECRETS_FILE};
    use std::fs;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let data = temp.path().join("data");
    for dir in [".aws", ".ssh", "dotfiles/keys"] {
        fs::create_dir_all(home.join(dir)).unwrap();
    }
    fs::create_dir_all(data.join(MCP_LOGINS_DIR)).unwrap();
    fs::create_dir_all(data.join("takes")).unwrap();
    fs::write(data.join(MCP_LOGINS_DIR).join("server.json"), "{}").unwrap();
    // Left behind by a save that did not finish.
    let leftovers = [
        format!("{SECRETS_FILE}.tmp"),
        format!(".{CHATGPT_AUTH_FILE}.4242.tmp"),
    ];
    for name in &leftovers {
        fs::write(data.join(name), "{}").unwrap();
    }
    fs::write(data.join("recode.db.tmp"), "").unwrap();
    // A dotfiles manager links the files of a store to where it keeps them.
    fs::write(home.join("dotfiles/aws-credentials"), "x").unwrap();
    std::os::unix::fs::symlink(
        home.join("dotfiles/aws-credentials"),
        home.join(".aws/credentials"),
    )
    .unwrap();
    std::os::unix::fs::symlink(home.join("dotfiles/keys"), home.join(".ssh/keys")).unwrap();
    // Links deeper inside a store belong to tools (gcloud keeps a Python environment in its
    // folder that links to the system's Python), and a link out of the home folder leads to
    // programs, not to a dotfiles folder: hiding either would break commands.
    fs::create_dir_all(home.join(".aws/virtenv/bin")).unwrap();
    fs::write(home.join("dotfiles/python3"), "").unwrap();
    std::os::unix::fs::symlink(
        home.join("dotfiles/python3"),
        home.join(".aws/virtenv/bin/python3"),
    )
    .unwrap();
    fs::write(temp.path().join("tool"), "").unwrap();
    std::os::unix::fs::symlink(temp.path().join("tool"), home.join(".ssh/tool")).unwrap();
    // A link to the home folder, or to a folder that holds it, would hide everything.
    std::os::unix::fs::symlink(&home, home.join(".ssh/home")).unwrap();
    std::os::unix::fs::symlink(temp.path(), home.join(".aws/up")).unwrap();
    // Nor may it hide Recodeing's own data folder, here a second one in the home folder.
    let home_data = home.join(".local/share/recode");
    fs::create_dir_all(&home_data).unwrap();
    std::os::unix::fs::symlink(home.join(".local"), home.join(".ssh/local")).unwrap();
    // A link inside a store to elsewhere inside it adds nothing.
    fs::write(home.join(".ssh/id_ed25519"), "x").unwrap();
    std::os::unix::fs::symlink(home.join(".ssh/id_ed25519"), home.join(".ssh/id")).unwrap();
    let dirs = GuardDirs {
        home: vec![home.clone()],
        data: vec![data.clone(), home_data],
        ..GuardDirs::default()
    };
    let real = |path: PathBuf| fs::canonicalize(path).unwrap();

    let hidden = GuardedSet::new(&GateSettings::default(), &dirs, false)
        .unwrap()
        .command_unreadable();
    let mut expected = vec![
        real(data.join(MCP_LOGINS_DIR)),
        real(home.join("dotfiles/aws-credentials")),
        real(home.join("dotfiles/keys")),
    ];
    expected.extend(leftovers.iter().map(|name| real(data.join(name))));
    for path in &expected {
        assert!(hidden.contains(path), "{path:?}: {hidden:?}");
    }
    for kept in [data.join("takes"), data.join("recode.db.tmp")] {
        assert!(
            !hidden.contains(&real(kept.clone())),
            "{kept:?}: {hidden:?}"
        );
    }
    assert!(
        !hidden.contains(&real(home.join(".ssh/id_ed25519"))),
        "{hidden:?}"
    );
    for kept in [
        home.clone(),
        temp.path().to_path_buf(),
        home.join("dotfiles/python3"),
        temp.path().join("tool"),
        home.join(".local"),
    ] {
        assert!(
            !hidden.contains(&real(kept.clone())),
            "{kept:?}: {hidden:?}"
        );
    }
}

#[test]
fn a_home_with_glob_characters_is_matched_literally() {
    let dirs = GuardDirs {
        home: vec![PathBuf::from("/home/a[d]a*")],
        ..GuardDirs::default()
    };
    let guarded = GuardedSet::new(&GateSettings::default(), &dirs, false).unwrap();
    assert!(guarded.check(&at("/home/a[d]a*/.zshrc")).is_some());
    assert!(guarded.check(&at("/home/ada/.zshrc")).is_none());
}

#[test]
fn bad_globs_are_reported_with_the_pattern_as_written() {
    let settings = GateSettings {
        guarded_files: vec!["src/[".into()],
        ..GateSettings::default()
    };
    let error = GuardedSet::new(&settings, &dirs(), false).err().unwrap();
    assert!(
        matches!(&error, GateError::BadGlob { pattern, .. } if pattern == "src/["),
        "{error}"
    );
}

#[test]
fn secret_reads_match_credentials_and_env_but_skip_normal_files() {
    let guarded = set(&GateSettings::default());
    assert_eq!(
        guarded
            .check_secret_read(&at("/w/app/.env"))
            .unwrap()
            .category,
        "env_files"
    );
    assert_eq!(
        guarded
            .check_secret_read(&at("/home/ada/.ssh/id_ed25519"))
            .unwrap()
            .category,
        "private_keys"
    );
    assert_eq!(
        guarded
            .check_secret_read(&at("/home/ada/.ssh/config"))
            .unwrap()
            .category,
        "ssh"
    );
    assert_eq!(
        guarded
            .check_secret_read(&at("/home/ada/.aws/credentials"))
            .unwrap()
            .category,
        "cloud_credentials"
    );
    // Safe template files and non-secret shell/repo files remain readable.
    assert!(
        guarded
            .check_secret_read(&at("/w/app/.env.example"))
            .is_none()
    );
    assert!(
        guarded
            .check_secret_read(&at("/w/app/src/lib.rs"))
            .is_none()
    );
    assert!(guarded.check_secret_read(&at("/home/ada/.zshrc")).is_none());
    assert!(guarded.check_secret_read(&at("/w/app/.git/HEAD")).is_none());
}
