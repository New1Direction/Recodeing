//! What this operating system's booth can promise, for the booth settings whose default depends
//! on it.

/// Whether the booth can keep a folder read-only inside a writable one, such as `<project>/.git`
/// inside the project. Seatbelt (macOS) can. Landlock (Linux) only grants access: it cannot take a
/// folder back out of a writable one, and asking it to refuses every command in a git repository.
/// `booth.protect_git_dir` is on by default only where this is true.
pub fn can_keep_git_read_only() -> bool {
    cfg!(target_os = "macos")
}
