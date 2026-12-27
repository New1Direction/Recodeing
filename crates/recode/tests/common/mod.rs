//! Shared by the command-line tests.

#![allow(dead_code)]

use std::ffi::OsString;
use std::path::Path;

/// What a run of the program with an empty environment needs besides `PATH`: its home folder, and the temporary folder
/// that this run of the tests was given. Without that it takes `/tmp`, where not every machine lets it write.
pub fn home(folder: &Path) -> impl Iterator<Item = (&'static str, OsString)> {
    let temp = std::env::var_os("TMPDIR").map(|temp| ("TMPDIR", temp));
    std::iter::once(("HOME", folder.into())).chain(temp)
}

/// Keep LLVM's profile outside the project, including when its pattern is relative.
pub fn cli_in(project: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_recode"));
    command.current_dir(project).env_clear();
    if let Some(pattern) = std::env::var_os("LLVM_PROFILE_FILE").filter(|p| !p.is_empty()) {
        let file = std::path::absolute(pattern).expect("absolute coverage path");
        command.env("LLVM_PROFILE_FILE", file);
    }
    command
}

/// The permission mode and booth these tests were written against, before the safe default:
/// `--gate free --booth off`. A test that chooses either flag (or `--full-auto`) keeps its own
/// choice. The safe default itself is tested in `safe_default.rs`.
pub fn pinned_modes(args: &[&str]) -> Vec<&'static str> {
    let chose = |flag: &str| {
        args.iter()
            .any(|arg| *arg == flag || arg.starts_with(&format!("{flag}=")))
    };
    if chose("--full-auto") {
        return Vec::new();
    }
    let mut pinned = Vec::new();
    if !chose("--gate") {
        pinned.extend(["--gate", "free"]);
    }
    if !chose("--booth") {
        pinned.extend(["--booth", "off"]);
    }
    pinned
}
