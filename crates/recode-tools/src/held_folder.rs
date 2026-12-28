//! A folder that a program is started in, held so that it stays the one that was looked at.
//!
//! The folder of a run can lie where the commands of another one may write: a worktree in a project, or one in a folder
//! for temporary files. They can put a link in its place, and what Recodeing starts there itself is in no sandbox. A
//! look before the start leaves a moment for that. A folder that is open stays the same one, and there is a name that
//! leads to it whatever is at its path by then.
//!
//! macOS goes by such a name in two steps: it turns the number of the folder into the path of that moment, and then
//! goes along that path. A link that is put there in between would be followed, so the name starts with the word for
//! "follow no link". Where no number leads to the folder, as on an exFAT disk, the word stands before the usual path.
//!
//! # Limits
//!
//! - The name is for where a program starts ([`std::process::Command::current_dir`]) and for this process. As an
//!   argument it says nothing to another program.
//! - What is in the folder can change as before. On macOS a link in it is not followed either.
//! - An older macOS does not know the word, and a link that is put there between the two steps is followed.
//! - The word says nothing about a folder that is no link. On macOS one that is put there between the two steps is
//!   taken for this one by a path that goes on from the name. Where no number leads to the folder, that is so at any time,
//!   and for a program that starts there too.
//! - Where a system has no such name at all, the usual path is used. Then there is only the look before the start.

use crate::files::project_path::{PathRefused, check_in_place, with_real_top};
#[cfg(unix)]
use crate::page_files::{open_folder, open_inside};
#[cfg(unix)]
use rustix::fs::{Mode, OFlags};
use std::ffi::OsStr;
use std::fs::File;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

/// A folder that nothing can take the place of while this is there.
#[derive(Debug)]
#[must_use = "a folder is held only as long as this is there"]
pub struct HeldFolder {
    path: PathBuf,
    /// What leads to it, whatever is at its path.
    name: PathBuf,
    #[cfg(unix)]
    open: File,
}

impl HeldFolder {
    /// Holds `folder`, which has to be resolved: it is refused when a link took its place since, or that of one above it.
    pub fn open(folder: &Path) -> Result<HeldFolder, PathRefused> {
        check_in_place(folder)?;
        let unknown = |why| PathRefused::Unknown {
            path: folder.to_path_buf(),
            why,
        };
        let real = with_real_top(folder).map_err(unknown)?;
        #[cfg(unix)]
        {
            let how = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY;
            let open = File::from(open_folder(&real, how).map_err(|error| match error {
                // It was put there just now.
                rustix::io::Errno::LOOP => PathRefused::Replaced(folder.to_path_buf()),
                error => unknown(error.into()),
            })?);
            Ok(HeldFolder {
                path: folder.to_path_buf(),
                name: name_of(&open, &real),
                open,
            })
        }
        #[cfg(not(unix))]
        Ok(HeldFolder {
            path: folder.to_path_buf(),
            name: real,
        })
    }

    /// Opens the regular file `inside` it. A link is not followed, wherever on the way it is.
    pub fn open_file(&self, inside: &Path) -> std::io::Result<File> {
        let not_one = || std::io::Error::other("it is not a regular file of the folder");
        let mut parts = inside.components();
        if !parts.all(|part| matches!(part, Component::Normal(_))) {
            return Err(not_one());
        }
        #[cfg(unix)]
        let file = open_inside(self.open.try_clone()?, inside)?;
        #[cfg(not(unix))]
        let file = File::open(self.name.join(inside))?;
        match file.metadata()?.is_file() {
            true => Ok(file),
            false => Err(not_one()),
        }
    }

    /// Opens a direct child directory (or nested relative directory) inside the held folder
    /// without following any symlink.
    pub fn open_dir(&self, inside: &Path) -> std::io::Result<File> {
        let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid dir path");
        let mut parts = Vec::new();
        for part in inside.components() {
            match part {
                Component::Normal(name) => parts.push(name),
                _ => return Err(invalid()),
            }
        }
        #[cfg(unix)]
        {
            use rustix::fs::openat;
            use std::os::fd::OwnedFd;

            let mut dir = OwnedFd::from(self.open.try_clone()?);
            let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
            for part in parts {
                dir = openat(&dir, part, flags, Mode::empty())?;
            }
            Ok(File::from(dir))
        }
        #[cfg(not(unix))]
        {
            let mut target = self.name.clone();
            for part in parts {
                target.push(part);
            }
            File::open(target)
        }
    }

