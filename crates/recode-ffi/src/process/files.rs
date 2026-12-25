//! Files and directories through the native library: attribute and ACL checks, opening a
//! directory or a file beneath a root, and listing a directory.

use super::*;

/// Check the extended-attribute names visible on an open regular file.
/// Restricted names may be hidden by the filesystem. Unsupported hosts return an error.
pub fn file_has_visible_xattrs(file: &File) -> Result<bool, NativeError> {
    let mut has_attributes = 0i32;
    checked(
        // SAFETY: the borrowed file keeps its descriptor open, and the output pointer is valid.
        unsafe { rcn_file_has_xattrs(file.as_raw_fd(), &mut has_attributes) },
        "file attribute query",
    )?;
    Ok(has_attributes != 0)
}

/// Check whether extended or POSIX ACLs are present on an open regular file.
/// Unsupported hosts return an error.
pub fn file_has_acls(file: &File) -> Result<bool, NativeError> {
    let mut has_acls = 0i32;
    checked(
        // SAFETY: the borrowed file keeps its descriptor open, and the output pointer is valid.
        unsafe { rcn_file_has_acls(file.as_raw_fd(), &mut has_acls) },
        "file ACL query",
    )?;
    Ok(has_acls != 0)
}

/// Open a directory without following a symlink in its final component. Except for `/`, paths
/// must not have a trailing slash. Ancestor symlinks and mount points remain possible; the
/// returned file owns its descriptor.
pub fn open_directory(path: &Path) -> Result<File, NativeError> {
    let path = c_string(path.as_os_str(), "directory path")?;
    let mut fd = -1;
    checked(
        // SAFETY: the C string and output pointer remain valid during this call.
        unsafe { rcn_open_directory(path.as_ptr(), &mut fd) },
        "open directory",
    )?;
    take_open_fd(fd, "open directory")
}

/// Open a singly linked regular file beneath a borrowed directory handle without following links.
/// The returned file owns its descriptor. Concurrent writes, mount points or mount changes, and
/// replacement of a special file during the final open are not prevented by this operation.
pub fn open_regular_beneath(root: &File, relative: &Path) -> Result<File, NativeError> {
    let path = c_string(relative.as_os_str(), "relative file path")?;
    let mut fd = -1;
    checked(
        // SAFETY: the root descriptor remains open and the C string and output pointer are valid.
        unsafe { rcn_open_regular_beneath(root.as_raw_fd(), path.as_ptr(), &mut fd) },
        "open file beneath root",
    )?;
    take_open_fd(fd, "open file beneath root")
}

/// Type observed without following the directory entry. It may change immediately after listing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectoryEntryKind {
    /// A directory as observed during listing.
    Directory,
    /// A regular file with exactly one link as observed during listing.
    Regular,
    /// A regular file with a link count other than one as observed during listing.
    HardLinkedRegular,
    /// A symbolic link, not followed by the listing.
    Symlink,
    /// Another known file type.
    Other,
    /// Its type could not be inspected.
    Unknown,
}

/// One filename and its observed type. The filename can contain non-UTF-8 bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub name: OsString,
    pub kind: DirectoryEntryKind,
}

/// Open one child directory without following symlinks. The returned file owns its descriptor.
/// Directory renames, mount points, and changes to the opened directory are not prevented.
pub fn open_child_directory(parent: &File, name: &OsStr) -> Result<File, NativeError> {
    let name = c_string(name, "child directory name")?;
    let mut fd = -1;
    checked(
        // SAFETY: parent stays open, and the C string and output pointer are valid for this call.
        unsafe { rcn_open_child_directory(parent.as_raw_fd(), name.as_ptr(), &mut fd) },
        "open child directory",
    )?;
    take_open_fd(fd, "open child directory")
}

