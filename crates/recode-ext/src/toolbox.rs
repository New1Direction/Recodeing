//! Toolbox scripts: executables a project keeps in `.recode/toolbox/`, which the person runs from
//! the dashboard. This module finds them and reads their bytes; nothing here runs one.
//!
//! A script is used only when it is a regular, executable file directly inside
//! `<root>/.recode/toolbox`, and neither `.recode`, `.recode/toolbox` nor the file is a symbolic
//! link. Running one needs the person's trust in its exact bytes (see `recode_mcp::trust`), so
//! [`read_script`] reads the whole file for the caller to check.
//!
//! # Limits
//!
//! - A script larger than [`MAX_SCRIPT_BYTES`] is not read, so it cannot be trusted or run.
//! - Reading a script and running it are two steps. A program running as you can replace the file
//!   between them; the caller runs the file by its path.
//! - On platforms other than Unix any regular file counts as executable.

use crate::warning::Warning;
use recode_core::Coded;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Where toolbox scripts live, from the project root, `/`-separated.
pub const TOOLBOX_DIR: &str = ".recode/toolbox";
/// The largest script that is read, and so the largest that can be trusted.
pub const MAX_SCRIPT_BYTES: u64 = 1024 * 1024;
/// How many directory entries [`list_scripts`] looks at.
pub const MAX_LISTED_SCRIPTS: usize = 24;
const MAX_NAME_BYTES: usize = 128;

/// One toolbox script and its bytes, as read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolboxScript {
    /// The file name.
    pub name: String,
    /// The path from the project root, `/`-separated: `.recode/toolbox/<name>`.
    pub relative: String,
    /// The file on disk.
    pub path: PathBuf,
    /// Its bytes, exactly as read.
    pub contents: Vec<u8>,
}

/// Why a toolbox script cannot be used.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ToolboxError {
    #[error("`{name}` is not a toolbox script name: give one file name in .recode/toolbox")]
    BadName { name: String },
    #[error("there is no executable script .recode/toolbox/{name}")]
    NotFound { name: String },
    #[error(".recode/toolbox/{name} is reached through a symbolic link, so it is not used")]
    Linked { name: String },
    #[error(".recode/toolbox/{name} is {bytes} bytes; the limit is 1 MiB")]
    TooLarge { name: String, bytes: u64 },
    #[error("could not read .recode/toolbox/{name}: {message}")]
    Io { name: String, message: String },
}

impl Coded for ToolboxError {
    fn code(&self) -> &'static str {
        match self {
            ToolboxError::BadName { .. } => "toolbox_bad_name",
            ToolboxError::NotFound { .. } => "toolbox_not_found",
            ToolboxError::Linked { .. } => "toolbox_linked",
            ToolboxError::TooLarge { .. } => "toolbox_too_large",
            ToolboxError::Io { .. } => "toolbox_io",
        }
    }
}

/// The script's file name from what a request gave: one file name, optionally written as
/// `.recode/toolbox/<name>`, at most 128 bytes, without control characters.
pub fn script_name(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let name = trimmed
        .strip_prefix(TOOLBOX_DIR)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(trimmed);
    if name.is_empty() || name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control) {
        return None;
    }
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) => Some(name),
        _ => None,
    }
}

/// Read the toolbox script `name` (see [`script_name`]) under `root`, whole. Blocking.
pub fn read_script(root: &Path, name: &str) -> Result<ToolboxScript, ToolboxError> {
    let name = script_name(name).ok_or_else(|| ToolboxError::BadName {
        name: name.to_string(),
    })?;
    let io = |error: std::io::Error| ToolboxError::Io {
        name: name.to_string(),
        message: error.to_string(),
    };
    let linked = || ToolboxError::Linked {
        name: name.to_string(),
    };
    let not_found = || ToolboxError::NotFound {
        name: name.to_string(),
    };
    for dir in [root.join(".recode"), root.join(TOOLBOX_DIR)] {
        match std::fs::symlink_metadata(&dir) {
            Ok(metadata) if metadata.file_type().is_symlink() => return Err(linked()),
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(not_found()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(not_found()),
            Err(error) => return Err(io(error)),
        }
    }
    let path = root.join(TOOLBOX_DIR).join(name);
    let before = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(not_found()),
        Err(error) => return Err(io(error)),
    };
    if before.file_type().is_symlink() {
        return Err(linked());
    }
    if !before.is_file() || !is_executable(&before) {
        return Err(not_found());
    }
    if before.len() > MAX_SCRIPT_BYTES {
        return Err(ToolboxError::TooLarge {
            name: name.to_string(),
            bytes: before.len(),
        });
    }
    let file = std::fs::File::open(&path).map_err(io)?;
    let opened = file.metadata().map_err(io)?;
    if !opened.is_file() || !same_file(&before, &opened) {
        // The name was swapped for something else between the check and the open.
        return Err(linked());
    }
    let mut contents = Vec::new();
    file.take(MAX_SCRIPT_BYTES + 1)
        .read_to_end(&mut contents)
        .map_err(io)?;
    let bytes = u64::try_from(contents.len()).unwrap_or(u64::MAX);
    if bytes > MAX_SCRIPT_BYTES {
        return Err(ToolboxError::TooLarge {
            name: name.to_string(),
            bytes,
        });
    }
    Ok(ToolboxScript {
        name: name.to_string(),
        relative: format!("{TOOLBOX_DIR}/{name}"),
        path,
        contents,
    })
}

