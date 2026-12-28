//! Turn a path the model gave into a path inside the project, or refuse it.

use recode_core::Coded;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

/// Longest path text accepted before it is resolved; the resolved path has its own limits.
const MAX_REQUESTED_PATH_BYTES: usize = 4096;

/// Resolve `requested` (relative to `root`, or absolute) to a path relative to `root` with no `.`
/// or `..` steps. A `..` step is followed only out of a real folder of the project, never out of a
/// symlink or a missing folder. A path may climb above `root` only to come back into it by name:
/// `../<root name>/a.rs` is `a.rs`. Anything that ends outside `root` is refused.
pub(crate) fn project_relative(root: &Path, requested: &Path) -> Result<PathBuf, String> {
    if requested.as_os_str().len() > MAX_REQUESTED_PATH_BYTES {
        return Err(format!("path exceeds {MAX_REQUESTED_PATH_BYTES} bytes"));
    }
    let start = if requested.is_absolute() {
        PathBuf::new()
    } else {
        root.to_path_buf()
    };
    let root_depth = root.components().count();
    let mut current = start;
    for part in requested.components() {
        match part {
            Component::Prefix(_) => return Err(outside(requested)),
            Component::RootDir => current = PathBuf::from(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::Normal(name) => current.push(name),
            Component::ParentDir => step_up(root, root_depth, &mut current, requested)?,
        }
    }
    current
        .strip_prefix(root)
        .map(Path::to_path_buf)
        .map_err(|_| outside(requested))
}

fn step_up(
    root: &Path,
    root_depth: usize,
    current: &mut PathBuf,
    requested: &Path,
) -> Result<(), String> {
    if current.starts_with(root) && current.components().count() > root_depth {
        match fs::symlink_metadata(&*current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(format!(
                    "`{}` goes back out of a symlink; give the path from the project root without `..`",
                    requested.display()
                ));
            }
            Ok(metadata) if metadata.is_dir() => {}
            _ => {
                return Err(format!(
                    "`{}` goes back out of a folder that does not exist; give the path from the project root without `..`",
                    requested.display()
                ));
            }
        }
    }
    if !current.pop() {
        return Err(outside(requested));
    }
    Ok(())
}

fn outside(requested: &Path) -> String {
    let hint = if requested.is_absolute() {
        "; a throwaway script can run through execute_command without saving it"
    } else {
        ""
    };
    format!(
        "`{}` is outside the project; give paths relative to the project root, such as `src/main.rs`{hint}",
        requested.display()
    )
}

/// Why a file tool does not use a path. Its text says all of it.
#[derive(Debug, thiserror::Error)]
pub enum PathRefused {
    #[error("path is outside the project")]
    Outside,
    #[error("parent traversal is not allowed")]
    StepUp,
    #[error("symlinks are not supported by these tools")]
    Link,
    #[error("the project is not where it was: a link took the place of {}", .0.display())]
    Replaced(PathBuf),
    #[error("cannot inspect {}: {why}", .path.display())]
    Unknown { path: PathBuf, why: io::Error },
    #[error("cannot remove {}: {why}", .path.display())]
    NotRemoved { path: PathBuf, why: io::Error },
}

impl Coded for PathRefused {
    fn code(&self) -> &'static str {
        match self {
            Self::Outside => "path_outside_project",
            Self::StepUp => "path_steps_up",
            Self::Link => "path_through_link",
            Self::Replaced(_) => "project_replaced",
            Self::Unknown { .. } => "path_unknown",
            Self::NotRemoved { .. } => "path_not_removed",
        }
    }
}

/// For a caller that answers with a text.
impl From<PathRefused> for String {
    fn from(refused: PathRefused) -> String {
        refused.to_string()
    }
}

/// Refuse a `path` outside `root`, one that a symlink leads to, and any path at all once the project
/// is not where it was.
pub(super) fn check_path(root: &Path, path: &Path) -> Result<(), PathRefused> {
    let relative = path.strip_prefix(root).map_err(|_| PathRefused::Outside)?;
    check_in_place(root)?;
    let mut current = root.to_path_buf();
    for part in relative.components() {
        match part {
            Component::CurDir => continue,
            Component::Normal(name) => current.push(name),
            _ => return Err(PathRefused::StepUp),
        }
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => return Err(PathRefused::Link),
            Ok(_) => {}
            Err(why) if why.kind() == ErrorKind::NotFound => {}
            Err(why) => return Err(PathRefused::Unknown { path: current, why }),
        }
    }
    Ok(())
}

/// Refuse a project folder that was replaced since it was resolved. A command can have put a link in its place or in that
/// of a folder above it: the project can be a worktree in another one, whose commands may write all of the way to it.
/// What is written there would go wherever the link leads.
///
/// A link in `/` is followed. Only the system makes those, such as `/tmp` on macOS.
pub fn check_in_place(root: &Path) -> Result<(), PathRefused> {
    let mut place = PathBuf::new();
    for part in root.components() {
        place.push(part);
        if place.parent() == Some(Path::new("/")) {
            continue;
        }
        match fs::symlink_metadata(&place) {
            Ok(found) if found.is_symlink() => return Err(PathRefused::Replaced(place)),
            Ok(_) => {}
            Err(why) => return Err(PathRefused::Unknown { path: place, why }),
        }
    }
    Ok(())
}

