//! Shared by the command-line tests.

#![allow(dead_code)]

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
