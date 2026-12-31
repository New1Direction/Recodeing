//! A copy of a folder that shares its data with the original, until one of them is changed.

use std::ffi::{CString, OsStr, c_char};
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::fd::AsRawFd as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use crate::process::{Buffer, NativeBuf, NativeError, checked};

#[cfg(test)]
mod tests;

/// How a copy is begun. When one way does not work for a folder, the next is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// The whole folder with one system call, which only APFS has.
    Whole = 0,
    /// File by file.
    #[cfg(test)]
    Files = 1,
    /// File by file, and nothing is shared.
    #[cfg(test)]
    Bytes = 2,
}

#[repr(C)]
struct CloneInfo {
    entries: u64,
    left_out: u64,
    copied_bytes: u64,
    not_made: i32,
    is_left: i32,
    place: NativeBuf,
}

// The native library fills all of its own struct, so it would write past the end of a smaller one here.
const _: () = assert!(std::mem::size_of::<CloneInfo>() == 56);

unsafe extern "C" {
    fn rcn_clone_tree(
        from_fd: i32,
        parent_fd: i32,
        name: *const c_char,
        max_entries: u64,
        max_bytes: u64,
        way: i32,
        out: *mut CloneInfo,
    ) -> i32;
}

const OVER_A_LIMIT: i32 = -8;

/// What a copy may have at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloneLimits {
    /// Files, folders and links together, however deep they are.
    pub entries: u64,
    /// Bytes that are really copied, because the file system cannot share them.
    pub copied_bytes: u64,
}

/// What a copy has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cloned {
    /// Files, folders and links together, however deep they are. They are counted before the copy is made.
    pub entries: u64,
    /// Bytes that were really copied. With 0 the copy shares all its data with the original.
    pub copied_bytes: u64,
    /// Sockets, pipes and devices of the original, which the copy does not have.
    pub left_out: u64,
}

/// Why there is no copy.
#[derive(Debug, thiserror::Error)]
pub enum CloneError {
    /// Something is there already. It stays as it was.
    #[error("{} is there already", .0.display())]
    Exists(PathBuf),
    /// Nothing was made.
    #[error("{} has more than {limit} files, folders and links", .folder.display())]
    TooManyEntries { folder: PathBuf, limit: u64 },
    /// Too much would have to be copied, because the file system cannot share it.
    #[error("{} has more than {limit} bytes that cannot be shared with a copy", .folder.display())]
    TooManyBytes { folder: PathBuf, limit: u64 },
    /// `path` is what could not be copied, or one of the folders that were given.
    #[error("{}: {source}", .path.display())]
    Failed { path: PathBuf, source: io::Error },
    /// It failed, and some of the copy could not be taken away again.
    #[error("{source}. Some of the copy is still at {}", .path.display())]
    LeftBehind {
        path: PathBuf,
        source: Box<CloneError>,
    },
}

impl recode_core::Coded for CloneError {
    fn code(&self) -> &'static str {
        match self {
            Self::Exists(_) => "clone_exists",
            Self::TooManyEntries { .. } => "clone_too_many_entries",
            Self::TooManyBytes { .. } => "clone_too_many_bytes",
            Self::Failed { .. } => "clone_failed",
            Self::LeftBehind { .. } => "clone_left_behind",
        }
    }
}

fn failed(path: &Path, source: impl Into<io::Error>) -> CloneError {
    CloneError::Failed {
        path: path.to_path_buf(),
        source: source.into(),
    }
}

/// Makes `dst` a copy of the folder `src`: its files, folders and links, with their permission bits
/// and modification times. Nothing may be at `dst` yet, and the folder it goes into has to be there.
///
/// Where the file system can do that (APFS, Btrfs, XFS), the files share their data with those of
/// `src`. So the copy is made fast and takes little room, and a change in one is still not seen in
/// the other. Elsewhere the data is copied, up to a limit.
///
/// No link is followed, neither at `src` and `dst` nor inside. When it fails, nothing of the copy stays,
/// or the error is [`CloneError::LeftBehind`].
///
/// # Limits
/// - What changes in `src` meanwhile is in the copy or not, and a file can be caught half written.
///   When a folder becomes a link meanwhile, the copy can fail.
/// - Sockets, pipes and devices are left out, and two names of one file become two files.
/// - A link with an absolute path leads to the same place as before, which can be in `src`.
/// - Every file is a new one for Git, which looks at inode numbers and change times, too. So the first
///   `git status` in a copy reads all files again, unless `core.checkStat` is `minimal` and
///   `core.trustctime` is off.
/// - Owners, access lists and the setuid and setgid bits are not kept. Extended attributes and flags
///   come along on macOS where data is shared. A locked file (`chflags uchg`) is then locked in the
///   copy, too, and has to be unlocked before that can be deleted.
/// - When this program is killed, what it has made by then stays.
pub fn clone_tree(src: &Path, dst: &Path, limits: CloneLimits) -> Result<Cloned, CloneError> {
    clone_by(Way::Whole, src, dst, limits)
}

