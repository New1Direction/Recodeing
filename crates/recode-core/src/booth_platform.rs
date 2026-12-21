//! What this operating system's booth can promise, for the booth settings whose default depends
//! on it.

/// Whether the booth can keep a path read-only inside a writable folder, such as git's hooks
/// and settings inside the project. Seatbelt (macOS) can. Landlock (Linux) only grants access:
/// it cannot take a path back out of a writable folder, and asking it to refuses every command
/// in a git repository. Where this is false, nothing in `.git` is protected, and
/// `booth.protect_git_dir` stops the run.
pub fn can_keep_git_read_only() -> bool {
    cfg!(target_os = "macos")
}