    /// Creates a brand-new direct subdirectory `name` inside the held folder and returns it as a
    /// [`HeldFolder`], anchored directly to the created directory handle with no symlink traversal.
    pub fn create_subdir(&self, name: &OsStr) -> std::io::Result<HeldFolder> {
        let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid dir name");
        let mut components = Path::new(name).components();
        let Some(Component::Normal(part)) = components.next() else {
            return Err(invalid());
        };
        if components.next().is_some() {
            return Err(invalid());
        }
        let child_path = self.path.join(part);
        #[cfg(unix)]
        {
            use rustix::fs::{mkdirat, openat};
            mkdirat(&self.open, part, Mode::RWXU)?;
            let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
            let open = File::from(openat(&self.open, part, flags, Mode::empty())?);
            let real = with_real_top(&child_path).unwrap_or_else(|_| child_path.clone());
            Ok(HeldFolder {
                name: name_of(&open, &real),
                path: child_path,
                open,
            })
        }
        #[cfg(not(unix))]
        {
            let real = self.name.join(part);
            std::fs::create_dir(&real)?;
            Ok(HeldFolder {
                path: child_path,
                name: real,
            })
        }
    }

    /// Creates any missing directories along `rel` inside the held folder (`0700`) and returns an
    /// open handle to the final directory without following any symlink.
    pub fn ensure_dir(&self, rel: &Path) -> std::io::Result<File> {
        self.ensure_dir_with_mode(rel, true)
    }