/// [`check_in_place`] for a `folder` that can be gone, or not there yet: for the nearest one above it that is there.
pub fn check_place(folder: &Path) -> Result<(), PathRefused> {
    let mut above = folder.ancestors();
    let there = above.find(|folder| folder.symlink_metadata().is_ok());
    check_in_place(there.unwrap_or(folder))
}

/// The folder for temporary files. The person can keep it on another disk, behind a link, which is followed here. Any
/// link inside it was made by a command.
pub fn temporary_folder() -> PathBuf {
    let folder = std::env::temp_dir();
    folder.canonicalize().unwrap_or(folder)
}

/// `root` as the system knows it: with the link in `/` followed that [`check_in_place`] lets through, and no other.
pub(crate) fn with_real_top(root: &Path) -> io::Result<PathBuf> {
    if !root.is_absolute() {
        return Ok(root.to_path_buf());
    }
    let mut parts = root.components();
    let top: PathBuf = parts.by_ref().take(2).collect();
    Ok(top.canonicalize()?.join(parts.as_path()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("click");
        fs::create_dir_all(root.join("src")).unwrap();
        (dir, root)
    }

    #[test]
    fn a_path_that_climbs_out_and_back_in_by_name_is_inside() {
        let (_dir, root) = project();

        let resolved = project_relative(&root, Path::new("../click/src/a.py")).unwrap();

        assert_eq!(resolved, Path::new("src/a.py"));
    }

    #[test]
    fn a_parent_step_out_of_a_real_folder_is_followed() {
        let (_dir, root) = project();

        assert_eq!(
            project_relative(&root, Path::new("./src/../a.py")).unwrap(),
            Path::new("a.py")
        );
        assert_eq!(
            project_relative(&root, &root.join("src/../a.py")).unwrap(),
            Path::new("a.py")
        );
    }

    #[test]
    fn a_path_that_ends_outside_the_project_is_refused_with_a_way_forward() {
        let (_dir, root) = project();

        for requested in [
            "../other/a.py",
            "../../click/a.py",
            "/etc/passwd",
            "src/../../a.py",
        ] {
            let error = project_relative(&root, Path::new(requested)).unwrap_err();
            assert!(
                error.contains("outside the project"),
                "{requested}: {error}"
            );
            assert!(error.contains("relative to the project root"), "{error}");
        }
    }

    #[test]
    fn an_absolute_path_outside_says_a_throwaway_script_can_run_without_a_file() {
        // Claude Code's own prompt offers the model a scratchpad folder outside the project.
        let (_dir, root) = project();

        let error =
            project_relative(&root, Path::new("/tmp/claude-501/scratchpad/check.js")).unwrap_err();

        assert!(error.contains("outside the project"), "{error}");
        assert!(error.contains("execute_command"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_parent_step_back_out_of_a_symlink_is_refused() {
        let (dir, root) = project();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("link")).unwrap();

        let error = project_relative(&root, Path::new("link/../a.py")).unwrap_err();

        assert!(error.contains("symlink"), "{error}");
    }

    #[test]
    fn a_parent_step_back_out_of_a_missing_folder_is_refused() {
        let (_dir, root) = project();

        let error = project_relative(&root, Path::new("nowhere/../a.py")).unwrap_err();

        assert!(error.contains("does not exist"), "{error}");
    }

    fn call(name: &str, input: serde_json::Value) -> recode_core::ToolCall {
        recode_core::ToolCall {
            id: name.into(),
            name: name.into(),
            input,
        }
    }

    #[test]
    fn write_file_takes_a_path_that_climbs_back_into_the_project() {
        let (_dir, root) = project();

        let out = crate::prepare(
            &call(
                "write_file",
                serde_json::json!({"path": "../click/new.txt", "content": "hi\n"}),
            ),
            &root,
        )
        .unwrap()
        .run(&root);

        assert!(!out.is_error, "{}", out.text());
        assert_eq!(fs::read_to_string(root.join("new.txt")).unwrap(), "hi\n");
    }

    #[test]
    fn patch_takes_a_path_that_climbs_back_into_the_project() {
        let (_dir, root) = project();
        fs::write(root.join("src/a.py"), "x = 1\n").unwrap();

        let out = crate::prepare(
            &call(
                "patch",
                serde_json::json!({"dry_run": true, "edits": [
                    {"path": "../click/src/a.py", "old_text": "x = 1", "new_text": "x = 2"}
                ]}),
            ),
            &root,
        )
        .unwrap()
        .run(&root);

        assert!(!out.is_error, "{}", out.text());
        assert!(out.text().contains("x = 2"), "{}", out.text());
    }

    #[test]
    fn file_tools_refuse_a_path_outside_the_project_and_say_how_to_name_it() {
        let (dir, root) = project();
        fs::create_dir(dir.path().canonicalize().unwrap().join("other")).unwrap();

        let error = match crate::prepare(
            &call(
                "write_file",
                serde_json::json!({"path": "../other/new.txt", "content": "x"}),
            ),
            &root,
        ) {
            Ok(prepared) => prepared.run(&root).text(),
            Err(error) => error,
        };

        assert!(error.contains("relative to the project root"), "{error}");
        assert!(!dir.path().join("other/new.txt").exists());
    }

    #[test]
    fn an_overlong_path_is_refused_before_it_is_walked() {
        let (_dir, root) = project();
        let requested = "../click/".repeat(600);

        let error = project_relative(&root, Path::new(&requested)).unwrap_err();

        assert!(error.contains("exceeds"), "{error}");
    }
}
