//! Path normalization and containment.
//!
//! The gate has to answer one question about every path a tool reports: is this inside a project
//! root, or not? A model can write the same file many ways (`a/../b`, through a symlink, in a
//! different letter case), so paths are put in one form before they are compared.
//!
//! [`normalize`] gives two forms of a path:
//!
//! - **lexical**: absolute, with `.` and `..` removed by text alone. Never touches the disk.
//! - **resolved**: what the kernel would open. Symlinks are followed for the part of the path
//!   that exists; the part that does not exist yet is kept as written. `..` is applied after the
//!   symlinks before it are followed, the way the kernel does it, so `link/../x` cannot be used to
//!   step out of a root.
//!
//! Disk use: one `lstat` per existing component, one `readlink` per symlink. Nothing is opened,
//! listed or walked. These calls block; the gate runs them on a blocking thread.
//!
//! Limits: names are compared by lower-casing on case-insensitive volumes, which does not cover
//! every Unicode folding and normalization rule a filesystem may apply. A volume mounted with
//! different case rules beneath the probed directory is not noticed.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, MAIN_SEPARATOR_STR, Path, PathBuf};

/// How many symlinks one path may pass through before the gate stops following them. The same
/// order of magnitude as the kernel's own limit.
const MAX_SYMLINK_HOPS: u32 = 40;

/// One path in both of its normal forms.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NormalPath {
    /// Absolute, `.` and `..` removed by text alone.
    pub lexical: PathBuf,
    /// Absolute, with symlinks followed for the part that exists on disk.
    pub resolved: PathBuf,
}

/// Make `path` absolute against `cwd` and remove `.` and `..` by text alone. `..` at the root
/// stays at the root. Does not touch the disk.
pub fn lexical_absolute(path: &Path, cwd: &Path) -> PathBuf {
    let joined = absolute(path, cwd);
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::Prefix(prefix) => out = PathBuf::from(prefix.as_os_str()),
            Component::RootDir => out.push(MAIN_SEPARATOR_STR),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => out.push(name),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(MAIN_SEPARATOR_STR);
    }
    out
}

/// Put `path` in both normal forms. `cwd` is used when `path` is relative and should itself be
/// absolute. Blocking: see the module docs for what it reads.
pub fn normalize(path: &Path, cwd: &Path) -> NormalPath {
    NormalPath {
        lexical: lexical_absolute(path, cwd),
        resolved: resolve(&absolute(path, cwd)),
    }
}

/// Whether `path` is `dir` or lies beneath it. Both should already be in the same normal form.
/// Comparison is by whole components, so `/a/bc` is not inside `/a/b`.
pub fn is_within(path: &Path, dir: &Path, case_insensitive: bool) -> bool {
    let mut rest = path.components();
    for wanted in dir.components() {
        match rest.next() {
            Some(found) if component_eq(found, wanted, case_insensitive) => {}
            _ => return false,
        }
    }
    true
}

/// Whether two normal paths name the same place.
pub fn same_path(a: &Path, b: &Path, case_insensitive: bool) -> bool {
    is_within(a, b, case_insensitive) && is_within(b, a, case_insensitive)
}

/// Find out whether the volume holding `dir` ignores letter case, by asking for `dir` under a
/// differently-cased name and checking that the same file answers. Returns `None` when `dir`
/// does not exist or its path has no letters to flip. Blocking: two `stat` calls.
pub fn probe_case_insensitive(dir: &Path) -> Option<bool> {
    let original = fs::metadata(dir).ok()?;
    let mut parts: Vec<OsString> = dir
        .components()
        .map(|c| c.as_os_str().to_os_string())
        .collect();
    let index = parts.iter().rposition(|part| {
        part.to_string_lossy()
            .chars()
            .any(|c| c.is_ascii_alphabetic())
    })?;
    let flipped: String = parts[index]
        .to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() {
                c.to_ascii_uppercase()
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    parts[index] = OsString::from(flipped);
    let mut other_path = PathBuf::new();
    for part in &parts {
        other_path.push(part);
    }
    match fs::metadata(&other_path) {
        Ok(other) => Some(same_file(&original, &other)),
        Err(_) => Some(false),
    }
}

/// What to assume when [`probe_case_insensitive`] cannot tell: the usual default of the
/// operating system this was built for.
pub fn default_case_insensitive() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

#[cfg(unix)]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(_a: &fs::Metadata, _b: &fs::Metadata) -> bool {
    // The differently-cased name exists. Without inode numbers that is the best evidence there is.
    true
}

fn absolute(path: &Path, cwd: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else if cwd.is_absolute() {
        cwd.join(path)
    } else {
        // A relative working directory should never reach the gate. Anchoring at the filesystem
        // root keeps the result absolute and outside every project root, which errs toward asking.
        Path::new(MAIN_SEPARATOR_STR).join(cwd).join(path)
    }
}

