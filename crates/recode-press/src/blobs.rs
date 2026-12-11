//! File contents, stored once each under their SHA-256: `<dir>/blobs/<hex[0..2]>/<hex>`.
//! Versions name blobs; two versions that share a file share its blob.

use crate::PressError;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Where the blob with this hash lives. `dir` is the pressings folder.
pub fn path(dir: &Path, sha256: &str) -> PathBuf {
    folder(dir, sha256).join(sha256)
}

/// The folder that holds the blob with this hash.
fn folder(dir: &Path, sha256: &str) -> PathBuf {
    dir.join("blobs").join(sha256.get(..2).unwrap_or("00"))
}

/// Store `bytes` and return their SHA-256 in hex. Writing the same bytes again only refreshes the
/// file's modified time.
/// The file appears whole or not at all: it is written beside its final name and renamed.
pub fn put(dir: &Path, bytes: &[u8]) -> Result<String, PressError> {
    let hash = hex::encode(Sha256::digest(bytes));
    let folder = folder(dir, &hash);
    let target = folder.join(&hash);
    if target.exists() {
        // Mark it written now, so a purge running before the caller commits the version that
        // names it spares it (see `delete::BLOB_GRACE_MS`).
        std::fs::File::options()
            .write(true)
            .open(&target)?
            .set_modified(std::time::SystemTime::now())?;
        return Ok(hash);
    }
    std::fs::create_dir_all(&folder)?;
    let mut temp = tempfile_in(&folder)?;
    temp.1.write_all(bytes)?;
    temp.1.sync_all()?;
    std::fs::rename(&temp.0, &target)?;
    Ok(hash)
}

/// A new file in `dir` with a random name.
fn tempfile_in(dir: &Path) -> Result<(PathBuf, std::fs::File), PressError> {
    let mut suffix = [0_u8; 8];
    getrandom::fill(&mut suffix).map_err(|_| PressError::Invalid("no randomness".into()))?;
    let path = dir.join(format!(".tmp-{}", hex::encode(suffix)));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok((path, file))
}