    fn ensure_dir_with_mode(&self, rel: &Path, private: bool) -> std::io::Result<File> {
        let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid dir path");
        let mut parts = Vec::new();
        for part in rel.components() {
            match part {
                Component::Normal(name) => parts.push(name),
                Component::CurDir => {}
                _ => return Err(invalid()),
            }
        }
        #[cfg(unix)]
        {
            use rustix::fs::{mkdirat, openat};
            use std::os::fd::OwnedFd;

            let mut dir = OwnedFd::from(self.open.try_clone()?);
            let dir_flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
            let dir_mode = if private {
                Mode::RWXU
            } else {
                Mode::RWXU | Mode::RWXG | Mode::RWXO
            };
            for part in parts {
                match mkdirat(&dir, part, dir_mode) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(err) => return Err(err.into()),
                }
                dir = openat(&dir, part, dir_flags, Mode::empty())?;
            }
            Ok(File::from(dir))
        }
        #[cfg(not(unix))]
        {
            let _ = private;
            let mut target = self.name.clone();
            for part in parts {
                target.push(part);
            }
            std::fs::create_dir_all(&target)?;
            File::open(target)
        }
    }

    /// Writes a brand-new regular file `leaf` directly inside an already-open directory `dir`
    /// without following symlinks (`O_CREAT | O_EXCL | O_NOFOLLOW`).
    pub fn write_new_file_in_dir(
        dir: &File,
        leaf: &OsStr,
        bytes: &[u8],
        mode: Option<u32>,
    ) -> std::io::Result<()> {
        let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid file name");
        let mut components = Path::new(leaf).components();
        let Some(Component::Normal(name)) = components.next() else {
            return Err(invalid());
        };
        if components.next().is_some() {
            return Err(invalid());
        }
        #[cfg(unix)]
        {
            use rustix::fs::{fchmod, openat};

            let file_flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let initial = unix_mode(mode.unwrap_or(0o600));
            let fd = openat(dir, name, file_flags, initial)?;
            let mut file = File::from(fd);
            file.write_all(bytes)?;
            if let Some(bits) = mode {
                fchmod(&file, unix_mode(bits))?;
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = (dir, name, bytes, mode);
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "directory-fd file creation requires Unix",
            ))
        }
    }

    /// Creates any missing parent directories and writes a brand-new regular file at `inside`,
    /// relative to the open directory handle. Never follows a symlink at any component or on the
    /// folder itself, even if another process replaced the path since [`HeldFolder::open`].
    pub fn write_new_file(
        &self,
        inside: &Path,
        bytes: &[u8],
        mode: Option<u32>,
    ) -> std::io::Result<()> {
        let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid file path");
        let mut parts = Vec::new();
        for part in inside.components() {
            match part {
                Component::Normal(name) => parts.push(name),
                _ => return Err(invalid()),
            }
        }
        let Some((leaf, parents)) = parts.split_last() else {
            return Err(invalid());
        };
        #[cfg(unix)]
        {
            let mut parent_rel = PathBuf::new();
            for part in parents {
                parent_rel.push(part);
            }
            let dir = self.ensure_dir(&parent_rel)?;
            Self::write_new_file_in_dir(&dir, leaf, bytes, mode)
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
            let mut target = self.name.clone();
            for part in parents {
                target.push(part);
            }
            std::fs::create_dir_all(&target)?;
            target.push(leaf);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)?;
            file.write_all(bytes)
        }
    }

    /// Atomically creates or replaces a regular file at `inside` relative to the open directory
    /// handle, without following symlinks at any directory component or target. Preserves existing
    /// regular-file permissions; new files inherit the process `umask`.
    pub fn replace_file(&self, inside: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid file path");
        let mut parts = Vec::new();
        for part in inside.components() {
            match part {
                Component::Normal(name) => parts.push(name),
                Component::CurDir => {}
                _ => return Err(invalid()),
            }
        }
        let Some((leaf, parents)) = parts.split_last() else {
            return Err(invalid());
        };
        #[cfg(unix)]
        {
            use rustix::fs::{AtFlags, FileType, fchmod, openat, renameat, statat, unlinkat};

            let mut parent_rel = PathBuf::new();
            for part in parents {
                parent_rel.push(part);
            }
            let dir = self
                .ensure_dir_with_mode(&parent_rel, false)
                .map_err(|error| {
                    std::io::Error::other(format!("cannot create parent directory: {error}"))
                })?;
            let perm_mask = Mode::RWXU | Mode::RWXG | Mode::RWXO;
            let old_mode = match statat(&dir, *leaf, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => match FileType::from_raw_mode(stat.st_mode) {
                    FileType::RegularFile => Some(Mode::from_raw_mode(stat.st_mode) & perm_mask),
                    FileType::Symlink => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "symlinks are not supported by these tools",
                        ));
                    }
                    _ => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "target is not a regular file",
                        ));
                    }
                },
                Err(rustix::io::Errno::NOENT) => None,
                Err(error) => {
                    return Err(std::io::Error::other(format!(
                        "cannot inspect target: {error}"
                    )));
                }
            };
            let mut nonce = [0u8; 8];
            getrandom::fill(&mut nonce).map_err(|error| {
                std::io::Error::other(format!("cannot create temporary file: {error}"))
            })?;
            let temp_name = format!(".recode-tmp-{}", hex::encode(nonce));
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let initial = if old_mode.is_some() {
                unix_mode(0o600)
            } else {
                // Masked by the process umask, matching ordinary new files.
                unix_mode(0o666)
            };
            let fd = openat(&dir, &temp_name, flags, initial).map_err(|error| {
                std::io::Error::other(format!("cannot create temporary file: {error}"))
            })?;
            let mut file = File::from(fd);
            let write_result = (|| -> std::io::Result<()> {
                if let Some(mode) = old_mode {
                    fchmod(&file, mode).map_err(|error| {
                        std::io::Error::other(format!("cannot preserve permissions: {error}"))
                    })?;
                }
                file.write_all(bytes).map_err(|error| {
                    std::io::Error::other(format!("cannot write temporary file: {error}"))
                })?;
                drop(file);
                renameat(&dir, &temp_name, &dir, *leaf).map_err(|error| {
                    std::io::Error::other(format!("cannot replace target: {error}"))
                })?;
                Ok(())
            })();
            if write_result.is_err() {
                let _ = unlinkat(&dir, &temp_name, AtFlags::empty());
            }
            write_result
        }
        #[cfg(not(unix))]
        {
            let mut target = self.name.clone();
            for part in parents {
                target.push(part);
            }
            std::fs::create_dir_all(&target).map_err(|error| {
                std::io::Error::other(format!("cannot create parent directory: {error}"))
            })?;
            target.push(leaf);
            std::fs::write(&target, bytes)
        }
    }

    /// Removes a regular file at `inside` relative to the open directory handle without following
    /// symlinks at any component or unlinking a symlink/directory.
    pub fn remove_regular_file(&self, inside: &Path) -> std::io::Result<()> {
        let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid file path");
        let mut parts = Vec::new();
        for part in inside.components() {
            match part {
                Component::Normal(name) => parts.push(name),
                Component::CurDir => {}
                _ => return Err(invalid()),
            }
        }
        let Some((leaf, parents)) = parts.split_last() else {
            return Err(invalid());
        };
        #[cfg(unix)]
        {
            use rustix::fs::{AtFlags, FileType, statat, unlinkat};

            let mut parent_rel = PathBuf::new();
            for part in parents {
                parent_rel.push(part);
            }
            let dir = self.open_dir(&parent_rel)?;
            let stat = statat(&dir, *leaf, AtFlags::SYMLINK_NOFOLLOW)?;
            match FileType::from_raw_mode(stat.st_mode) {
                FileType::RegularFile => {
                    unlinkat(&dir, *leaf, AtFlags::empty())?;
                    Ok(())
                }
                FileType::Symlink => Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "symlinks are not supported by these tools",
                )),
                _ => Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "target is not a regular file",
                )),
            }
        }
        #[cfg(not(unix))]
        {
            let mut target = self.name.clone();
            for part in parents {
                target.push(part);
            }
            target.push(leaf);
            let meta = std::fs::symlink_metadata(&target)?;
            if !meta.is_file() {
                return Err(invalid());
            }
            std::fs::remove_file(&target)
        }
    }

    /// Stable `(dev, ino)` identity of the open directory on Unix.
    #[cfg(unix)]
    pub(crate) fn identity(&self) -> std::io::Result<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let meta = self.open.metadata()?;
        Ok((meta.dev(), meta.ino()))
    }

    /// Where it was when it was looked at, for what a person reads.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// The name to start a program with.
