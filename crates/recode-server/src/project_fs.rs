//! Writes into the project that never pass through a symbolic link.
//!
//! A cloned repository can ship `.recode`, or a file inside it, as a symlink to somewhere else.
//! Every server-side write of a fixed project file goes through here so that a later click in
//! the dashboard cannot be made to overwrite a file outside the project.
//!
//! Limits: the check and the write are separate steps, so this guards against what a repository
//! ships, not against another process swapping a path at the same moment.

use std::fs;
use std::path::{Component, Path, PathBuf};

/// Refuse a relative path that is absolute, climbs upward, or names nothing.
fn normal_components(relative: &Path) -> Result<Vec<&std::ffi::OsStr>, String> {
    let parts: Vec<&std::ffi::OsStr> = relative
        .components()
        .map(|component| match component {
            Component::Normal(part) => Ok(part),
            _ => Err(format!(
                "`{}` is not a plain path inside the project.",
                relative.display()
            )),
        })
        .collect::<Result<_, _>>()?;
    if parts.is_empty() {
        return Err("An empty path cannot be written.".to_string());
    }
    Ok(parts)
}

fn refuse_symlink(path: &Path, shown: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "Refusing to write through the symbolic link `{}`.",
            shown.display()
        )),
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Could not inspect `{}`: {error}", shown.display())),
    }
}

/// Check that no existing part of `relative`, the last one included, is a symbolic link.
/// Nothing is created.
pub(crate) fn check_no_symlink(project: &Path, relative: &Path) -> Result<PathBuf, String> {
    let mut current = project.to_path_buf();
    let mut shown = PathBuf::new();
    for part in normal_components(relative)? {
        current.push(part);
        shown.push(part);
        refuse_symlink(&current, &shown)?;
    }
    Ok(current)
}

/// Create the directory `relative` under `project`, one real directory at a time.
pub(crate) fn create_project_dir(project: &Path, relative: &Path) -> Result<PathBuf, String> {
    let mut current = project.to_path_buf();
    let mut shown = PathBuf::new();
    for part in normal_components(relative)? {
        current.push(part);
        shown.push(part);
        match refuse_symlink(&current, &shown)? {
            Some(meta) if meta.is_dir() => {}
            Some(_) => return Err(format!("`{}` is not a directory.", shown.display())),
            None => fs::create_dir(&current)
                .map_err(|error| format!("Could not create `{}`: {error}", shown.display()))?,
        }
    }
    Ok(current)
}

/// Write `bytes` to the file `relative` under `project`, creating real parent directories.
pub(crate) fn write_project_file(
    project: &Path,
    relative: &Path,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    normal_components(relative)?;
    if let Some(parent) = relative.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_project_dir(project, parent)?;
    }
    let target = check_no_symlink(project, relative)?;
    if target.is_dir() {
        return Err(format!("`{}` is a directory.", relative.display()));
    }
    fs::write(&target, bytes)
        .map_err(|error| format!("Could not write `{}`: {error}", relative.display()))?;
    Ok(target)
}

/// Create the file `relative` under `project` holding `bytes`, only where nothing is there yet,
/// creating real parent directories. `Ok(true)` when this call created it, so its contents are
/// `bytes`; `Ok(false)` when a file was already there, which is left alone. A link where the file
/// would go is refused, and the file is opened with `create_new`, which never follows one.
pub(crate) fn create_new_project_file(
    project: &Path,
    relative: &Path,
    bytes: &[u8],
    mode: u32,
) -> Result<bool, String> {
    use std::io::Write;
    normal_components(relative)?;
    if let Some(parent) = relative.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_project_dir(project, parent)?;
    }
    let target = check_no_symlink(project, relative)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = match options.open(&target) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => {
            return Err(format!(
                "Could not create `{}`: {error}",
                relative.display()
            ));
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|error| format!("Could not set `{}`'s mode: {error}", relative.display()))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    file.write_all(bytes)
        .map_err(|error| format!("Could not write `{}`: {error}", relative.display()))?;
    Ok(true)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        (temp, root, outside)
    }

    #[test]
    fn writes_a_new_file_and_its_directories_inside_the_project() {
        let (_temp, root, _outside) = project();
        let written = write_project_file(&root, Path::new(".recode/rl/env.c"), b"int x;").unwrap();
        assert_eq!(fs::read(written).unwrap(), b"int x;");
    }

    #[test]
    fn a_symlinked_directory_does_not_redirect_a_write() {
        let (_temp, root, outside) = project();
        symlink(&outside, root.join(".recode")).unwrap();
        let result = write_project_file(&root, Path::new(".recode/settings.json"), b"{}");
        assert!(result.is_err());
        assert!(!outside.join("settings.json").exists());
        assert!(create_project_dir(&root, Path::new(".recode/toolbox")).is_err());
        assert!(!outside.join("toolbox").exists());
    }

    #[test]
    fn a_symlinked_file_is_not_overwritten() {
        let (_temp, root, outside) = project();
        let victim = outside.join("victim.txt");
        fs::write(&victim, "keep").unwrap();
        fs::create_dir_all(root.join(".recode")).unwrap();
        symlink(&victim, root.join(".recode/settings.json")).unwrap();
        assert!(write_project_file(&root, Path::new(".recode/settings.json"), b"{}").is_err());
        assert!(check_no_symlink(&root, Path::new(".recode/settings.json")).is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
    }

    /// A new file is created only where none exists, so the caller knows the bytes on disk are
    /// the ones it wrote; an existing file, or a link in its place, is left alone.
    #[test]
    fn a_new_file_is_created_only_where_nothing_exists() {
        use std::os::unix::fs::PermissionsExt;
        let (_temp, root, outside) = project();
        let relative = Path::new(".recode/toolbox/tool.sh");
        let created = create_new_project_file(&root, relative, b"new", 0o755).unwrap();
        assert!(created);
        let path = root.join(relative);
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o755
        );

        fs::write(&path, "theirs").unwrap();
        assert!(!create_new_project_file(&root, relative, b"new", 0o755).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), "theirs");

        // A dangling link where the file would go is not followed.
        let dangling = Path::new(".recode/toolbox/linked.sh");
        symlink(outside.join("made.sh"), root.join(dangling)).unwrap();
        assert!(create_new_project_file(&root, dangling, b"new", 0o755).is_err());
        assert!(!outside.join("made.sh").exists());
    }

    #[test]
    fn paths_that_leave_the_project_are_refused() {
        let (_temp, root, _outside) = project();
        assert!(write_project_file(&root, Path::new("../escape.txt"), b"x").is_err());
        assert!(write_project_file(&root, Path::new("/tmp/escape.txt"), b"x").is_err());
        assert!(write_project_file(&root, Path::new(""), b"x").is_err());
    }
}
