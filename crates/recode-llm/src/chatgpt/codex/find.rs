//! Where the `codex` program is on this computer.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Names the program where it is not found by itself.
pub const EXECUTABLE_ENV: &str = "RECODE_CODEX_PATH";

/// Where it lies under a person's home when a shell would find it and an app that was started from the Finder would not.
const UNDER_HOME: [&str; 3] = [".local/bin", ".npm-global/bin", ".bun/bin"];
const ANYWHERE: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];

/// The program, or `None` when it is not here. A path in [`EXECUTABLE_ENV`] counts alone: when nothing is there, no other
/// program takes its place.
pub fn find() -> Option<PathBuf> {
    find_in(
        std::env::var_os(EXECUTABLE_ENV),
        std::env::var_os("PATH"),
        std::env::var_os("HOME"),
    )
}

fn find_in(
    named: Option<OsString>,
    path: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(named) = named.filter(|named| !named.is_empty()) {
        return Some(PathBuf::from(named)).filter(|named| is_program(named));
    }
    let on_path: Vec<_> = path.iter().flat_map(std::env::split_paths).collect();
    let home = home.filter(|home| !home.is_empty()).map(PathBuf::from);
    let under_home = UNDER_HOME
        .iter()
        .filter_map(|folder| home.as_ref().map(|home| home.join(folder)));
    let found = on_path
        .into_iter()
        .chain(under_home)
        .chain(ANYWHERE.iter().map(PathBuf::from))
        // A relative folder on the PATH is the project's, which may hold anything.
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join("codex"))
        .find(|file| is_program(file))?;
    Some(behind(&found).unwrap_or(found))
}

/// From npm and Bun, `codex` is a script that starts the program beside it and needs Node for that, which an app that was
/// started from the Finder does not find. Returns the program itself.
fn behind(script: &Path) -> Option<PathBuf> {
    let script = script.canonicalize().ok()?;
    if script.file_name() != Some(OsStr::new("codex.js")) {
        return None;
    }
    let (short, full) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => ("darwin-arm64", "aarch64-apple-darwin"),
        ("macos", "x86_64") => ("darwin-x64", "x86_64-apple-darwin"),
        ("linux", "aarch64") => ("linux-arm64", "aarch64-unknown-linux-musl"),
        ("linux", "x86_64") => ("linux-x64", "x86_64-unknown-linux-musl"),
        _ => return None,
    };
    // `@openai/codex/bin/codex.js`
    let package = script.parent()?.parent()?;
    let beside = package.parent()?.join(format!("codex-{short}"));
    let inside = package.join(format!("node_modules/@openai/codex-{short}"));
    [&beside, &inside, package]
        .into_iter()
        .flat_map(|package| {
            ["bin", "codex"].map(|folder| package.join("vendor").join(full).join(folder))
        })
        .map(|folder| folder.join("codex"))
        .find(|file| is_program(file))
}

#[cfg(unix)]
fn is_program(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.metadata()
        .is_ok_and(|about| about.is_file() && about.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(file: &Path) -> bool {
    file.is_file()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn program(file: PathBuf) -> PathBuf {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        file
    }

    fn found(named: Option<&Path>, path: &[&Path], home: &Path) -> Option<PathBuf> {
        let path = std::env::join_paths(path).unwrap();
        find_in(named.map(Into::into), Some(path), Some(home.into()))
    }

    #[test]
    fn a_path_that_was_named_counts_alone() {
        let place = tempfile::tempdir().unwrap();
        let here = program(place.path().join("bin/codex"));
        let folder = here.parent().unwrap();
        let other = program(place.path().join("other/codex-next"));
        assert_eq!(found(None, &[folder], place.path()), Some(here.clone()));
        assert_eq!(found(Some(&other), &[folder], place.path()), Some(other));
        let gone = place.path().join("gone");
        assert_eq!(found(Some(&gone), &[folder], place.path()), None);
    }

    #[test]
    fn it_is_found_at_home_when_the_path_is_short() {
        let place = tempfile::tempdir().unwrap();
        let note = place.path().join("bin/codex");
        std::fs::create_dir_all(note.parent().unwrap()).unwrap();
        std::fs::write(&note, "no program").unwrap();
        let here = program(place.path().join(".local/bin/codex"));
        let on_path = [note.parent().unwrap()];
        assert_eq!(found(None, &on_path, place.path()), Some(here));
    }

    /// The project is the folder that Recodeing stands in, and it may hold a file of that name.
    #[test]
    fn a_program_of_the_project_is_not_taken() {
        let place = tempfile::tempdir().unwrap();
        let here = program(place.path().join("codex"));
        let from = std::env::current_dir().unwrap();
        let up: PathBuf = from.components().skip(1).map(|_| "..").collect();
        let relative = up.join(here.parent().unwrap().strip_prefix("/").unwrap());
        assert!(relative.join("codex").exists());
        let found = found(None, &[&relative], place.path());
        assert_ne!(found, Some(relative.join("codex")));
    }

    #[test]
    fn behind_the_script_of_npm_or_bun_is_the_program_itself() {
        let (short, full) = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => ("darwin-arm64", "aarch64-apple-darwin"),
            ("macos", _) => ("darwin-x64", "x86_64-apple-darwin"),
            (_, "aarch64") => ("linux-arm64", "aarch64-unknown-linux-musl"),
            _ => ("linux-x64", "x86_64-unknown-linux-musl"),
        };
        for of_openai in ["@openai", "@openai/codex/node_modules/@openai"] {
            let place = tempfile::tempdir().unwrap();
            let root = place.path().canonicalize().unwrap();
            let modules = root.join("node_modules");
            let script = program(modules.join("@openai/codex/bin/codex.js"));
            let link = root.join("bin/codex");
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            symlink(&script, &link).unwrap();
            let folder = link.parent().unwrap();
            // Without the program, the script is what there is.
            assert_eq!(found(None, &[folder], &root), Some(link.clone()));
            let package = modules.join(of_openai).join(format!("codex-{short}"));
            let native = program(package.join("vendor").join(full).join("bin/codex"));
            assert_eq!(found(None, &[folder], &root), Some(native));
        }
    }
}
