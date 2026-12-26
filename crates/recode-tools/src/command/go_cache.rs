//! A build cache that Go can write in the booth.
//!
//! Go keeps what it compiled in the person's cache folder and cannot work without one. The booth
//! makes that folder read-only, so `go test` failed: with "permission denied", or, when the folder
//! was there and lacked the standard library, with "package testing is not in std", which sends
//! whoever reads it to look for an error in the code.
//!
//! Commands do not get to write the person's cache: one could leave compiled code there that the
//! person later runs outside the booth. The temp folder is no place for it either, as commands of
//! every project may write there. So each project gets a cache of its own in Recodeing's cache
//! folder, and only that project's commands may write it.
//!
//! # Limits
//!
//! - The first Go command in a project compiles the standard library again.
//! - A project is a folder. A second worktree of the same repository has a cache of its own.
//! - A command that starts Go in another way, from a folder without a `go.mod`, is not noticed.
//! - Modules are still read from the person's module folder, and downloading one needs the network.

use recode_core::paths::Dirs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A cache nobody used for this long is removed when another project gets its first one.
const KEEP: Duration = Duration::from_secs(3 * 86_400);

/// The folder for `GOCACHE` when `command` runs confined in `root`, made if it was not there. `None`
/// when the command has no use for one, or can write the usual one.
pub(super) fn for_command(command: &str, root: &Path, writable: &[PathBuf]) -> Option<PathBuf> {
    if !uses_go(command, root) || command.contains("GOCACHE=") {
        return None;
    }
    let mut open = writable.to_vec();
    open.extend([root.to_path_buf(), std::env::temp_dir()]);
    let folder = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    if usual(folder).is_some_and(|usual| is_inside(&usual, &open)) {
        return None;
    }
    let dirs = Dirs::from_env().ok()?;
    make(&dirs.cache.join("go"), root, KEEP).ok()
}

fn uses_go(command: &str, root: &Path) -> bool {
    let part_of_a_name = |c: char| c.is_alphanumeric() || "_-./".contains(c);
    let names_go = command
        .split(|c| !part_of_a_name(c))
        .any(|word| matches!(word.rsplit('/').next(), Some("go" | "gotestsum")));
    names_go
        || ["go.mod", "go.work"]
            .iter()
            .any(|name| root.join(name).is_file())
}

/// Where Go keeps its cache when nothing says otherwise.
fn usual(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let home = var("HOME").map(PathBuf::from);
    let caches = if cfg!(target_os = "macos") {
        home?.join("Library/Caches")
    } else {
        let named = var("XDG_CACHE_HOME").map(PathBuf::from);
        named.or_else(|| home.map(|home| home.join(".cache")))?
    };
    Some(caches.join("go-build"))
}

fn is_inside(path: &Path, folders: &[PathBuf]) -> bool {
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let path = real(path);
    folders.iter().any(|folder| path.starts_with(real(folder)))
}

/// The cache of the project at `root` under `folder`. The note beside it says whose it is, and by its
/// time when it was last used. It is not in the cache: commands may write there, and could put a
/// link in its place that leads this write elsewhere.
fn make(folder: &Path, root: &Path, keep: Duration) -> std::io::Result<PathBuf> {
    let root = std::fs::canonicalize(root)?;
    let digest = recode_ffi::sha256(root.as_os_str().as_encoded_bytes());
    let name = hex::encode(&digest[..8]);
    let cache = folder.join(&name);
    if !cache.is_dir() {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&cache)?;
        remove_unused(folder, &name, keep);
    }
    let note = format!("{}\n", root.display());
    std::fs::write(folder.join(format!("{name}.project")), note)?;
    Ok(cache)
}

