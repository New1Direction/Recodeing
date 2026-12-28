//! Writing and reading whole files inside the project, for tools that make files themselves.

use super::project_path::{PathRefused, check_path, project_relative};
use super::{normalized_file_path, open_read_file, read_open_bytes};
use std::path::{Path, PathBuf};

/// The full path of a file the model named, which may not exist yet. Refuses anything outside
/// the project and anything reached through a symlink, like `write_file`.
pub fn project_file(root: &Path, requested: &str) -> Result<PathBuf, String> {
    let relative = project_relative(root, Path::new(requested))?;
    let path = root.join(normalized_file_path(&relative)?);
    check_path(root, &path)?;
    Ok(path)
}

/// Replace or create a project file in one step: readers see the old bytes or the new ones.
pub fn write_bytes(root: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    check_path(root, path)?;
    replace(root, path, bytes)
}

/// Remove a project file. A folder stays, and so does a link with what it leads to.
pub fn remove_file(root: &Path, path: &Path) -> Result<(), PathRefused> {
    check_path(root, path)?;
    let relative = path.strip_prefix(root).map_err(|_| PathRefused::Outside)?;
    let held = crate::HeldFolder::open(root)?;
    held.remove_regular_file(relative)
        .map_err(|why| PathRefused::NotRemoved {
            path: path.to_path_buf(),
            why,
        })
}

/// Read a project file of at most `max_bytes`, without following links.
pub fn read_bytes(root: &Path, path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    read_open_bytes(open_read_file(root, path)?, max_bytes)
}

pub(super) fn write_file(root: &Path, path: &Path, content: &str) -> Result<String, String> {
    check_path(root, path)?;
    replace(root, path, content.as_bytes())?;
    Ok(format!(
        "wrote {} bytes to {}",
        content.len(),
        path.display()
    ))
}

fn replace(root: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| "path is outside the project".to_string())?;
    let held = crate::HeldFolder::open(root)?;
    held.replace_file(relative, bytes)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn files_are_written_inside_the_project_only() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap().join("proj");
        fs::create_dir_all(&root).unwrap();
        let path = project_file(&root, "art/a.svg").unwrap();
        write_bytes(&root, &path, b"\x00one").unwrap();
        assert_eq!(read_bytes(&root, &path, 10).unwrap(), b"\x00one");
        assert_eq!(read_bytes(&root, &path, usize::MAX).unwrap(), b"\x00one");
        assert!(read_bytes(&root, &path, 2).is_err());
        assert!(project_file(&root, "../b.svg").is_err());
        assert!(project_file(&root, "/etc/hostname").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(folder.path(), root.join("out")).unwrap();
            assert!(project_file(&root, "out/c.svg").is_err());
            assert!(write_bytes(&root, &root.join("out/c.svg"), b"x").is_err());
            assert!(!folder.path().join("c.svg").exists());
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_new_file_can_be_read_by_whoever_can_read_other_new_files() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        fs::write(root.join("usual"), "").unwrap();

        write_bytes(&root, &root.join("new"), b"").unwrap();

        let mode = |name| fs::metadata(root.join(name)).unwrap().permissions().mode();
        assert_eq!(mode("new"), mode("usual"));
    }

    #[test]
    #[cfg(unix)]
    fn only_a_file_of_the_project_is_removed() {
        use std::os::unix::fs::symlink;
        let folder = tempfile::tempdir().unwrap();
        let top = folder.path().canonicalize().unwrap();
        for file in ["outside/a.txt", "proj/a.txt", "proj/folder/b.txt"] {
            let file = top.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "text").unwrap();
        }
        let root = top.join("proj");
        symlink(top.join("outside"), root.join("linked")).unwrap();
        symlink(top.join("outside/a.txt"), root.join("link.txt")).unwrap();

        remove_file(&root, &root.join("a.txt")).unwrap();
        for kept in [
            "linked/a.txt",
            "link.txt",
            "folder",
            "none.txt",
            "../outside/a.txt",
        ] {
            assert!(remove_file(&root, &root.join(kept)).is_err(), "{kept}");
        }

        assert!(!root.join("a.txt").exists());
        assert!(root.join("link.txt").is_symlink());
        assert!(root.join("folder/b.txt").exists() && top.join("outside/a.txt").exists());
    }
}
