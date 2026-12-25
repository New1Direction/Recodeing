//! Small file-system helpers shared by charts, riffs and presets. Everything here blocks.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Resolve `.` and `..` by looking at the path only. Nothing on disk is consulted, so symlinks
/// are not followed and the path need not exist.
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let popped =
                    matches!(out.components().next_back(), Some(Component::Normal(_))) && out.pop();
                if !popped && !out.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The real path with symlinks resolved, or the normalized path when the file is not there.
pub(crate) fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| normalize(path))
}

/// Expand a leading `~` or `~/` to `home`. `~name` forms are not supported and give `None`.
pub(crate) fn expand_home(text: &str, home: &Path) -> Option<PathBuf> {
    if text == "~" {
        return Some(home.to_path_buf());
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return Some(home.join(rest));
    }
    if text.starts_with('~') {
        return None;
    }
    Some(PathBuf::from(text))
}

/// A relative path written with `/` between its parts, whatever the platform.
pub(crate) fn slash_path(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Why a file could not be used as text.
pub(crate) enum ReadError {
    Io(std::io::Error),
    /// The bytes are not UTF-8, or hold a NUL: a binary file.
    NotText,
}

/// A text file, possibly cut short.
pub(crate) struct TextFile {
    pub text: String,
    /// Size of the whole file on disk.
    pub bytes: u64,
    /// The file is longer than the cap and `text` is only its beginning.
    pub truncated: bool,
}

/// Read at most `cap` bytes of a UTF-8 text file. A cut never lands inside a character, and
/// falls back to the end of the last whole line when one ends close to the cap.
///
/// Only a regular file is opened. A missing file gives `Io` with `ErrorKind::NotFound`; a
/// directory, a named pipe or a device gives `Io` without being opened, because opening a pipe
/// blocks until somebody writes to it and reading `/dev/zero` never ends.
pub(crate) fn read_text(path: &Path, cap: u64) -> Result<TextFile, ReadError> {
    let before = std::fs::metadata(path).map_err(ReadError::Io)?;
    if !before.is_file() {
        return Err(ReadError::Io(std::io::Error::other("not a regular file")));
    }
    let file = std::fs::File::open(path).map_err(ReadError::Io)?;
    let metadata = file.metadata().map_err(ReadError::Io)?;
    if !metadata.is_file() {
        return Err(ReadError::Io(std::io::Error::other("not a regular file")));
    }
    let mut buffer = Vec::new();
    file.take(cap.saturating_add(1))
        .read_to_end(&mut buffer)
        .map_err(ReadError::Io)?;
    let truncated = buffer.len() as u64 > cap;
    if truncated {
        buffer.truncate(usize::try_from(cap).unwrap_or(usize::MAX));
    }
    if buffer.contains(&0) {
        return Err(ReadError::NotText);
    }
    let mut text = match String::from_utf8(buffer) {
        Ok(text) => text,
        Err(error) => {
            let utf8 = error.utf8_error();
            // An incomplete character at the very end is the cut, not bad data.
            if !(truncated && utf8.error_len().is_none()) {
                return Err(ReadError::NotText);
            }
            let valid = utf8.valid_up_to();
            let mut bytes = error.into_bytes();
            bytes.truncate(valid);
            // `valid_up_to` bytes were just checked to be UTF-8.
            String::from_utf8(bytes).map_err(|_| ReadError::NotText)?
        }
    };
    if truncated
        && let Some(newline) = text.rfind('\n')
        && text.len() - newline <= 1024
    {
        text.truncate(newline + 1);
    }
    Ok(TextFile {
        text,
        bytes: metadata.len(),
        truncated,
    })
}

/// The result of [`walk_files`].
pub(crate) struct Walk {
    /// Files found, as paths relative to the root, sorted.
    pub files: Vec<PathBuf>,
    /// The walk stopped early because it had looked at `max_entries` entries.
    pub truncated: bool,
}

/// List the files under `root`, at most `max_depth` levels down (`1` is the root's own files),
/// looking at no more than `max_entries` directory entries. Directories whose name `skip_dir`
/// accepts are not entered. Symlinks are followed; a directory is never entered twice.
pub(crate) fn walk_files(
    root: &Path,
    max_depth: usize,
    max_entries: usize,
    skip_dir: &dyn Fn(&str) -> bool,
) -> Walk {
    let mut files = Vec::new();
    let mut truncated = false;
    let mut visited = HashSet::new();
    let mut seen_entries = 0usize;
    // (directory, its path relative to the root, its depth)
    let mut stack = vec![(root.to_path_buf(), PathBuf::new(), 1usize)];
    visited.insert(canonical(root));
    'walk: while let Some((dir, relative, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        // The type comes with the listing, so only a symlink needs a look at what it points to.
        let mut names: Vec<_> = entries
            .filter_map(Result::ok)
            .map(|entry| (entry.file_name(), entry.file_type().ok()))
            .collect();
        names.sort_by(|left, right| left.0.cmp(&right.0));
        let mut subdirs = Vec::new();
        for (name, listed) in names {
            seen_entries += 1;
            if seen_entries > max_entries {
                truncated = true;
                break 'walk;
            }
            let path = dir.join(&name);
            let kind = match listed {
                Some(kind) if !kind.is_symlink() => kind,
                _ => match std::fs::metadata(&path) {
                    Ok(metadata) => metadata.file_type(),
                    Err(_) => continue,
                },
            };
            if kind.is_file() {
                files.push(relative.join(&name));
            } else if kind.is_dir()
                && depth < max_depth
                && !skip_dir(&name.to_string_lossy())
                && visited.insert(canonical(&path))
            {
                subdirs.push((path, relative.join(&name), depth + 1));
            }
        }
        // Reverse so the stack pops them in name order.
        stack.extend(subdirs.into_iter().rev());
    }
    files.sort();
    Walk { files, truncated }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_resolves_dots() {
        assert_eq!(normalize(Path::new("/a/./b/../c")), PathBuf::from("/a/c"));
        assert_eq!(normalize(Path::new("/../a")), PathBuf::from("/a"));
        assert_eq!(normalize(Path::new("a/../../b")), PathBuf::from("../b"));
        assert_eq!(normalize(Path::new("../../x")), PathBuf::from("../../x"));
    }

    #[test]
    fn home_expansion() {
        let home = Path::new("/h");
        assert_eq!(expand_home("~", home), Some(PathBuf::from("/h")));
        assert_eq!(expand_home("~/a/b", home), Some(PathBuf::from("/h/a/b")));
        assert_eq!(expand_home("~bob/a", home), None);
        assert_eq!(expand_home("x/y", home), Some(PathBuf::from("x/y")));
    }

    #[test]
    fn read_text_cuts_at_a_character_and_rejects_binary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.txt");
        std::fs::write(&path, "ab€").unwrap(); // 2 + 3 bytes
        let cut = read_text(&path, 3).ok().unwrap();
        assert_eq!(cut.text, "ab");
        assert!(cut.truncated);
        assert_eq!(cut.bytes, 5);
        let whole = read_text(&path, 5).ok().unwrap();
        assert_eq!(whole.text, "ab€");
        assert!(!whole.truncated);

        std::fs::write(&path, [b'a', 0, b'b']).unwrap();
        assert!(matches!(read_text(&path, 10), Err(ReadError::NotText)));
        std::fs::write(&path, [0xFF, 0xFE, b'a']).unwrap();
        assert!(matches!(read_text(&path, 10), Err(ReadError::NotText)));
        assert!(matches!(
            read_text(&dir.path().join("missing"), 10),
            Err(ReadError::Io(_))
        ));
    }

    #[test]
    fn read_text_prefers_a_line_end_near_the_cut() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.txt");
        std::fs::write(&path, "line one\nline two\nline three\n").unwrap();
        let cut = read_text(&path, 12).ok().unwrap();
        assert_eq!(cut.text, "line one\n");
    }

    #[test]
    fn walk_is_sorted_bounded_and_skips() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("b/deep/deeper")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
        std::fs::write(root.join("z.md"), "").unwrap();
        std::fs::write(root.join("a.md"), "").unwrap();
        std::fs::write(root.join("b/c.md"), "").unwrap();
        std::fs::write(root.join("b/deep/d.md"), "").unwrap();
        std::fs::write(root.join("b/deep/deeper/e.md"), "").unwrap();
        std::fs::write(root.join("node_modules/x/f.md"), "").unwrap();

        let skip = |name: &str| name == "node_modules";
        let all = walk_files(root, 10, 1000, &skip);
        let names: Vec<String> = all.files.iter().map(|p| slash_path(p)).collect();
        assert_eq!(
            names,
            [
                "a.md",
                "b/c.md",
                "b/deep/d.md",
                "b/deep/deeper/e.md",
                "z.md"
            ]
        );
        assert!(!all.truncated);

        let shallow = walk_files(root, 2, 1000, &skip);
        let names: Vec<String> = shallow.files.iter().map(|p| slash_path(p)).collect();
        assert_eq!(names, ["a.md", "b/c.md", "z.md"]);

        let tiny = walk_files(root, 10, 2, &skip);
        assert!(tiny.truncated);
    }
}