impl AsRef<Path> for HeldFolder {
    fn as_ref(&self) -> &Path {
        &self.name
    }
}

/// The name that leads to the open folder, or its path where no number does.
#[cfg(target_vendor = "apple")]
fn name_of(open: &File, path: &Path) -> PathBuf {
    use std::os::unix::fs::MetadataExt;
    let number = open
        .metadata()
        .map(|folder| PathBuf::from(format!("/.vol/{}/{}", folder.dev(), folder.ino())));
    match number {
        // Asked without the word: with it, a link that is there for a moment makes the answer a no.
        Ok(number) if leads_to(&number, open) => through_no_link(&number),
        _ => through_no_link(path),
    }
}

/// `path` with the word for "follow no link" before it, if this system knows that.
#[cfg(target_vendor = "apple")]
fn through_no_link(path: &Path) -> PathBuf {
    let is_known = Path::new("/.nofollow/").exists();
    let mut name = std::ffi::OsString::from(if is_known { "/.nofollow" } else { "" });
    name.push(path);
    name.into()
}

/// The name that leads to the open folder, or its path where this system has none.
#[cfg(all(unix, not(target_vendor = "apple")))]
fn name_of(open: &File, path: &Path) -> PathBuf {
    use std::os::fd::AsRawFd;
    // A program that is started has it open until it runs, and so its own `self` leads to it as well.
    let name = PathBuf::from(format!("/proc/self/fd/{}", open.as_raw_fd()));
    match leads_to(&name, open) {
        true => name,
        false => path.to_path_buf(),
    }
}

/// Whether `name` leads to the open folder now.
#[cfg(unix)]
fn leads_to(name: &Path, open: &File) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(found), Ok(folder)) = (std::fs::metadata(name), open.metadata()) else {
        return false;
    };
    (found.dev(), found.ino()) == (folder.dev(), folder.ino())
}

#[cfg(unix)]
fn unix_mode(bits: u32) -> Mode {
    let mut mode = Mode::empty();
    for (bit, flag) in [
        (0o400, Mode::RUSR),
        (0o200, Mode::WUSR),
        (0o100, Mode::XUSR),
        (0o040, Mode::RGRP),
        (0o020, Mode::WGRP),
        (0o010, Mode::XGRP),
        (0o004, Mode::ROTH),
        (0o002, Mode::WOTH),
        (0o001, Mode::XOTH),
    ] {
        if bits & bit != 0 {
            mode |= flag;
        }
    }
    mode
}

