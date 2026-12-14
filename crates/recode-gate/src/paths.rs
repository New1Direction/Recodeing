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

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::path::{Component, MAIN_SEPARATOR, MAIN_SEPARATOR_STR, Path, PathBuf};
use std::sync::RwLock;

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
    let joined = absolute(path, cwd);
    NormalPath {
        lexical: lexical_from_absolute(&joined),
        resolved: resolve(&joined),
    }
}

/// Directory-cached path normalizer for single-walk / single-tool use.
///
/// Produces the exact same [`NormalPath`] as [`normalize`], while caching verified existing
/// directory resolutions so walking a large tree needs at most one `lstat` per file instead of
/// one per ancestor component.
pub struct PathNormalizer {
    cwd: PathBuf,
    cwd_lexical: PathBuf,
    dirs: RwLock<HashMap<PathBuf, PathBuf>>,
}

const MAX_CACHED_DIRS: usize = 16_384;

impl PathNormalizer {
    /// Create a cached normalizer anchored at `cwd`.
    pub fn new(cwd: &Path) -> Self {
        let cwd_lexical = lexical_absolute(cwd, Path::new(MAIN_SEPARATOR_STR));
        let mut map = HashMap::new();
        if cwd.is_absolute() && is_clean_absolute(&cwd_lexical) {
            let resolved = resolve(&cwd_lexical);
            if fs::symlink_metadata(&resolved)
                .map(|m| m.file_type().is_dir())
                .unwrap_or(false)
            {
                map.insert(cwd_lexical.clone(), resolved);
            }
        }
        Self {
            cwd: cwd.to_path_buf(),
            cwd_lexical,
            dirs: RwLock::new(map),
        }
    }

    /// Normalize `path` relative to the configured `cwd`, reusing cached directory resolutions.
    pub fn normalize(&self, path: &Path) -> NormalPath {
        if let Some(fast) = self.try_normalize_cached(path) {
            return fast;
        }
        normalize(path, &self.cwd)
    }

    fn try_normalize_cached(&self, path: &Path) -> Option<NormalPath> {
        let abs: Cow<'_, Path> = if path.is_absolute() {
            if !is_clean_absolute(path) {
                return None;
            }
            Cow::Borrowed(path)
        } else {
            if path.as_os_str().is_empty() || !is_clean_relative(path) {
                return None;
            }
            Cow::Owned(self.cwd_lexical.join(path))
        };
        if let Ok(cache) = self.dirs.read()
            && let Some(resolved) = cache.get(abs.as_ref())
        {
            return Some(NormalPath {
                lexical: abs.into_owned(),
                resolved: resolved.clone(),
            });
        }
        let parent = abs.parent()?;
        let name = abs.file_name()?;
        let parent_resolved = self.resolve_dir_cached(parent)?;
        match fs::symlink_metadata(abs.as_ref()) {
            Ok(meta) if meta.file_type().is_symlink() => None,
            Ok(meta) => {
                let resolved = parent_resolved.join(name);
                if meta.file_type().is_dir()
                    && let Ok(mut cache) = self.dirs.write()
                    && cache.len() < MAX_CACHED_DIRS
                {
                    cache.insert(abs.to_path_buf(), resolved.clone());
                }
                Some(NormalPath {
                    lexical: abs.into_owned(),
                    resolved,
                })
            }
            Err(_) => {
                let resolved = parent_resolved.join(name);
                Some(NormalPath {
                    lexical: abs.into_owned(),
                    resolved,
                })
            }
        }
    }

    fn resolve_dir_cached(&self, dir: &Path) -> Option<PathBuf> {
        if let Ok(cache) = self.dirs.read()
            && let Some(resolved) = cache.get(dir)
        {
            return Some(resolved.clone());
        }
        if let Some(parent) = dir.parent()
            && let Some(name) = dir.file_name()
            && parent != dir
            && let Ok(cache) = self.dirs.read()
            && let Some(parent_resolved) = cache.get(parent)
        {
            let parent_resolved = parent_resolved.clone();
            drop(cache);
            if let Ok(meta) = fs::symlink_metadata(dir)
                && !meta.file_type().is_symlink()
                && meta.file_type().is_dir()
            {
                let resolved = parent_resolved.join(name);
                if let Ok(mut cache) = self.dirs.write()
                    && cache.len() < MAX_CACHED_DIRS
                {
                    cache.insert(dir.to_path_buf(), resolved.clone());
                }
                return Some(resolved);
            }
        }
        let resolved = resolve(dir);
        let meta = fs::symlink_metadata(&resolved).ok()?;
        if !meta.file_type().is_dir() {
            return None;
        }
        if let Ok(mut cache) = self.dirs.write()
            && cache.len() < MAX_CACHED_DIRS
        {
            cache.insert(dir.to_path_buf(), resolved.clone());
        }
        Some(resolved)
    }
}

