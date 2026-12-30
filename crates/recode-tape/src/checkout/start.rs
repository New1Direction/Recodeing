//! Starting Git (and host tools like `gh` and `curl`) safely outside the sandbox.
//!
//! An agent's commands may write anything in its folder. Where the sandbox keeps them from making a `.git` there, they
//! can still take it away. Git then looks at the folder itself, and takes it for a repository when `HEAD`, `objects`
//! and `refs` are in it. The `config` beside them can name programs, and Git would run those outside the sandbox. With
//! `safe.bareRepository` it uses such a folder only when something names it: a `.git` file, `--git-dir` or `GIT_DIR`.
//!
//! In addition, host commands resolved from `PATH` skip empty/relative entries (`.` or relative paths) and any
//! excluded project or temporary directories so a poisoned `git`, `gh`, or `curl` dropped inside a project folder
//! (or on a relative `PATH` entry) cannot run unsandboxed.
//!
//! On a Mac without Apple's developer tools, `/usr/bin/git` is a program that opens a window with an offer to install
//! them. It is never started: to Recodeing that Mac has no Git.
//!
//! # Limits
//!
//! - Git before 2.38 does not know `safe.bareRepository`, and goes on as before.
//! - What a `.git` that is there names, hooks and filters, runs as ever.
//! - The setting goes on to what Git starts, such as a hook. One that works in a bare repository has to name it.

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const NAME: &str = "safe.bareRepository";
const VALUE: &str = "explicit";
/// No program is there, so that starting it fails as it does on a computer without Git.
const NO_GIT: &str = "/var/empty/git";
const SANDBOX_TEMP_DIRS: [&str; 3] = ["/tmp", "/dev/shm", "/private/var/folders"];

/// Git. Whatever of Recodeing starts it begins with this, which `scripts/test_git_starts.py` looks after.
pub fn git_command() -> Command {
    git_command_excluding(&[])
}

/// Whether this computer has a Git that can be started. Every Mac has a `/usr/bin/git`. Without Apple's developer tools
/// it is none: starting it opens a window that offers to install them. So nothing is started to find out.
pub fn is_git_there() -> bool {
    std::env::var_os("PATH").is_some_and(|names| is_git_in(&names))
}

/// `names` as `PATH` has them.
fn is_git_in(names: &OsStr) -> bool {
    let Some(found) = resolve_in_dirs("git", &filter_path_dirs(names, &[]), &[]) else {
        return false;
    };
    !is_an_offer(&found, &developer_tools())
}

/// Whether the program `git` is the one that only offers to install Apple's developer tools, which are in none of the
/// folders `tools`.
fn is_an_offer(git: &Path, tools: &[PathBuf]) -> bool {
    let has_git = |folder: &PathBuf| is_executable_file(&folder.join("usr/bin/git"));
    cfg!(target_os = "macos") && git == Path::new("/usr/bin/git") && !tools.iter().any(has_git)
}

/// Where Apple's developer tools can be.
fn developer_tools() -> Vec<PathBuf> {
    let chosen = std::env::var_os("DEVELOPER_DIR").map(PathBuf::from);
    let usual = [
        "/var/db/xcode_select_link",
        "/Library/Developer/CommandLineTools",
    ];
    let usual = usual.map(PathBuf::from);
    chosen.into_iter().chain(usual).collect()
}

/// Like [`git_command`], also refusing any `git` binary or `PATH` entry inside `excluded`
/// (such as the active checkout or project directory).
pub(crate) fn git_command_excluding(excluded: &[&Path]) -> Command {
    let mut command = safe_host_command("git", excluded);
    if is_an_offer(Path::new(command.get_program()), &developer_tools()) {
        command = Command::new(NO_GIT);
    }
    command.args(["-c", &format!("{NAME}={VALUE}")]);
    command
}

/// `program`, which may start Git itself, as `gh` does.
pub fn command_with_git(program: &str) -> Command {
    command_with_git_excluding(program, &[])
}

/// Like [`command_with_git`], also refusing any binary or child `PATH` entry inside `excluded`.
pub(crate) fn command_with_git_excluding(program: &str, excluded: &[&Path]) -> Command {
    // The person can have some settings of their own in there.
    let others = std::env::var("GIT_CONFIG_COUNT").ok();
    let others = others.and_then(|count| count.parse().ok()).unwrap_or(0_u32);
    let mut command = safe_host_command(program, excluded);
    command
        .env(format!("GIT_CONFIG_KEY_{others}"), NAME)
        .env(format!("GIT_CONFIG_VALUE_{others}"), VALUE)
        .env("GIT_CONFIG_COUNT", (others + 1).to_string());
    command
}

/// `curl` resolved from `PATH` outside temporary directories and the current working directory so
/// sandboxed commands cannot shadow `curl` for updates or outbound webhooks.
pub fn curl_command() -> Command {
    let temp = std::env::temp_dir();
    let cwd = std::env::current_dir().ok();
    let mut excluded: Vec<&Path> = Vec::with_capacity(SANDBOX_TEMP_DIRS.len() + 2);
    excluded.push(temp.as_path());
    excluded.extend(SANDBOX_TEMP_DIRS.iter().map(Path::new));
    if let Some(ref dir) = cwd {
        excluded.push(dir.as_path());
    }
    safe_host_command("curl", &excluded)
}

