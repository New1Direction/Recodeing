//! Descriptor-pinned read-only directory handles for Git checkout operations.
//!
//! Holds an open directory descriptor (`O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW` along every
//! non-root component) so host Git commands run in the exact directory inode that was verified,
//! and admin/worktree files (`gitdir`, `commondir`, `index`, `locked`, `HEAD`) are opened without
//! following symlinks.

#[cfg(unix)]
use rustix::fs::{Mode, OFlags, openat};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
#[cfg(unix)]
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};

/// Stable directory identity for comparing pinned directories without relying on paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirId {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(not(unix))]
    path: PathBuf,
}

impl DirId {
    /// Directory identity of `path` following ancestor symlinks (caller must verify leaf is not a symlink).
    pub(crate) fn of_path(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = fs::metadata(path)?;
            Ok(Self {
                dev: meta.dev(),
                ino: meta.ino(),
            })
        }
        #[cfg(not(unix))]
        Ok(Self {
            path: fs::canonicalize(path)?,
        })
    }
}

/// A pinned directory handle whose path was checked to contain no symlinks (except OS top-level
/// links under `/`, such as `/tmp -> /private/tmp` on macOS).
#[derive(Debug)]
#[must_use = "a directory is pinned only while this handle is alive"]
pub(crate) struct PinnedDir {
    path: PathBuf,
    real: PathBuf,
    name: PathBuf,
    #[cfg(unix)]
    open: File,
}

impl PinnedDir {
    /// Opens `folder`, refusing if any non-top-level component is a symlink.
    pub(crate) fn open(folder: &Path) -> Result<Self, PinError> {
        check_in_place(folder)?;
        let real = with_real_top(folder).map_err(|why| PinError::Io {
            path: folder.to_path_buf(),
            why,
        })?;
        #[cfg(unix)]
        {
            let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY;
            let open = File::from(open_folder(&real, flags).map_err(|err| match err {
                rustix::io::Errno::LOOP => PinError::Replaced(folder.to_path_buf()),
                other => PinError::Io {
                    path: folder.to_path_buf(),
                    why: other.into(),
                },
            })?);
            let name = name_of(&open, &real);
            Ok(Self {
                path: folder.to_path_buf(),
                real,
                name,
                open,
            })
        }
        #[cfg(not(unix))]
        Ok(Self {
            path: folder.to_path_buf(),
            name: real.clone(),
            real,
        })
    }

    /// Opens a direct child directory `child` inside `self` with `O_NOFOLLOW | O_DIRECTORY`.
    pub(crate) fn open_child_dir(&self, child: &OsStr) -> Result<Self, PinError> {
        let mut comps = Path::new(child).components();
        let Some(Component::Normal(part)) = comps.next() else {
            return Err(PinError::Io {
                path: self.path.join(child),
                why: io::Error::new(ErrorKind::InvalidInput, "invalid directory entry name"),
            });
        };
        if comps.next().is_some() {
            return Err(PinError::Io {
                path: self.path.join(child),
                why: io::Error::new(ErrorKind::InvalidInput, "nested child name not allowed"),
            });
        }
        let child_path = self.path.join(part);
        let child_real = self.real.join(part);
        #[cfg(unix)]
        {
            let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
            let open = File::from(openat(&self.open, part, flags, Mode::empty()).map_err(
                |err| match err {
                    rustix::io::Errno::LOOP => PinError::Replaced(child_path.clone()),
                    other => PinError::Io {
                        path: child_path.clone(),
                        why: other.into(),
                    },
                },
            )?);
            let name = name_of(&open, &child_real);
            Ok(Self {
                path: child_path,
                real: child_real,
                name,
                open,
            })
        }
        #[cfg(not(unix))]
        {
            let meta = fs::symlink_metadata(&child_real).map_err(|why| PinError::Io {
                path: child_path.clone(),
                why,
            })?;
            if meta.file_type().is_symlink() {
                return Err(PinError::Replaced(child_path));
            }
            if !meta.is_dir() {
                return Err(PinError::Io {
                    path: child_path,
                    why: io::Error::new(ErrorKind::NotADirectory, "not a directory"),
                });
            }
            Ok(Self {
                path: child_path,
                name: child_real.clone(),
                real: child_real,
            })
        }
    }

