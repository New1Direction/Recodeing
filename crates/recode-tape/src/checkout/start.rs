//! Starting Git, so that a folder that an agent worked in cannot make it run a program.
//!
//! An agent's commands may write anything in its folder. Where the sandbox keeps them from making a `.git` there, they
//! can still take it away. Git then looks at the folder itself, and takes it for a repository when `HEAD`, `objects`
//! and `refs` are in it. The `config` beside them can name programs, and Git would run those outside the sandbox. With
//! `safe.bareRepository` it uses such a folder only when something names it: a `.git` file, `--git-dir` or `GIT_DIR`.
//!
//! # Limits
//!
//! - Git before 2.38 does not know the setting, and goes on as before.
//! - What a `.git` that is there names, hooks and filters, runs as ever.
//! - The setting goes on to what Git starts, such as a hook. One that works in a bare repository has to name it.

use std::process::Command;

const NAME: &str = "safe.bareRepository";
const VALUE: &str = "explicit";

/// Git. Whatever of Recodeing starts it begins with this, which `scripts/test_git_starts.py` looks after.
pub fn git_command() -> Command {
    let mut command = Command::new("git");
    command.args(["-c", &format!("{NAME}={VALUE}")]);
    command
}

/// `program`, which may start Git itself, as `gh` does.
pub fn command_with_git(program: &str) -> Command {
    // The person can have some settings of their own in there.
    let others = std::env::var("GIT_CONFIG_COUNT").ok();
    let others = others.and_then(|count| count.parse().ok()).unwrap_or(0_u32);
    let mut command = Command::new(program);
    command
        .env(format!("GIT_CONFIG_KEY_{others}"), NAME)
        .env(format!("GIT_CONFIG_VALUE_{others}"), VALUE)
        .env("GIT_CONFIG_COUNT", (others + 1).to_string());
    command
}