fn clone_by(way: Way, src: &Path, dst: &Path, limits: CloneLimits) -> Result<Cloned, CloneError> {
    // A slash at the end of a path would lead through a link.
    let src = src.components().as_path();
    let from = open_folder(src, libc::O_NOFOLLOW)?;
    let (Some(parent), Some(name)) = (dst.parent(), dst.file_name()) else {
        return Err(failed(dst, io::ErrorKind::InvalidInput));
    };
    let parent = if parent == Path::new("") {
        Path::new(".")
    } else {
        parent
    };
    let into = open_folder(parent, 0)?;
    if is_in(parent, &from).map_err(|error| failed(parent, error))? {
        let why = "a copy cannot be in the folder that is copied";
        return Err(failed(
            dst,
            io::Error::new(io::ErrorKind::InvalidInput, why),
        ));
    }
    let name = CString::new(name.as_bytes()).map_err(|error| failed(dst, error))?;

    let mut info = CloneInfo {
        entries: 0,
        left_out: 0,
        copied_bytes: 0,
        not_made: 0,
        is_left: 0,
        place: NativeBuf::EMPTY,
    };
    // SAFETY: both descriptors stay open, the name is a terminated string, and info is a writable struct
    // with the layout that the C API fills.
    let status = unsafe {
        rcn_clone_tree(
            from.as_raw_fd(),
            into.as_raw_fd(),
            name.as_ptr(),
            limits.entries,
            limits.copied_bytes,
            way as i32,
            &mut info,
        )
    };
    let result = checked(status, "clone");
    let place = Buffer(info.place);
    let path = match place.bytes() {
        _ if info.not_made != 0 => dst.to_path_buf(),
        [] => src.to_path_buf(),
        inside => src.join(OsStr::from_bytes(inside)),
    };
    let error = match result {
        Ok(()) => {
            return Ok(Cloned {
                entries: info.entries,
                copied_bytes: info.copied_bytes,
                left_out: info.left_out,
            });
        }
        Err(NativeError::Native { status, .. }) if status == OVER_A_LIMIT => {
            let folder = src.to_path_buf();
            if info.entries > limits.entries {
                let limit = limits.entries;
                CloneError::TooManyEntries { folder, limit }
            } else {
                let limit = limits.copied_bytes;
                CloneError::TooManyBytes { folder, limit }
            }
        }
        Err(NativeError::Native { os_error, .. }) if os_error != 0 => {
            if info.not_made != 0 && os_error == libc::EEXIST {
                CloneError::Exists(path)
            } else {
                failed(&path, io::Error::from_raw_os_error(os_error))
            }
        }
        Err(error) => failed(&path, io::Error::other(error)),
    };
    Err(if info.is_left != 0 {
        CloneError::LeftBehind {
            path: dst.to_path_buf(),
            source: Box::new(error),
        }
    } else {
        error
    })
}

/// Opens a folder. With `O_NOFOLLOW` for a flag, a link to one is refused.
fn open_folder(path: &Path, flag: i32) -> Result<File, CloneError> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | flag)
        .open(path)
        .map_err(|error| failed(path, error))
}

/// Whether the folder at `path` is `folder`, or somewhere in it.
fn is_in(path: &Path, folder: &File) -> io::Result<bool> {
    let id = |meta: Metadata| (meta.dev(), meta.ino());
    let folder = id(folder.metadata()?);
    let path = path.canonicalize()?;
    Ok(path
        .ancestors()
        .any(|above| above.metadata().is_ok_and(|meta| id(meta) == folder)))
}