/// Resolves `program` against a sanitized `PATH` (no empty/relative entries, no `..`, and nothing
/// resolving inside `excluded`) and pins the child's `PATH` to the sanitized entries.
fn safe_host_command(program: &str, excluded: &[&Path]) -> Command {
    let excluded_real: Vec<PathBuf> = excluded
        .iter()
        .filter_map(|dir| dir.canonicalize().ok())
        .collect();
    let raw_path = std::env::var_os("PATH");
    let kept_dirs: Vec<PathBuf> = raw_path
        .as_deref()
        .map(|raw| filter_path_dirs(raw, &excluded_real))
        .unwrap_or_default();

    let is_bare = !program.contains(std::path::MAIN_SEPARATOR) && !program.contains('/');
    let resolved = if is_bare {
        resolve_in_dirs(program, &kept_dirs, &excluded_real)
    } else {
        None
    };

    let mut cmd = match resolved {
        Some(exe) => Command::new(exe),
        None => Command::new(program),
    };
    if raw_path.is_some() {
        let joined = std::env::join_paths(&kept_dirs).unwrap_or_else(|_| OsString::new());
        cmd.env("PATH", joined);
    }
    cmd
}

fn filter_path_dirs(raw_path: &OsStr, excluded_real: &[PathBuf]) -> Vec<PathBuf> {
    std::env::split_paths(raw_path)
        .filter(|dir| {
            !dir.as_os_str().is_empty()
                && dir.is_absolute()
                && !dir
                    .components()
                    .any(|part| matches!(part, Component::ParentDir))
                && path_chain_outside(dir, excluded_real)
        })
        .collect()
}

fn resolve_in_dirs(program: &str, dirs: &[PathBuf], excluded_real: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs {
        let candidate = dir.join(program);
        if is_executable_file(&candidate) && path_chain_outside(&candidate, excluded_real) {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let with_exe = dir.join(format!("{program}.exe"));
            if is_executable_file(&with_exe) && path_chain_outside(&with_exe, excluded_real) {
                return Some(with_exe);
            }
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn path_chain_outside(path: &Path, excluded_real: &[PathBuf]) -> bool {
    if excluded_real.is_empty() {
        return true;
    }
    let outside = |resolved: &Path| !excluded_real.iter().any(|bad| resolved.starts_with(bad));
    let Ok(resolved) = path.canonicalize() else {
        return false;
    };
    if !outside(&resolved) {
        return false;
    }
    let mut prefix = PathBuf::new();
    for part in path.components() {
        prefix.push(part);
        if prefix == Path::new("/") {
            continue;
        }
        let Ok(step_real) = prefix.canonicalize() else {
            return false;
        };
        if !outside(&step_real) {
            return false;
        }
    }
    true
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn make_exec(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_git_is_there_when_a_folder_of_the_path_has_one() {
        let top = tempfile::tempdir().unwrap();
        assert!(!is_git_in(top.path().as_os_str()));
        make_exec(&top.path().join("git"), "#!/bin/sh\nexit 1\n");
        assert!(is_git_in(top.path().as_os_str()));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn the_git_of_a_mac_without_developer_tools_is_none() {
        let tools = tempfile::tempdir().unwrap();
        let folders = [tools.path().to_path_buf()];
        assert!(is_an_offer(Path::new("/usr/bin/git"), &folders));
        assert!(!is_an_offer(Path::new("/opt/homebrew/bin/git"), &folders));
        fs::create_dir_all(tools.path().join("usr/bin")).unwrap();
        make_exec(&tools.path().join("usr/bin/git"), "#!/bin/sh\n");
        assert!(!is_an_offer(Path::new("/usr/bin/git"), &folders));
    }

    #[test]
    fn filter_drops_relative_empty_and_excluded_project_dirs() {
        let top = tempfile::tempdir().unwrap();
        let project = top.path().join("project");
        let project_bin = project.join("bin");
        let safe_bin = top.path().join("safe-bin");
        fs::create_dir_all(&project_bin).unwrap();
        fs::create_dir_all(&safe_bin).unwrap();
        make_exec(&project_bin.join("fakeprog"), "#!/bin/sh\necho bad\n");
        make_exec(&safe_bin.join("fakeprog"), "#!/bin/sh\necho good\n");

        // Symlink inside a safe directory pointing back into the excluded project must also fail.
        let link_bin = top.path().join("link-bin");
        fs::create_dir_all(&link_bin).unwrap();
        symlink(project_bin.join("fakeprog"), link_bin.join("fakeprog")).unwrap();

        let excluded = vec![project.canonicalize().unwrap()];
        let raw = std::env::join_paths([
            PathBuf::from(""),
            PathBuf::from("."),
            PathBuf::from("relative/bin"),
            project_bin.clone(),
            link_bin.clone(),
            safe_bin.clone(),
        ])
        .unwrap();

        let kept = filter_path_dirs(&raw, &excluded);
        assert_eq!(kept, vec![link_bin.clone(), safe_bin.clone()]);
        let picked = resolve_in_dirs("fakeprog", &kept, &excluded).unwrap();
        assert_eq!(picked, safe_bin.join("fakeprog"));
    }
}
