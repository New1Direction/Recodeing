//! Metadata-stamped context file (`context.json`) backing unplugged mode.

use recode_core::Message;
use recode_tools::HeldFolder;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

const MAX_COMP_FILE_BYTES: u64 = 64 * 1024 * 1024;
const FILE_NAME: &str = "context.json";

pub(crate) struct Comp {
    /// Commands write there, and can put a link in its place.
    held: HeldFolder,
    _dir: tempfile::TempDir,
    pub(crate) path: PathBuf,
    pub(crate) written: Option<Written>,
}

pub(crate) struct Written {
    hash: [u8; 32],
    pub(crate) view: Vec<Message>,
    len: u64,
    mtime_nanos: Option<i128>,
    ctime_nanos: Option<i128>,
    ino: Option<u64>,
    written_at: Instant,
}

fn comp_meta_stamp(meta: &std::fs::Metadata) -> (u64, Option<i128>, Option<i128>, Option<u64>) {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128);
    #[cfg(unix)]
    let (ctime, ino) = {
        use std::os::unix::fs::MetadataExt;
        (
            Some((meta.ctime() as i128) * 1_000_000_000 + (meta.ctime_nsec() as i128)),
            Some(meta.ino()),
        )
    };
    #[cfg(not(unix))]
    let (ctime, ino) = (None, None);
    (meta.len(), mtime, ctime, ino)
}

impl Comp {
    pub(crate) fn create() -> std::io::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("recode-comp-")
            .tempdir_in(recode_tools::temporary_folder())?;
        let held = HeldFolder::open(dir.path()).map_err(std::io::Error::other)?;
        let path = dir.path().join(FILE_NAME);
        Ok(Self {
            held,
            _dir: dir,
            path,
            written: None,
        })
    }

    pub(crate) fn write(
        &mut self,
        view: &[Message],
        render: impl FnOnce(&[Message]) -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        let bytes = render(view)?;
        let path = self.held.as_ref().join(FILE_NAME);
        let mut file = tempfile::NamedTempFile::new_in(&self.held).map_err(|e| e.to_string())?;
        file.write_all(&bytes).map_err(|e| e.to_string())?;
        file.persist(&path).map_err(|e| e.error.to_string())?;
        let (len, mtime_nanos, ctime_nanos, ino) = std::fs::symlink_metadata(&path)
            .map(|m| comp_meta_stamp(&m))
            .unwrap_or((bytes.len() as u64, None, None, None));
        self.written = Some(Written {
            hash: recode_ffi::sha256(&bytes),
            view: view.to_vec(),
            len,
            mtime_nanos,
            ctime_nanos,
            ino,
            written_at: Instant::now(),
        });
        Ok(())
    }

    /// The file's bytes when they differ from what was last written.
    pub(crate) fn read_if_changed(&self) -> Result<Option<Vec<u8>>, String> {
        let Some(written) = &self.written else {
            return Ok(None);
        };
        let mut file =
            self.held
                .open_file(Path::new(FILE_NAME))
                .map_err(|error| match error.kind() {
                    ErrorKind::NotFound => "the context file is missing; it was written again",
                    _ => "the context file is no longer a regular file",
                })?;
        let meta = file
            .metadata()
            .map_err(|error| format!("cannot read the context file: {error}"))?;
        if meta.len() > MAX_COMP_FILE_BYTES {
            return Err(format!(
                "the context file is larger than {MAX_COMP_FILE_BYTES} bytes"
            ));
        }
        let (len, mtime, ctime, ino) = comp_meta_stamp(&meta);
        if len > 64 * 1024
            && len == written.len
            && mtime.is_some()
            && mtime == written.mtime_nanos
            && ctime.is_some()
            && ctime == written.ctime_nanos
            && ino.is_some()
            && ino == written.ino
            && written.written_at.elapsed() >= Duration::from_millis(50)
        {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read the context file: {error}"))?;
        if recode_ffi::sha256(&bytes) == written.hash {
            return Ok(None);
        }
        Ok(Some(bytes))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// The commands of the model may write there.
    #[test]
    fn the_context_is_not_written_or_read_where_a_link_leads() {
        let outside = tempfile::tempdir().unwrap();
        let theirs = outside.path().join(FILE_NAME);
        std::fs::write(&theirs, "theirs").unwrap();
        let mut comp = Comp::create().unwrap();
        comp.write(&[], |_| Ok(b"one".to_vec())).unwrap();
        assert_eq!(std::fs::read(&comp.path).unwrap(), b"one");
        assert!(comp.read_if_changed().unwrap().is_none());
        std::fs::write(&comp.path, "edited").unwrap();
        assert_eq!(comp.read_if_changed().unwrap().unwrap(), b"edited");

        std::fs::remove_file(&comp.path).unwrap();
        assert!(comp.read_if_changed().unwrap_err().contains("missing"));
        symlink(&theirs, &comp.path).unwrap();
        assert!(comp.read_if_changed().is_err(), "a link to a file");
        let folder = comp.path.parent().unwrap().to_path_buf();
        let moved = outside.path().join("moved");
        std::fs::rename(&folder, &moved).unwrap();
        symlink(outside.path(), &folder).unwrap();
        comp.write(&[], |_| Ok(b"two".to_vec())).unwrap();

        assert_eq!(std::fs::read(&theirs).unwrap(), b"theirs");
        assert!(comp.read_if_changed().unwrap().is_none());
        assert_eq!(std::fs::read(moved.join(FILE_NAME)).unwrap(), b"two");
        std::fs::remove_file(&folder).unwrap();
    }
}