fn remove_unused(folder: &Path, mine: &str, keep: Duration) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for note in entries.flatten().map(|entry| entry.path()) {
        let is_note = note.extension().is_some_and(|kind| kind == "project");
        let used = std::fs::metadata(&note).and_then(|note| note.modified());
        let unused = used.is_ok_and(|used| used.elapsed().is_ok_and(|ago| ago > keep));
        if is_note && unused && note.file_stem().is_some_and(|name| name != mine) {
            // The note goes last, so that a cache that could not be removed is tried again.
            let cache = note.with_extension("");
            if !cache.exists() || std::fs::remove_dir_all(&cache).is_ok() {
                let _ = std::fs::remove_file(&note);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_commands_that_use_go_get_a_cache() {
        let root = tempfile::tempdir().unwrap();
        let uses = |command: &str| uses_go(command, root.path());
        for command in [
            "go test ./...",
            "cd a && go vet",
            "(/usr/local/go/bin/go run .)",
            "gotestsum",
        ] {
            assert!(uses(command), "{command}");
        }
        for command in ["cargo test", "ls go.d", "echo let-go", "make test"] {
            assert!(!uses(command), "{command}");
        }
        std::fs::write(root.path().join("go.mod"), "module x\n").unwrap();
        assert!(uses("make test"));
        // A command that names its own cache keeps it.
        assert_eq!(for_command("GOCACHE=/x go test", root.path(), &[]), None);
    }

    #[test]
    fn a_usual_cache_that_commands_may_write_stays_in_use() {
        let top = tempfile::tempdir().unwrap();
        let home = top.path().join("home");
        let usual = usual(|name| (name == "HOME").then(|| home.clone().into_os_string())).unwrap();
        assert!(usual.starts_with(&home) && usual.ends_with("go-build"));
        std::fs::create_dir_all(&usual).unwrap();
        let caches = usual.parent().unwrap().to_path_buf();
        assert!(is_inside(&usual, &[caches]));
        assert!(!is_inside(&usual, &[top.path().join("project")]));
    }

    #[test]
    fn a_project_keeps_its_cache_and_unused_ones_go() {
        let top = tempfile::tempdir().unwrap();
        let folder = top.path().join("go");
        let make = |name: &str, keep: Duration| {
            let root = top.path().join(name);
            std::fs::create_dir_all(&root).unwrap();
            make(&folder, &root, keep).unwrap()
        };
        let one = make("one", KEEP);
        std::fs::write(one.join("built"), "x").unwrap();
        let two = make("two", KEEP);
        assert_ne!(one, two);
        assert!(one.join("built").exists(), "used a moment ago");
        assert_eq!(make("two", Duration::ZERO), two);
        assert!(one.exists(), "only a first command looks for unused ones");
        std::thread::sleep(Duration::from_millis(20));
        let three = make("three", Duration::ZERO);
        assert!(three.is_dir() && !one.exists() && !two.exists());
        assert_eq!(
            std::fs::read_dir(&folder).unwrap().count(),
            2,
            "a cache and its note"
        );
        // Someone removed the cache and left its old note: the new one is not taken for unused.
        std::fs::remove_dir(&three).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert!(make("three", Duration::ZERO).is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&three).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    /// What is in the cache is the project's to change, so nothing is written through it.
    #[cfg(unix)]
    #[test]
    fn a_link_that_a_command_left_is_not_followed() {
        let top = tempfile::tempdir().unwrap();
        let mine = top.path().join("mine");
        std::fs::create_dir(&mine).unwrap();
        std::fs::write(mine.join("file"), "mine").unwrap();
        let cache = make(&top.path().join("go"), top.path(), KEEP).unwrap();
        for name in ["used", "project", "trim.txt"] {
            std::os::unix::fs::symlink(mine.join("file"), cache.join(name)).unwrap();
        }
        std::os::unix::fs::symlink(&mine, cache.join("folder")).unwrap();
        make(&top.path().join("go"), top.path(), KEEP).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let other = top.path().join("other");
        std::fs::create_dir(&other).unwrap();
        make(&top.path().join("go"), &other, Duration::ZERO).unwrap();
        assert!(!cache.exists());
        assert_eq!(std::fs::read_to_string(mine.join("file")).unwrap(), "mine");
    }
}
