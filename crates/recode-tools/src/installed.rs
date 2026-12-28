//! Finding a program that Recodeing starts by itself, outside the command sandbox.

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

/// Where the sandbox lets a command write, besides the project and [`std::env::temp_dir`].
const TEMPORARY: [&str; 3] = ["/tmp", "/dev/shm", "/private/var/folders"];

/// The program of that name that is installed: the first on the `PATH` that no command can have put there.
///
/// A folder of the project can be on the `PATH`, as that of an active Python environment is. What is there or in a
/// temporary folder is passed over, and so is a link that leads there.
///
/// # Limits
///
/// A folder that the person opened for commands (`booth.writable`) is not passed over, and neither is one of another
/// project.
pub fn installed_program(name: &str, project: &Path) -> Option<PathBuf> {
    let temporary = std::env::temp_dir();
    let mut open = vec![project, &temporary];
    open.extend(TEMPORARY.map(Path::new));
    first_out_of_reach(&std::env::var_os("PATH")?, name, &open)
}

/// Whether `program` (and its parent folder) lies outside `project` (when given) and every
/// temporary folder where a sandboxed command may write.
pub(crate) fn is_out_of_reach_of_sandbox(program: &Path, project: Option<&Path>) -> bool {
    let temporary = std::env::temp_dir();
    let mut open: Vec<&Path> = Vec::with_capacity(TEMPORARY.len() + 2);
    if let Some(project) = project {
        open.push(project);
    }
    open.push(&temporary);
    open.extend(TEMPORARY.map(Path::new));
    candidate_out_of_reach(program, &open)
}

/// Build a filtered `PATH` value containing only directories outside `project` and temporary
/// folders, so child processes (such as `npm` or `xdg-open`) cannot execute binaries dropped there.
/// Returns `None` if no safe directory remains (so callers never inject an empty `""` / `.` entry).
pub fn safe_path_env(project: Option<&Path>) -> Option<OsString> {
    let existing = std::env::var_os("PATH")?;
    let temporary = std::env::temp_dir();
    let mut open: Vec<&Path> = Vec::with_capacity(TEMPORARY.len() + 2);
    if let Some(project) = project {
        open.push(project);
    }
    open.push(&temporary);
    open.extend(TEMPORARY.map(Path::new));
    let kept: Vec<PathBuf> = std::env::split_paths(&existing)
        .filter(|dir| {
            !dir.as_os_str().is_empty()
                && dir.is_absolute()
                && !dir
                    .components()
                    .any(|part| matches!(part, Component::ParentDir))
                && path_chain_out_of_reach(dir, &open)
        })
        .collect();
    if kept.is_empty() {
        return None;
    }
    std::env::join_paths(kept).ok()
}

fn candidate_out_of_reach(program: &Path, open: &[&Path]) -> bool {
    if program
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return false;
    }
    let Some(parent) = program.parent() else {
        return false;
    };
    path_chain_out_of_reach(parent, open) && path_chain_out_of_reach(program, open)
}

/// Every existing prefix of `path` — and `path` canonicalized — must stay outside `open`, so a
/// symlink hop through a sandbox-writable folder cannot reach an installed binary.
fn path_chain_out_of_reach(path: &Path, open: &[&Path]) -> bool {
    let real = |p: &Path| p.canonicalize().ok();
    let open_now: Vec<PathBuf> = open.iter().filter_map(|folder| real(folder)).collect();
    let outside = |resolved: &Path| !open_now.iter().any(|folder| resolved.starts_with(folder));
    let Some(resolved) = real(path) else {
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
        let Some(step_real) = real(&prefix) else {
            return false;
        };
        if !outside(&step_real) {
            return false;
        }
    }
    true
}