fn is_clean_absolute(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.is_empty() {
        return false;
    }
    let sep = MAIN_SEPARATOR as u8;
    if bytes.len() > 1 && bytes[bytes.len() - 1] == sep {
        return false;
    }
    if bytes.windows(2).any(|w| w[0] == sep && w[1] == sep) {
        return false;
    }
    path.components()
        .all(|c| !matches!(c, Component::CurDir | Component::ParentDir))
}

fn is_clean_relative(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    let sep = MAIN_SEPARATOR as u8;
    if bytes.last() == Some(&sep) || bytes.windows(2).any(|w| w[0] == sep && w[1] == sep) {
        return false;
    }
    path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn lexical_from_absolute(joined: &Path) -> PathBuf {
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
                out.push(&name);
                match fs::symlink_metadata(&out) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        hops += 1;
                        let target = if hops > MAX_SYMLINK_HOPS {
                            None
                        } else {
                            fs::read_link(&out).ok()
                        };
                        match target {
                            Some(target) => {
                                out.pop();
                                for step in steps(&target).into_iter().rev() {
                                    pending.push_front(step);
                                }
                            }
                            None => {
                                // A loop, or a link that cannot be read. Stop following and keep
                                // the name as written.
                                missing = 1;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(_) => {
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

    #[test]
    fn cached_normalizer_matches_uncached_across_edge_cases() {
        let dir = tempfile::tempdir().unwrap();
        let base = real(&dir);
        let root = base.join("proj");
        let outside = base.join("out");
        fs::create_dir_all(root.join("src/nested")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(root.join("src/nested/a.rs"), "fn a() {}").unwrap();
        fs::write(root.join("plain"), "x").unwrap();
        fs::write(outside.join("secret.txt"), "s").unwrap();
        symlink(&outside, root.join("link")).unwrap();
        symlink("../out/secret.txt", root.join("rel-link")).unwrap();

        let cached = PathNormalizer::new(&root);
        let inputs = [
            root.join("src"),
            root.join("src/nested"),
            root.join("src/nested/a.rs"),
            root.join("src/nested/missing.rs"),
            root.join("link/secret.txt"),
            root.join("link/../escaped.txt"),
            root.join("rel-link"),
            root.join("plain/child"),
            PathBuf::from("src/nested/a.rs"),
            PathBuf::from("src/../src/./nested/a.rs"),
            PathBuf::from("link/new-file"),
        ];
        for input in &inputs {
            assert_eq!(
                cached.normalize(input),
                normalize(input, &root),
                "mismatch for {}",
                input.display()
            );
        }

        // Benchmark parity across a deeper tree to verify cached speedup.
        let mut tree_files = Vec::new();
        for d in 0..20 {
            let sub = root.join(format!("pkg_{d}/a/b/c"));
            fs::create_dir_all(&sub).unwrap();
            for f in 0..25 {
                let p = sub.join(format!("file_{f}.rs"));
                fs::write(&p, "pub fn x() {}\n").unwrap();
                tree_files.push(p);
            }
        }
        let t0 = std::time::Instant::now();
        for p in &tree_files {
            let _ = normalize(p, &root);
        }
        let uncached_us = t0.elapsed().as_micros();
        let bench_cached = PathNormalizer::new(&root);
        let t1 = std::time::Instant::now();
        for p in &tree_files {
            let _ = bench_cached.normalize(p);
        }
        let cached_us = t1.elapsed().as_micros();
        eprintln!(
            "PathNormalizer benchmark (500 files, 4 levels deep): uncached={uncached_us}us cached={cached_us}us speedup={:.2}x",
            uncached_us as f64 / cached_us.max(1) as f64
        );
    }
}