    /// Opens a relative directory path inside `self` step-by-step without following any symlink.
    pub(crate) fn open_dir_rel(&self, rel: &Path) -> Result<Self, PinError> {
        let mut parts = Vec::new();
        for comp in rel.components() {
            match comp {
                Component::Normal(part) => parts.push(part),
                Component::CurDir => {}
                _ => {
                    return Err(PinError::Io {
                        path: self.path.join(rel),
                        why: io::Error::new(ErrorKind::InvalidInput, "invalid relative directory"),
                    });
                }
            }
        }
        if parts.is_empty() {
            return self.try_clone();
        }
        let mut cur = self.open_child_dir(parts[0])?;
        for part in &parts[1..] {
            cur = cur.open_child_dir(part)?;
        }
        Ok(cur)
    }

    /// Opens a regular file inside `self` without following symlinks or blocking on FIFOs.
    pub(crate) fn open_file(&self, rel: &Path) -> io::Result<File> {
        let invalid = || io::Error::new(ErrorKind::InvalidInput, "not a regular file inside dir");
        let mut parts = Vec::new();
        for comp in rel.components() {
            match comp {
                Component::Normal(part) => parts.push(part),
                Component::CurDir => {}
                _ => return Err(invalid()),
            }
        }
        let Some((leaf, parents)) = parts.split_last() else {
            return Err(invalid());
        };
        #[cfg(unix)]
        {
            let mut dir = OwnedFd::from(self.open.try_clone()?);
            let dir_flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
            for part in parents {
                dir = openat(&dir, *part, dir_flags, Mode::empty())?;
            }
            let file_flags = OFlags::RDONLY
                | OFlags::CLOEXEC
                | OFlags::NOFOLLOW
                | OFlags::NONBLOCK
                | OFlags::NOCTTY;
            let file = File::from(openat(&dir, *leaf, file_flags, Mode::empty())?);
            if !file.metadata()?.is_file() {
                return Err(invalid());
            }
            Ok(file)
        }
        #[cfg(not(unix))]
        {
            let mut full = self.real.clone();
            for part in parents {
                full.push(part);
                if fs::symlink_metadata(&full)?.file_type().is_symlink() {
                    return Err(invalid());
                }
            }
            full.push(leaf);
            let meta = fs::symlink_metadata(&full)?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(invalid());
            }
            File::open(full)
        }
    }

    /// Reads up to `max_bytes` from a regular file inside `self` without following symlinks.
    pub(crate) fn read_file_bounded(&self, rel: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
        let file = self.open_file(rel)?;
        let mut out = Vec::new();
        let limit = u64::try_from(max_bytes)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        file.take(limit).read_to_end(&mut out)?;
        if out.len() > max_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "git metadata file exceeds size limit",
            ));
        }
        Ok(out)
    }

    /// Clones this pinned handle without re-walking the path.
    pub(crate) fn try_clone(&self) -> Result<Self, PinError> {
        #[cfg(unix)]
        {
            let open = self.open.try_clone().map_err(|why| PinError::Io {
                path: self.path.clone(),
                why,
            })?;
            let name = name_of(&open, &self.real);
            Ok(Self {
                path: self.path.clone(),
                real: self.real.clone(),
                name,
                open,
            })
        }
        #[cfg(not(unix))]
        Ok(Self {
            path: self.path.clone(),
            real: self.real.clone(),
            name: self.name.clone(),
        })
    }

    /// Stable identity of the pinned directory.
    pub(crate) fn identity(&self) -> io::Result<DirId> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = self.open.metadata()?;
            Ok(DirId {
                dev: meta.dev(),
                ino: meta.ino(),
            })
        }
        #[cfg(not(unix))]
        Ok(DirId {
            path: fs::canonicalize(&self.real)?,
        })
    }

    /// Caller-supplied path (for user-facing messages).
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Symlink-free real path (safe to pass as `--git-dir` / `GIT_DIR` argument to child processes,
    /// unlike `/proc/self/fd/N` which closes on `execve` due to `O_CLOEXEC`).
    pub(crate) fn real_path(&self) -> &Path {
        &self.real
    }
}