/// Every usable script in the project's toolbox, sorted by name, from the first
/// [`MAX_LISTED_SCRIPTS`] entries; and a warning for each executable entry that could not be read.
/// Files that are not executable are left out without a word. Blocking.
pub fn list_scripts(root: &Path) -> (Vec<ToolboxScript>, Vec<Warning>) {
    let dir = root.join(TOOLBOX_DIR);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    let mut scripts = Vec::new();
    let mut warnings = Vec::new();
    for name in names.into_iter().take(MAX_LISTED_SCRIPTS) {
        match read_script(root, &name) {
            Ok(script) => scripts.push(script),
            Err(ToolboxError::NotFound { .. }) => {}
            Err(error) => {
                warnings.push(Warning::new(error.code(), error.to_string()).at(&dir.join(&name)))
            }
        }
    }
    (scripts, warnings)
}

#[cfg(unix)]
fn is_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_metadata: &std::fs::Metadata) -> bool {
    true
}

#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.len() == b.len()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn script(root: &Path, name: &str, text: &str, mode: u32) -> PathBuf {
        let path = root.join(TOOLBOX_DIR).join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn names_are_one_file_in_the_toolbox() {
        assert_eq!(script_name("info.sh"), Some("info.sh"));
        assert_eq!(script_name(" .recode/toolbox/info.sh "), Some("info.sh"));
        for bad in ["", "../info.sh", "a/b", "/etc/passwd", ".", "..", "a\nb"] {
            assert_eq!(script_name(bad), None, "{bad:?}");
        }
        assert_eq!(script_name(&"a".repeat(129)), None);
    }

    #[test]
    fn a_script_is_read_whole_and_only_when_it_is_a_plain_executable() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        script(root, "info.sh", "#!/bin/sh\necho hi\n", 0o755);
        script(root, "notes.txt", "not a tool", 0o644);
        std::fs::write(root.join("outside.sh"), "#!/bin/sh\n").unwrap();
        symlink(
            root.join("outside.sh"),
            root.join(TOOLBOX_DIR).join("link.sh"),
        )
        .unwrap();

        let read = read_script(root, ".recode/toolbox/info.sh").unwrap();
        assert_eq!(read.relative, ".recode/toolbox/info.sh");
        assert_eq!(read.contents, b"#!/bin/sh\necho hi\n");
        let code = |name: &str| read_script(root, name).unwrap_err().code();
        assert_eq!(code("notes.txt"), "toolbox_not_found");
        assert_eq!(code("missing.sh"), "toolbox_not_found");
        assert_eq!(code("link.sh"), "toolbox_linked");
        assert_eq!(code("../outside.sh"), "toolbox_bad_name");

        let (scripts, warnings) = list_scripts(root);
        let names: Vec<&str> = scripts.iter().map(|script| script.name.as_str()).collect();
        assert_eq!(names, ["info.sh"]);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code, "toolbox_linked");
    }

    #[test]
    fn a_toolbox_reached_through_a_link_or_too_large_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let elsewhere = temp.path().join("elsewhere");
        script(&elsewhere, "info.sh", "#!/bin/sh\n", 0o755);
        let root = temp.path().join("project");
        std::fs::create_dir_all(root.join(".recode")).unwrap();
        symlink(elsewhere.join(TOOLBOX_DIR), root.join(TOOLBOX_DIR)).unwrap();
        assert_eq!(
            read_script(&root, "info.sh").unwrap_err().code(),
            "toolbox_linked"
        );

        let big = temp.path().join("big");
        let body = "#".repeat(usize::try_from(MAX_SCRIPT_BYTES).unwrap() + 1);
        script(&big, "big.sh", &body, 0o755);
        assert_eq!(
            read_script(&big, "big.sh").unwrap_err().code(),
            "toolbox_too_large"
        );
    }
}
