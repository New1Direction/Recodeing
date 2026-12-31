//! A project that is the person's home folder: what the gate asks about there, and what it refuses.
#![cfg(unix)]

use recode_core::config::{GateMode, GateSettings};
use recode_core::{CallFacts, Effect, ToolCall, ToolSpec};
use recode_gate::{Decision, Gate, GateEnv, GateRequest};
use serde_json::json;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

struct Home {
    _top: tempfile::TempDir,
    home: PathBuf,
}

impl Home {
    fn new() -> Home {
        let top = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(top.path()).unwrap().join("ada");
        for folder in [".config/editor", "code/app", "dotfiles", "Library/Caches"] {
            fs::create_dir_all(home.join(folder)).unwrap();
        }
        fs::write(home.join("dotfiles/zshrc"), "").unwrap();
        fs::write(home.join("dotfiles/editor.lua"), "old").unwrap();
        symlink("dotfiles/zshrc", home.join(".zshrc")).unwrap();
        symlink("dotfiles/editor.lua", home.join(".editor.lua")).unwrap();
        Home { _top: top, home }
    }

    fn gate(&self, mode: GateMode, roots: &[&Path]) -> Gate {
        let settings = GateSettings {
            mode,
            ..GateSettings::default()
        };
        let roots = roots.iter().map(|root| root.to_path_buf()).collect();
        let mut env = GateEnv::new(roots, &self.home).with_temp_dirs(vec!["/nowhere".into()]);
        env.config_dir = Some(self.home.join(".config/recode"));
        env.data_dir = Some(self.home.join(".local/share/recode"));
        Gate::new(&settings, env).unwrap()
    }

    /// What the gate says to a file tool that writes `path`.
    async fn write(&self, gate: &Gate, path: &str) -> &'static str {
        let facts = CallFacts {
            writes: vec![self.home.join(path)],
            ..CallFacts::default()
        };
        answer(gate, &self.home, &facts).await
    }

    async fn command(&self, gate: &Gate, command: &str) -> &'static str {
        let facts = CallFacts {
            command: Some(command.into()),
            command_cwd: Some(self.home.clone()),
            ..CallFacts::default()
        };
        answer(gate, &self.home, &facts).await
    }
}

async fn answer(gate: &Gate, cwd: &Path, facts: &CallFacts) -> &'static str {
    let call = ToolCall {
        id: "c".into(),
        name: "a_tool".into(),
        input: json!({}),
    };
    let spec = ToolSpec::builtin(
        "a_tool",
        "",
        json!({"type": "object"}),
        Effect::IdempotentEffect,
    );
    let mut request = GateRequest::new(&call, &spec, facts);
    request.cwd = Some(cwd);
    match gate.check(request).await.decision {
        Decision::Allow | Decision::AllowModified { .. } => "allow",
        Decision::Ask { .. } => "ask",
        Decision::Block { .. } => "block",
    }
}

/// Settings of programs and programs themselves, and what a link among them leads to.
const KEPT: [&str; 7] = [
    ".vimrc",
    ".config/editor/init.lua",
    ".local/bin/tool",
    "bin/tool",
    "Library/Caches/x",
    "Applications/Tool.app",
    "dotfiles/editor.lua",
];
/// What no file tool changes or reads: keys, sign-ins, and what starts by itself.
const GUARDED: [&str; 17] = [
    ".zshrc",
    ".zshenv",
    ".bashrc",
    ".profile",
    ".gitconfig",
    ".ssh/config",
    ".aws/credentials",
    ".config/recode/settings.json",
    ".local/share/recode/secrets.json",
    // Where `~/.zshrc` leads.
    "dotfiles/zshrc",
    "Library/LaunchAgents/me.plist",
    ".config/autostart/me.desktop",
    ".config/systemd/user/me.service",
    "Library/Application Support/Google/Chrome/Default/Cookies",
    ".mozilla/firefox/me/logins.json",
    "Library/Keychains/login.keychain-db",
    ".password-store/me.gpg",
];