fn component_eq(a: Component<'_>, b: Component<'_>, case_insensitive: bool) -> bool {
    if a == b {
        return true;
    }
    case_insensitive
        && a.as_os_str().to_string_lossy().to_lowercase()
            == b.as_os_str().to_string_lossy().to_lowercase()
}

enum Step {
    Prefix(OsString),
    Root,
    Parent,
    Name(OsString),
}

fn steps(path: &Path) -> Vec<Step> {
    path.components()
        .filter_map(|component| match component {
            Component::Prefix(prefix) => Some(Step::Prefix(prefix.as_os_str().to_os_string())),
            Component::RootDir => Some(Step::Root),
            Component::CurDir => None,
            Component::ParentDir => Some(Step::Parent),
            Component::Normal(name) => Some(Step::Name(name.to_os_string())),
        })
        .collect()
}

/// Follow `path` the way the kernel would, as far as the disk goes.
fn resolve(path: &Path) -> PathBuf {
    let mut pending: VecDeque<Step> = steps(path).into();
    let mut out = PathBuf::new();
    // How many components at the end of `out` are known not to exist. While this is zero, `out`
    // is a real directory with no symlinks in it, and the next name is checked on disk.
    let mut missing: usize = 0;
    let mut hops: u32 = 0;

    while let Some(step) = pending.pop_front() {
        match step {
            Step::Prefix(prefix) => {
                out = PathBuf::from(prefix);
                missing = 0;
            }
            Step::Root => {
                // Keep a drive prefix if there is one; otherwise start again from the root. This
                // is also what happens when a symlink points at an absolute path.
                let prefix = out.components().next().and_then(|c| match c {
                    Component::Prefix(p) => Some(p.as_os_str().to_os_string()),
                    _ => None,
                });
                out = prefix.map(PathBuf::from).unwrap_or_default();
                out.push(MAIN_SEPARATOR_STR);
                missing = 0;
            }
            Step::Parent => {
                out.pop();
                missing = missing.saturating_sub(1);
            }
            Step::Name(name) => {
                if missing > 0 {
                    out.push(name);
                    missing += 1;
                    continue;
                }
                let candidate = out.join(&name);
                match fs::symlink_metadata(&candidate) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        hops += 1;
                        let target = if hops > MAX_SYMLINK_HOPS {
                            None
                        } else {
                            fs::read_link(&candidate).ok()
                        };
                        match target {
                            Some(target) => {
                                for step in steps(&target).into_iter().rev() {
                                    pending.push_front(step);
                                }
                            }
                            None => {
                                // A loop, or a link that cannot be read. Stop following and keep
                                // the name as written.
                                out = candidate;
                                missing = 1;
                            }
                        }
                    }
                    Ok(_) => out = candidate,
                    Err(_) => {
                        out = candidate;
                        missing = 1;
                    }
                }
            }
        }
    }
    if out.as_os_str().is_empty() {
        out.push(MAIN_SEPARATOR_STR);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn real(dir: &tempfile::TempDir) -> PathBuf {
        fs::canonicalize(dir.path()).unwrap()
    }

    #[test]
    fn lexical_table() {
        let cases: &[(&str, &str, &str)] = &[
            ("/a/b/c", "/cwd", "/a/b/c"),
            ("/a/./b/../c", "/cwd", "/a/c"),
            ("/a/b/../../..", "/cwd", "/"),
            ("/../../etc/passwd", "/cwd", "/etc/passwd"),
            ("x/y", "/cwd", "/cwd/x/y"),
            ("../x", "/cwd/sub", "/cwd/x"),
            ("./x/", "/cwd", "/cwd/x"),
            ("", "/cwd", "/cwd"),
            ("../../../../x", "/cwd", "/x"),
            ("x", "relative/cwd", "/relative/cwd/x"),
            ("/a//b///c", "/cwd", "/a/b/c"),
        ];
        for (path, cwd, want) in cases {
            assert_eq!(
                lexical_absolute(Path::new(path), Path::new(cwd)),
                PathBuf::from(want),
                "{path} in {cwd}"
            );
        }
    }

    #[test]
    fn containment_table() {
        let cases: &[(&str, &str, bool, bool)] = &[
            ("/w/app/src/a.rs", "/w/app", false, true),
            ("/w/app", "/w/app", false, true),
            ("/w/application/a", "/w/app", false, false),
            ("/w", "/w/app", false, false),
            ("/W/App/src", "/w/app", false, false),
            ("/W/App/src", "/w/app", true, true),
            ("/w/APP", "/w/app", true, true),
            ("/w/ÄPP/x", "/w/äpp", true, true),
            ("/elsewhere/app", "/w/app", true, false),
            ("/", "/", false, true),
            ("/anything", "/", false, true),
        ];
        for (path, dir, fold, want) in cases {
            assert_eq!(
                is_within(Path::new(path), Path::new(dir), *fold),
                *want,
                "{path} within {dir} (fold={fold})"
            );
        }
        assert!(same_path(Path::new("/A/b"), Path::new("/a/B"), true));
        assert!(!same_path(Path::new("/A/b"), Path::new("/a/B"), false));
        assert!(!same_path(Path::new("/a/b/c"), Path::new("/a/b"), true));
    }

    #[test]
    fn nonexistent_leaves_keep_their_names_under_a_resolved_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(&dir);
        fs::create_dir(root.join("src")).unwrap();

        let got = normalize(Path::new("src/new/deep/file.rs"), &root);
        assert_eq!(got.resolved, root.join("src/new/deep/file.rs"));
        assert_eq!(got.lexical, root.join("src/new/deep/file.rs"));

        // `..` out of a part that does not exist comes back to a part that does.
        let got = normalize(Path::new("src/ghost/../real.rs"), &root);
        assert_eq!(got.resolved, root.join("src/real.rs"));

        let got = normalize(Path::new("ghost/../../outside.txt"), &root);
        assert_eq!(got.resolved, root.parent().unwrap().join("outside.txt"));
        assert!(!is_within(&got.resolved, &root, false));
    }

    #[test]
    fn symlinks_out_of_the_root_are_followed() {
        let dir = tempfile::tempdir().unwrap();
        let base = real(&dir);
        let root = base.join("project");
        let outside = base.join("outside");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(outside.join("nested")).unwrap();
        fs::write(outside.join("secret.txt"), "s").unwrap();
        symlink(&outside, root.join("link")).unwrap();
        symlink("../outside/secret.txt", root.join("rel-link")).unwrap();
        symlink(root.join("src"), root.join("inside-link")).unwrap();

        // (path given, resolved form, inside the root?)
        let cases: Vec<(&str, PathBuf, bool)> = vec![
            ("src/a.rs", root.join("src/a.rs"), true),
            ("link/secret.txt", outside.join("secret.txt"), false),
            ("link/new-file", outside.join("new-file"), false),
            ("link/nested/../x", outside.join("x"), false),
            ("rel-link", outside.join("secret.txt"), false),
            ("inside-link/a.rs", root.join("src/a.rs"), true),
            // The kernel applies `..` after following the link, so this is NOT the project root.
            ("link/../escaped.txt", base.join("escaped.txt"), false),
            ("link/..", base.clone(), false),
            ("src/../src/./a.rs", root.join("src/a.rs"), true),
        ];
        for (given, resolved, inside) in cases {
            let got = normalize(Path::new(given), &root);
            assert_eq!(got.resolved, resolved, "{given}");
            assert_eq!(is_within(&got.resolved, &root, false), inside, "{given}");
        }

        // The lexical form does not know about the link. That is why both forms are kept.
        let got = normalize(Path::new("link/../escaped.txt"), &root);
        assert_eq!(got.lexical, root.join("escaped.txt"));
    }

    #[test]
    fn symlink_loops_end() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(&dir);
        symlink(root.join("b"), root.join("a")).unwrap();
        symlink(root.join("a"), root.join("b")).unwrap();
        let got = normalize(Path::new("a/file"), &root);
        assert!(got.resolved.starts_with(&root), "{:?}", got.resolved);
        assert!(got.resolved.ends_with("file"));
    }

    #[test]
    fn a_file_in_the_middle_of_a_path_does_not_break_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(&dir);
        fs::write(root.join("plain"), "x").unwrap();
        let got = normalize(Path::new("plain/child"), &root);
        assert_eq!(got.resolved, root.join("plain/child"));
    }

    #[test]
    fn case_probe_agrees_with_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(&dir);
        let lower = root.join("casecheck");
        fs::create_dir(&lower).unwrap();
        let folds = probe_case_insensitive(&lower).unwrap();
        let upper_exists = root.join("CASECHECK").exists();
        assert_eq!(folds, upper_exists);

        if folds {
            // On a case-insensitive volume a differently-cased path still lands in the root.
            let got = normalize(Path::new("CASECHECK/File.txt"), &root);
            assert!(is_within(&got.resolved, &lower, true));
            assert!(!is_within(&got.resolved, &lower, false));
        }
        assert_eq!(probe_case_insensitive(&root.join("missing")), None);
    }

    #[test]
    fn both_cases_existing_means_case_sensitive() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(&dir);
        fs::create_dir(root.join("probe")).unwrap();
        if fs::create_dir(root.join("PROBE")).is_ok() {
            // Only possible on a case-sensitive volume.
            assert_eq!(probe_case_insensitive(&root.join("probe")), Some(false));
        }
    }
}
