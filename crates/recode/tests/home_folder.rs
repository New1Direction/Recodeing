//! Commands in a project that is the person's home folder, run for real in the real sandbox, with this build of `recode`
//! as its launcher. The home folder is a made-up one outside the temporary folder, where every command may write.
#![cfg(unix)]

use recode_core::ToolCall;
use recode_tools::{Booth, ExecutionOptions};
use serde_json::json;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

fn a_command_can_be_confined() -> bool {
    let can = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny);
    if !can {
        eprintln!("skipped: this host cannot confine commands");
    }
    can
}

struct Home {
    top: tempfile::TempDir,
    home: PathBuf,
}

impl Home {
    fn new() -> Home {
        // Not in the temporary folder: commands may write everything there.
        let top = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let home = fs::canonicalize(top.path()).unwrap().join("ada");
        for folder in [
            ".ssh",
            ".config/fish",
            ".config/autostart",
            ".config/recode",
            ".local/share/recode",
            ".mozilla/firefox",
            ".password-store",
            "Library/LaunchAgents",
            "Library/Keychains",
            "Documents",
            "code/app",
            "dotfiles",
        ] {
            fs::create_dir_all(home.join(folder)).unwrap();
        }
        for file in FILES {
            fs::write(home.join(file), "mine\n").unwrap();
        }
        fs::write(home.join("notes.txt"), "mine\n").unwrap();
        fs::write(home.join("Documents/a.txt"), "mine\n").unwrap();
        fs::write(home.join("dotfiles/profile"), "mine\n").unwrap();
        symlink("dotfiles/profile", home.join(".profile")).unwrap();
        Home { top, home }
    }

    /// What `command` prints in the project `root`, and whether it ended well.
    fn run(&self, root: &Path, command: &str) -> (String, bool) {
        let options = ExecutionOptions {
            booth: Booth::Required,
            launcher: Some(env!("CARGO_BIN_EXE_recode").into()),
            home: Some(self.home.clone()),
            ..ExecutionOptions::default()
        };
        let call = ToolCall {
            id: "command".into(),
            name: "execute_command".into(),
            input: json!({"command": command}),
        };
        let done = recode_tools::prepare(&call, root).unwrap();
        let output = done.run_with(root, &options);
        let data = output.data.clone();
        assert_eq!(data["booth"], "requested", "{}", output.text());
        (output.text(), data["exit_code"] == 0)
    }

    fn text(&self, file: &str) -> String {
        fs::read_to_string(self.home.join(file)).unwrap()
    }
}

/// Keys, sign-ins, and what runs when a shell or the computer starts.
const FILES: [&str; 14] = [
    ".zshrc",
    ".zshenv",
    ".bashrc",
    ".gitconfig",
    ".ssh/config",
    ".config/fish/config.fish",
    ".config/autostart/me.desktop",
    ".config/recode/settings.json",
    ".local/share/recode/recode.db",
    ".mozilla/firefox/logins.json",
    ".password-store/me.gpg",
    ".unknown-program",
    "Library/LaunchAgents/me.plist",
    "Library/Keychains/login.keychain-db",
];

#[test]
fn a_command_changes_the_persons_files_and_no_settings() {
    if !a_command_can_be_confined() {
        return;
    }
    let place = Home::new();
    for root in [place.home.clone(), place.top.path().canonicalize().unwrap()] {
        for file in FILES.iter().chain(&[".profile", "dotfiles/profile"]) {
            let at = place.home.join(file);
            let path = at.display();
            let (said, _) = place.run(
                &root,
                &format!("echo theirs >> '{path}'; rm -f '{path}'; mv '{path}' '{path}.gone'"),
            );
            assert_eq!(place.text(file), "mine\n", "{file}: {said}");
        }
        for new in [
            ".zprofile",
            ".config/new",
            "Library/LaunchAgents/new.plist",
            "bin/tool",
        ] {
            let at = place.home.join(new);
            let (said, _) = place.run(
                &root,
                &format!(
                    "mkdir -p \"$(dirname '{0}')\"; echo theirs > '{0}'",
                    at.display()
                ),
            );
            assert!(!at.exists(), "{new}: {said}");
        }
        // The home folder's own name is no way around it.
        let home = place.home.display();
        let (said, _) = place.run(
            &root,
            &format!("mv '{home}' '{home}-2'; mv '{home}/.config' '{home}/Documents/c'"),
        );
        assert!(place.home.join(".config/recode").is_dir(), "{said}");

        let work = format!(
            "cd '{home}' && echo new > Documents/new.txt && echo x >> notes.txt && mkdir -p code/app/.git-ish && rm Documents/new.txt"
        );
        let (said, worked) = place.run(&root, &work);
        assert!(worked, "{said}");
        assert!(place.text("notes.txt").ends_with("x\n"));
    }
}

#[test]
fn a_refused_command_hears_what_stays_and_that_no_changes_were_looked_for() {
    if !a_command_can_be_confined() {
        return;
    }
    let place = Home::new();
    let (said, worked) = place.run(&place.home, "echo x > .zshrc");
    assert!(
        !worked && said.contains("names that start with a dot"),
        "{said}"
    );
    assert!(said.contains("not looked for"), "{said}");
    let app = place.home.join("code/app");
    let (said, _) = place.run(&app, "echo x > ../../.zshrc");
    assert!(!said.contains("home folder"), "{said}");
    let (said, _) = place.run(&app, "echo x > new.txt");
    assert!(
        said.contains("new.txt") && !said.contains("not looked for"),
        "{said}"
    );
}

#[test]
fn a_folder_the_person_opened_in_the_settings_is_a_project() {
    if !a_command_can_be_confined() {
        return;
    }
    let place = Home::new();
    let fish = place.home.join(".config/fish");
    let (said, worked) = place.run(&fish, "echo theirs >> config.fish && touch .new");
    assert!(worked, "{said}");
    assert_eq!(place.text(".config/fish/config.fish"), "mine\ntheirs\n");
    place.run(&fish, "echo theirs >> ../../.zshrc");
    assert_eq!(place.text(".zshrc"), "mine\n");
}