/// List a borrowed directory with explicit entry and byte limits, without following symlinks.
/// A limit error returns no partial listing; filesystem I/O may block and entry types may change.
pub fn list_directory(
    directory: &File,
    max_entries: u32,
    max_bytes: usize,
) -> Result<Vec<DirectoryEntry>, NativeError> {
    let mut buf = Buffer(NativeBuf {
        ptr: ptr::null_mut(),
        len: 0,
        cap: 0,
    });
    checked(
        // SAFETY: directory remains open, and the zeroed buffer is writable and freed on return.
        unsafe { rcn_list_directory(directory.as_raw_fd(), max_entries, max_bytes, &mut buf.0) },
        "list directory",
    )?;
    parse_directory_entries(&buf, max_entries, max_bytes)
}

/// List up to the entry limit; the boolean reports whether another entry was observed.
/// Byte-limit errors return no partial listing. Ordering and entry types may change immediately.
/// Links are not counted, which saves inspecting each file: a hard-linked file is reported as
/// `Regular`, or as `HardLinkedRegular` on a filesystem whose listings carry no types.
pub fn list_directory_prefix(
    directory: &File,
    max_entries: u32,
    max_bytes: usize,
) -> Result<(Vec<DirectoryEntry>, bool), NativeError> {
    let mut buf = Buffer(NativeBuf {
        ptr: ptr::null_mut(),
        len: 0,
        cap: 0,
    });
    let mut truncated = 0;
    checked(
        // SAFETY: directory remains open; both output pointers are writable and the buffer is freed.
        unsafe {
            rcn_list_directory_prefix(
                directory.as_raw_fd(),
                max_entries,
                max_bytes,
                &mut buf.0,
                &mut truncated,
            )
        },
        "list directory prefix",
    )?;
    let entries = parse_directory_entries(&buf, max_entries, max_bytes)?;
    if !matches!(truncated, 0 | 1) || (truncated == 1 && entries.len() != max_entries as usize) {
        return Err(NativeError::Invalid("native directory listing"));
    }
    Ok((entries, truncated == 1))
}

fn parse_directory_entries(
    buf: &Buffer,
    max_entries: u32,
    max_bytes: usize,
) -> Result<Vec<DirectoryEntry>, NativeError> {
    if buf.0.len == 0 {
        return Ok(Vec::new());
    }
    if buf.0.ptr.is_null() || buf.0.len > max_bytes || buf.0.len >= buf.0.cap {
        return Err(NativeError::Invalid("native directory listing"));
    }
    // SAFETY: a successful native call returns len initialized bytes until the buffer is freed.
    let bytes = unsafe { std::slice::from_raw_parts(buf.0.ptr, buf.0.len) };
    if bytes.last() != Some(&0) {
        return Err(NativeError::Invalid("native directory listing"));
    }
    let mut entries = Vec::new();
    for record in bytes[..bytes.len() - 1].split(|byte| *byte == 0) {
        if record.len() < 2
            || record.len() > 256
            || record[1..].contains(&b'/')
            || &record[1..] == b"."
            || &record[1..] == b".."
        {
            return Err(NativeError::Invalid("native directory listing"));
        }
        let kind = match record[0] {
            b'd' => DirectoryEntryKind::Directory,
            b'f' => DirectoryEntryKind::Regular,
            b'h' => DirectoryEntryKind::HardLinkedRegular,
            b'l' => DirectoryEntryKind::Symlink,
            b'o' => DirectoryEntryKind::Other,
            b'u' => DirectoryEntryKind::Unknown,
            _ => return Err(NativeError::Invalid("native directory listing")),
        };
        entries.push(DirectoryEntry {
            name: OsString::from_vec(record[1..].to_vec()),
            kind,
        });
    }
    if entries.len() > max_entries as usize {
        return Err(NativeError::Invalid("native directory listing"));
    }
    Ok(entries)
}

fn take_open_fd(fd: i32, operation: &'static str) -> Result<File, NativeError> {
    if fd < 0 {
        return Err(NativeError::Native {
            operation,
            status: -9,
            os_error: 0,
        });
    }
    // SAFETY: success returns a new descriptor, and File is its sole owner.
    Ok(unsafe { File::from_raw_fd(fd) })
}