impl AsRef<Path> for PinnedDir {
    fn as_ref(&self) -> &Path {
        &self.name
    }
}

/// Internal error returned by [`PinnedDir`].
#[derive(Debug)]
pub(crate) enum PinError {
    Replaced(PathBuf),
    Io { path: PathBuf, why: io::Error },
}

/// Refuses a path if any non-top-level component is a symlink.
pub(crate) fn check_in_place(root: &Path) -> Result<(), PinError> {
    let mut place = PathBuf::new();
    for part in root.components() {
        place.push(part);
        if place.parent() == Some(Path::new("/")) {
            continue;
        }
        match fs::symlink_metadata(&place) {
            Ok(found) if found.is_symlink() => return Err(PinError::Replaced(place)),
            Ok(_) => {}
            Err(why) => return Err(PinError::Io { path: place, why }),
        }
    }
    Ok(())
}

/// Resolves an OS top-level symlink under `/` (such as `/tmp -> /private/tmp` on macOS) and no other.
pub(crate) fn with_real_top(root: &Path) -> io::Result<PathBuf> {
    if !root.is_absolute() {
        return Ok(root.to_path_buf());
    }
    let mut parts = root.components();
    let top: PathBuf = parts.by_ref().take(2).collect();
    Ok(top.canonicalize()?.join(parts.as_path()))
}

/// Lexically normalizes `.` and `..` without touching the filesystem. Returns `None` if `..`
/// would climb past root.
pub(crate) fn normalize_lexical(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
        }
    }
    Some(out)
}

#[cfg(target_vendor = "apple")]
fn open_folder(path: &Path, flags: OFlags) -> rustix::io::Result<OwnedFd> {
    rustix::fs::open(path, flags | OFlags::NOFOLLOW_ANY, Mode::empty())
}

#[cfg(all(unix, not(target_vendor = "apple")))]
fn open_folder(path: &Path, flags: OFlags) -> rustix::io::Result<OwnedFd> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{CWD, ResolveFlags, openat2};
        use rustix::io::Errno;
        match openat2(CWD, path, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS) {
            Err(Errno::NOSYS | Errno::PERM) => {}
            opened => return opened,
        }
    }
    rustix::fs::open(path, flags | OFlags::NOFOLLOW, Mode::empty())
}

#[cfg(target_vendor = "apple")]
fn name_of(open: &File, path: &Path) -> PathBuf {
    use std::os::unix::fs::MetadataExt;
    let number = open
        .metadata()
        .map(|folder| PathBuf::from(format!("/.vol/{}/{}", folder.dev(), folder.ino())));
    match number {
        Ok(number) if leads_to(&number, open) => through_no_link(&number),
        _ => through_no_link(path),
    }
}

#[cfg(target_vendor = "apple")]
fn through_no_link(path: &Path) -> PathBuf {
    let is_known = Path::new("/.nofollow/").exists();
    let mut name = std::ffi::OsString::from(if is_known { "/.nofollow" } else { "" });
    name.push(path);
    name.into()
}

#[cfg(all(unix, not(target_vendor = "apple")))]
fn name_of(open: &File, path: &Path) -> PathBuf {
    use std::os::fd::AsRawFd;
    let name = PathBuf::from(format!("/proc/self/fd/{}", open.as_raw_fd()));
    match leads_to(&name, open) {
        true => name,
        false => path.to_path_buf(),
    }
}

#[cfg(unix)]
fn leads_to(name: &Path, open: &File) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(found), Ok(folder)) = (fs::metadata(name), open.metadata()) else {
        return false;
    };
    (found.dev(), found.ino()) == (folder.dev(), folder.ino())
}