#[tokio::test]
async fn in_the_home_folder_the_agent_works_freely_beside_the_settings_of_programs() {
    let place = Home::new();
    for roots in [place.home.as_path(), place.home.parent().unwrap()] {
        let gate = place.gate(GateMode::Workspace, &[roots]);
        for path in [
            "notes.txt",
            "code/app/main.rs",
            "code/app/.env.example",
            "dotfiles/readme",
        ] {
            assert_eq!(place.write(&gate, path).await, "allow", "{path}");
        }
        for path in KEPT {
            assert_eq!(place.write(&gate, path).await, "ask", "{path}");
        }
        for path in GUARDED {
            assert_eq!(place.write(&gate, path).await, "block", "{path}");
        }
    }
}

#[tokio::test]
async fn what_is_guarded_in_the_home_folder_is_neither_read_nor_written_in_any_mode() {
    let place = Home::new();
    for mode in [GateMode::Ask, GateMode::Workspace, GateMode::Free] {
        let gate = place.gate(mode, &[&place.home]);
        for path in GUARDED {
            assert_eq!(
                place.write(&gate, path).await,
                "block",
                "{path} in {mode:?}"
            );
            let normal = recode_gate::paths::normalize(&place.home.join(path), &place.home);
            let read = gate.guarded().check_for_file_tool(&normal);
            assert!(read.is_some(), "{path} can be read in {mode:?}");
        }
    }
    let free = place.gate(GateMode::Free, &[&place.home]);
    assert_eq!(place.write(&free, ".vimrc").await, "allow");
}

#[tokio::test]
async fn a_folder_that_the_person_opened_is_a_project_wherever_it_is() {
    let place = Home::new();
    let editor = place.home.join(".config/editor");
    let gate = place.gate(GateMode::Workspace, &[&editor]);
    assert_eq!(place.write(&gate, ".config/editor/init.lua").await, "allow");
    assert_eq!(place.write(&gate, "notes.txt").await, "ask");
    let both = place.gate(GateMode::Workspace, &[&place.home, &editor]);
    assert_eq!(place.write(&both, ".config/editor/init.lua").await, "allow");
    assert_eq!(place.write(&both, ".vimrc").await, "ask");
}

#[tokio::test]
async fn a_command_that_names_a_kept_place_is_asked_about_too() {
    let place = Home::new();
    fs::write(place.home.join(".vimrc"), "old").unwrap();
    fs::write(place.home.join("notes.txt"), "old").unwrap();
    let gate = place.gate(GateMode::Workspace, &[&place.home]);
    assert_eq!(
        place.command(&gate, "echo new > ~/notes.txt").await,
        "allow"
    );
    assert_eq!(place.command(&gate, "cat ~/.vimrc").await, "allow");
    // As from a project below the home folder, where all of these lie outside it.
    let below = place.gate(GateMode::Workspace, &[&place.home.join("code/app")]);
    for (command, answer) in [
        ("echo new > ~/.vimrc", "ask"),
        ("rm ~/.vimrc", "ask"),
        ("cp notes.txt bin/tool", "ask"),
        ("echo x >> dotfiles/zshrc", "ask"),
        ("cp notes.txt Library/LaunchAgents/me.plist", "ask"),
        ("echo x >> ~/.zshrc", "block"),
        ("cp notes.txt .ssh/config", "block"),
    ] {
        assert_eq!(place.command(&gate, command).await, answer, "{command}");
        assert_eq!(place.command(&below, command).await, answer, "{command}");
    }
}

#[test]
fn the_posture_says_what_is_no_part_of_the_project() {
    let place = Home::new();
    let says = |root: &Path| {
        let posture = place.gate(GateMode::Workspace, &[root]).posture();
        posture.to_string().contains("home folder")
    };
    assert!(says(&place.home));
    assert!(!says(&place.home.join("code/app")));
}