/// The first that is in none of the `open` folders. A relative folder on the `PATH` counts as one in the first of them.
fn first_out_of_reach(paths: &OsStr, name: &str, open: &[&Path]) -> Option<PathBuf> {
    which::which_in_all(name, Some(paths), open.first()?)
        .ok()?
        .find(|program| candidate_out_of_reach(program, open))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// A folder in which a command can write (`project` and `temp`), and others.
    struct Machine(tempfile::TempDir);

    impl Machine {
        fn with(programs: &[&str]) -> Machine {
            let machine = Machine(tempfile::tempdir().unwrap());
            for folder in ["project/.venv/bin", "temp", "installed", "links"] {
                fs::create_dir_all(machine.path(folder)).unwrap();
            }
            for program in programs {
                let file = machine.path(program);
                fs::write(&file, "#!/bin/sh\n").unwrap();
                fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
            }
            machine
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }

        /// What is found with these folders on the `PATH`. One that begins with a dot is left as it is.
        fn finds(&self, folders: &[&str]) -> Option<PathBuf> {
            let folder = |name: &&str| match name.starts_with('.') || name.is_empty() {
                true => PathBuf::from(name),
                false => self.path(name),
            };
            let paths: OsString = std::env::join_paths(folders.iter().map(folder)).unwrap();
            let open = [&*self.path("project"), &*self.path("temp")];
            first_out_of_reach(&paths, "film", &open)
        }
    }

    #[test]
    fn a_program_that_a_command_could_have_put_there_is_passed_over() {
        let programs = ["project/film", "project/.venv/bin/film", "temp/film"];
        let machine = Machine::with(&programs);
        for folders in [
            &["project/.venv/bin", "temp"][..],
            &["installed/../project/.venv/bin"],
            &["", ".", "./.venv/bin"],
        ] {
            assert_eq!(machine.finds(folders), None, "{folders:?}");
        }
        let machine = Machine::with(&["project/.venv/bin/film", "temp/film", "installed/film"]);
        let found = machine.finds(&["project/.venv/bin", "temp", "installed"]);
        assert_eq!(found, Some(machine.path("installed/film")));
    }

    #[test]
    fn a_link_counts_with_the_folder_it_is_in_and_with_what_it_leads_to() {
        let machine = Machine::with(&["project/real", "installed/real"]);
        symlink(
            machine.path("installed/real"),
            machine.path("project/.venv/bin/film"),
        )
        .unwrap();
        assert_eq!(machine.finds(&["project/.venv/bin"]), None);
        symlink(machine.path("project/.venv/bin"), machine.path("folder")).unwrap();
        assert_eq!(machine.finds(&["folder"]), None);
        symlink(machine.path("project/real"), machine.path("links/film")).unwrap();
        assert_eq!(machine.finds(&["links"]), None);
        symlink("real", machine.path("installed/film")).unwrap();
        // By its own name: a program can go by the name it was started with.
        let found = machine.finds(&["links", "installed"]);
        assert_eq!(found, Some(machine.path("installed/film")));
    }

    #[test]
    fn the_first_that_is_installed_is_taken() {
        let machine = Machine::with(&["links/film", "installed/film"]);
        let found = machine.finds(&["none", "links", "installed"]);
        assert_eq!(found, Some(machine.path("links/film")));
        assert_eq!(machine.finds(&["none"]), None);
    }

    #[test]
    fn candidate_out_of_reach_rejects_project_and_temp_paths() {
        let machine = Machine::with(&["project/node", "temp/node", "installed/node"]);
        let open = [&*machine.path("project"), &*machine.path("temp")];
        assert!(!candidate_out_of_reach(
            &machine.path("project/node"),
            &open
        ));
        assert!(!candidate_out_of_reach(&machine.path("temp/node"), &open));
        assert!(candidate_out_of_reach(
            &machine.path("installed/node"),
            &open
        ));
        // A symlink hopping through temp to an installed binary must also be rejected.
        symlink(machine.path("installed/node"), machine.path("temp/hop")).unwrap();
        assert!(!candidate_out_of_reach(&machine.path("temp/hop"), &open));
        // A directory symlink hopping through a depth-1 temp dir (like `/tmp/hop/node`) must be rejected.
        symlink(machine.path("installed"), machine.path("temp/dir_hop")).unwrap();
        assert!(!candidate_out_of_reach(
            &machine.path("temp/dir_hop/node"),
            &open
        ));
        let sys_tmp = Path::new("/tmp");
        assert!(!path_chain_out_of_reach(sys_tmp, &[sys_tmp]));
        // Parent traversal through temp must be rejected.
        let dotdot = machine.path("temp").join("../installed/node");
        assert!(!candidate_out_of_reach(&dotdot, &open));
    }
}