#[cfg(all(test, target_vendor = "apple"))]
mod tests {
    use super::*;
    use std::fs;

    /// So it is on a disk whose folders have no numbers, such as an exFAT one, and here once the folder is gone.
    #[test]
    fn a_folder_that_no_number_leads_to_is_named_by_its_path_and_through_no_link() {
        if !Path::new("/.nofollow/").exists() {
            return; // An older system does not know the word for it.
        }
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        let (run, outside) = (top.join("run"), top.join("outside"));
        fs::create_dir(&run).unwrap();
        fs::create_dir(&outside).unwrap();
        let open = File::open(&run).unwrap();
        fs::remove_dir(&run).unwrap();

        let name = name_of(&open, &run);
        std::os::unix::fs::symlink(&outside, &run).unwrap();

        assert!(run.exists() && !name.exists(), "{name:?}");
    }
}

#[cfg(all(test, unix))]
mod write_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn write_new_file_ignores_a_replaced_root_and_refuses_planted_links() {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        let (target, moved, outside) = (top.join("target"), top.join("moved"), top.join("outside"));
        fs::create_dir(&target).unwrap();
        fs::create_dir(&outside).unwrap();

        let held = HeldFolder::open(&target).unwrap();
        held.write_new_file(Path::new("sub/a.sh"), b"#!/bin/sh\n", Some(0o750))
            .unwrap();
        assert_eq!(
            fs::read_to_string(target.join("sub/a.sh")).unwrap(),
            "#!/bin/sh\n"
        );
        let mode = fs::metadata(target.join("sub/a.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o750);

        // Plant a symlink at an intermediate subdir and at a leaf: both must be refused.
        symlink(&outside, target.join("linked_dir")).unwrap();
        assert!(
            held.write_new_file(Path::new("linked_dir/escape.txt"), b"x", None)
                .is_err()
        );
        assert!(!outside.join("escape.txt").exists());
        symlink(outside.join("leaf.txt"), target.join("linked_file")).unwrap();
        assert!(
            held.write_new_file(Path::new("linked_file"), b"x", None)
                .is_err()
        );
        assert!(!outside.join("leaf.txt").exists());

        // Rename the held folder away and replace its path with a symlink to `outside`.
        fs::rename(&target, &moved).unwrap();
        symlink(&outside, &target).unwrap();
        held.write_new_file(Path::new("after/swap.txt"), b"safe", None)
            .unwrap();
        assert_eq!(
            fs::read_to_string(moved.join("after/swap.txt")).unwrap(),
            "safe"
        );
        assert!(!outside.join("after").exists());
    }

    #[test]
    fn create_subdir_and_replace_file_stay_inside_held_folder() {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        let (target, moved, outside) = (top.join("target"), top.join("moved"), top.join("outside"));
        fs::create_dir(&target).unwrap();
        fs::create_dir(&outside).unwrap();

        let held = HeldFolder::open(&target).unwrap();
        let child = held.create_subdir(OsStr::new("child")).unwrap();
        child.replace_file(Path::new("a.txt"), b"v1").unwrap();
        fs::set_permissions(
            target.join("child/a.txt"),
            fs::Permissions::from_mode(0o640),
        )
        .unwrap();

        // Replace `target` with a symlink to `outside` and write again through `child`.
        fs::rename(&target, &moved).unwrap();
        symlink(&outside, &target).unwrap();
        child.replace_file(Path::new("a.txt"), b"v2").unwrap();
        assert_eq!(fs::read_to_string(moved.join("child/a.txt")).unwrap(), "v2");
        let mode = fs::metadata(moved.join("child/a.txt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o640);
        assert!(!outside.join("child").exists());
        assert!(held.create_subdir(OsStr::new("../escape")).is_err());

        // `remove_regular_file` removes the real file inside the moved held folder and never
        // follows the symlink placed at the original path.
        fs::write(outside.join("a.txt"), "keep").unwrap();
        child.remove_regular_file(Path::new("a.txt")).unwrap();
        assert!(!moved.join("child/a.txt").exists());
        assert_eq!(fs::read_to_string(outside.join("a.txt")).unwrap(), "keep");
    }
}
