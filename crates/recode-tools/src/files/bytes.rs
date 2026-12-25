//! Writing and reading whole files inside the project, for tools that make files themselves.

use super::project_path::project_relative;
use super::{check_path, normalized_file_path, open_read_file, read_open_bytes};
use std::fs;
use std::io::Write as _;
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
    replace(path, bytes)
}

/// Read a project file of at most `max_bytes`, without following links.
pub fn read_bytes(root: &Path, path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    read_open_bytes(open_read_file(root, path)?, max_bytes)
}

pub(super) fn write_file(path: &Path, content: &str) -> Result<String, String> {
    replace(path, content.as_bytes())?;
    Ok(format!(
        "wrote {} bytes to {}",
        content.len(),
        path.display()
    ))
}

fn replace(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("file has no parent directory")?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("cannot create parent directory: {error}"))?;
    let old_permissions = match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Some(metadata.permissions()),
        Ok(_) => return Err("target is not a regular file".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("cannot inspect target: {error}")),
    };
    let mut temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("cannot create temporary file: {error}"))?;
    if let Some(permissions) = old_permissions {
        temp.as_file()
            .set_permissions(permissions)
            .map_err(|error| format!("cannot preserve permissions: {error}"))?;
    }
    temp.write_all(bytes)
        .map_err(|error| format!("cannot write temporary file: {error}"))?;
    temp.persist(path)
        .map_err(|error| format!("cannot replace target: {}", error.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_written_inside_the_project_only() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap().join("proj");
        fs::create_dir_all(&root).unwrap();
        let path = project_file(&root, "art/a.svg").unwrap();
        write_bytes(&root, &path, b"\x00one").unwrap();
        assert_eq!(read_bytes(&root, &path, 10).unwrap(), b"\x00one");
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
}
