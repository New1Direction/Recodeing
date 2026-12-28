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
    recode_tools::check_in_place(project)?;
    let mut current = project.to_path_buf();
    let mut shown = PathBuf::new();
    for part in normal_components(relative)? {
        current.push(part);
        shown.push(part);
        match refuse_symlink(&current, &shown)? {
            Some(meta) if meta.is_dir() => {}
            Some(_) => return Err(format!("`{}` is not a directory.", shown.display())),
            None => match fs::create_dir(&current) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    match refuse_symlink(&current, &shown)? {
                        Some(meta) if meta.is_dir() => {}
                        _ => return Err(format!("`{}` is not a directory.", shown.display())),
                    }
                }
                Err(error) => {
                    return Err(format!("Could not create `{}`: {error}", shown.display()));
                }
            },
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
    recode_tools::check_in_place(project)?;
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
    recode_tools::check_in_place(project)?;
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

pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let mut out = String::new();
    for (idx, ch) in trimmed.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Match a saved take's `project_root` or `cwd` against a pre-canonicalized target path,
/// avoiding redundant `fs::canonicalize` syscalls via string fast-path and per-request cache.
pub(crate) fn project_matches_canonical(
    project_root: &str,
    cwd: &str,
    target: &Path,
    canon_cache: &mut std::collections::HashMap<String, PathBuf>,
) -> bool {
    let target_str = target.to_str();
    for candidate in [project_root, cwd] {
        if target_str.is_some_and(|s| s == candidate) {
            return true;
        }
        let resolved = canon_cache.entry(candidate.to_owned()).or_insert_with(|| {
            let p = PathBuf::from(candidate);
            std::fs::canonicalize(&p).unwrap_or(p)
        });
        if resolved.as_path() == target {
            return true;
        }
    }
    false
}

/// The newest `limit` conversations of the project in `target`, which is canonical. Folders are
/// compared as the file system resolves them.
pub(crate) fn takes_of_project(
    store: &recode_store::Store,
    target: &Path,
    limit: usize,
) -> recode_store::Result<Vec<recode_store::Take>> {
    let mut seen_paths = std::collections::HashMap::new();
    store.saved_conversations(limit, |take| {
        project_matches_canonical(&take.project_root, &take.cwd, target, &mut seen_paths)
    })
}

/// Cache `extract_receipt(messages).verified_pass` per `(take_id, updated_ms)` so polling
/// `GET /api/traces/vault` never deserializes 500 unchanged conversation histories on every tick.
pub(crate) fn cached_take_verified_pass(
    store: &recode_store::Store,
    take: &recode_store::Take,
) -> bool {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    const MAX_ENTRIES: usize = 2_048;
    static CACHE: OnceLock<Mutex<HashMap<String, (u64, bool)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(&(cached_updated, verified)) = guard.get(take.id.as_str())
        && cached_updated == take.updated_ms
    {
        return verified;
    }
    let verified = store
        .messages(&take.id)
        .map(|msgs| {
            let raw: Vec<recode_core::Message> = msgs.into_iter().map(|s| s.message).collect();
            recode_tape::receipt::extract_receipt(&raw).verified_pass
        })
        .unwrap_or(false);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_ENTRIES && !guard.contains_key(take.id.as_str()) {
            guard.clear();
        }
        guard.insert(take.id.as_str().to_owned(), (take.updated_ms, verified));
    }
    verified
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

    /// A command can have moved it away, where the sandbox cannot keep it in place.
    #[test]
    fn a_replaced_project_is_not_written_to() {
        let (temp, root, outside) = project();
        fs::rename(&root, temp.path().join("moved")).unwrap();
        symlink(&outside, &root).unwrap();
        assert!(write_project_file(&root, Path::new("a.txt"), b"a").is_err());
        assert!(create_new_project_file(&root, Path::new("b.txt"), b"b", 0o644).is_err());
        assert!(create_project_dir(&root, Path::new("c")).is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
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

    #[test]
    fn concurrent_create_project_dir_handles_already_exists() {
        use std::sync::{Arc, Barrier};
        let (_temp, root, _outside) = project();
        let barrier = Arc::new(Barrier::new(8));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let root = root.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                create_project_dir(&root, Path::new("recode-orbs/nested"))
            }));
        }
        for handle in handles {
            let created = handle.join().unwrap().unwrap();
            assert_eq!(created, root.join("recode-orbs/nested"));
        }
    }

    #[test]
    fn a_projects_conversations_are_found_behind_any_number_of_others() {
        let (temp, root, _outside) = project();
        let root = root.canonicalize().unwrap();
        let link = temp.path().join("link");
        symlink(&root, &link).unwrap();
        let store = recode_store::Store::open(temp.path().join("recode.db")).unwrap();
        let add = |folder: &Path| {
            let folder = folder.display().to_string();
            let model = recode_core::ModelRef::new("anthropic", "test-model");
            let take = recode_store::NewTake::new(&folder, &folder, Default::default(), model);
            let id = store.create_take(&take).unwrap().id;
            let message = recode_core::Message::user("hello");
            store.append_message(&id, &message).unwrap();
            id
        };
        // The first two reads of the listing find only the newest one.
        let mut own = vec![add(&root)];
        // Those of the same millisecond have no order.
        std::thread::sleep(std::time::Duration::from_millis(2));
        own.push(add(&link));
        for _ in 0..2_600 {
            add(Path::new("/elsewhere"));
        }
        own.push(add(&root));
        own.reverse();
        let found = |limit| -> Vec<_> {
            let takes = takes_of_project(&store, &root, limit).unwrap();
            takes.into_iter().map(|take| take.id).collect()
        };
        assert_eq!(found(50), own);
        assert_eq!(found(2), own[..2]);
    }
}
