//! What `git fast-import` is told, and what it makes of it: one tree in the project's store.
//!
//! # Limits
//!
//! - Every run uses the same reference, so only one can go on in a store. The lock of an open [`Store`] sees to that.
//! - Of the permission bits a tree has only whether a file can be run.

use super::super::snapshot::{SnapshotError, Store, first_line, remove};
use std::fs::File;
use std::io::{BufWriter, Error, ErrorKind, Read, Result, Write};
use std::path::Path;

/// Names the commit that Git makes until its tree is known.
const REF: &str = "refs/recode/was";
/// Git writes one of these into the store when it stops.
const REPORT: &str = "fast_import_crash_";

/// The files of a tree, one after the other. What comes later replaces what came before.
pub(super) struct Import(BufWriter<File>);

impl Import {
    pub fn begin(to: File) -> Result<Self> {
        let mut to = BufWriter::new(to);
        let by = "committer Recodeing <checkpoint@recodeing.local> 0 +0000";
        write!(to, "commit {REF}\n{by}\ndata 0\n")?;
        Ok(Self(to))
    }

    /// Everything in the tree `id`. The folder has a `/` at its end, or is empty for the project itself.
    pub fn tree(&mut self, folder: &str, id: &str) -> Result<()> {
        let folder = folder.trim_end_matches('/');
        self.line(&format!("M 040000 {id}"), Path::new(folder))
    }

    pub fn without(&mut self, path: &Path) -> Result<()> {
        self.line("D", path)
    }

    /// A file that Git has.
    pub fn kept(&mut self, mode: &str, id: &str, path: &Path) -> Result<()> {
        self.line(&format!("M {mode} {id}"), path)
    }

    /// A file with the `size` bytes of `from`.
    pub fn bytes(&mut self, mode: &str, path: &Path, size: u64, from: &mut dyn Read) -> Result<()> {
        self.line(&format!("M {mode} inline"), path)?;
        writeln!(self.0, "data {size}")?;
        let copied = std::io::copy(&mut from.take(size), &mut self.0)?;
        if copied != size {
            let said = format!("`{}` was changed while it was read", path.display());
            return Err(Error::new(ErrorKind::UnexpectedEof, said));
        }
        writeln!(self.0)
    }

    /// The whole of it. Git refuses one that is cut off, because its last line is not there.
    pub fn end(mut self) -> Result<File> {
        writeln!(self.0, "done")?;
        self.0.into_inner().map_err(|error| error.into_error())
    }

    fn line(&mut self, what: &str, path: &Path) -> Result<()> {
        write!(self.0, "{what} \"")?;
        for byte in path.as_os_str().as_encoded_bytes() {
            match byte {
                b'"' | b'\\' => write!(self.0, "\\{}", char::from(*byte))?,
                b' '..=b'~' => self.0.write_all(&[*byte])?,
                _ => write!(self.0, "\\{byte:03o}")?,
            }
        }
        writeln!(self.0, "\"")
    }
}

/// Have Git make the tree, and see to it that the store has everything in it.
pub(super) async fn run(store: &Store, told: File) -> std::result::Result<String, SnapshotError> {
    let args = [
        "-c",
        // As files of their own, so that those which nobody needs any more can be cleaned up.
        "fastimport.unpackLimit=100000",
        "fast-import",
        "--quiet",
        "--force",
        "--done",
    ];
    let made = store.git_from(&args, told).await;
    if made.is_err() {
        forget_reports(store);
    }
    made?;
    let tree = format!("{REF}^{{tree}}");
    let tree = first_line(&store.git(&["rev-parse", "--verify", &tree]).await?);
    store.git(&["update-ref", "-d", REF]).await?;
    store.check(&tree).await?;
    store.keep(&tree).await?;
    Ok(tree)
}

fn forget_reports(store: &Store) {
    let files = std::fs::read_dir(store.file("")).into_iter().flatten();
    for file in files.flatten() {
        if file.file_name().to_string_lossy().starts_with(REPORT)
            && let Err(error) = remove(&file.path())
        {
            tracing::warn!(%error, "what Git wrote as it stopped stays in the store");
        }
    }
}
