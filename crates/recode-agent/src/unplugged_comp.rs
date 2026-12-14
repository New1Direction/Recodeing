//! Metadata-stamped context file (`context.json`) backing unplugged mode.

use recode_core::Message;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant, UNIX_EPOCH};

const MAX_COMP_FILE_BYTES: u64 = 64 * 1024 * 1024;
const FILE_NAME: &str = "context.json";

pub(crate) struct Comp {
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
        let dir = tempfile::Builder::new().prefix("recode-comp-").tempdir()?;
        let path = dir.path().join(FILE_NAME);
        Ok(Self {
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
        let parent = self
            .path
            .parent()
            .ok_or_else(|| "the context file has no folder".to_string())?;
        let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        file.write_all(&bytes).map_err(|e| e.to_string())?;
        file.persist(&self.path).map_err(|e| e.error.to_string())?;
        let (len, mtime_nanos, ctime_nanos, ino) = std::fs::symlink_metadata(&self.path)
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
        let meta = std::fs::symlink_metadata(&self.path)
            .map_err(|_| "the context file is missing; it was written again".to_string())?;
        if !meta.file_type().is_file() {
            return Err("the context file is no longer a regular file".into());
        }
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
        let bytes = std::fs::read(&self.path)
            .map_err(|error| format!("cannot read the context file: {error}"))?;
        if recode_ffi::sha256(&bytes) == written.hash {
            return Ok(None);
        }
        Ok(Some(bytes))
    }
}
