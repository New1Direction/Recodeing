//! What is shown of the files that Git does not have yet.
//!
//! # Limits
//!
//! - The text of a new file is its first 20,000 lines, or the first megabyte. The number of lines is that of the whole
//!   file. It is not known of a file over 8 MiB, and of one that cannot be read.
//! - 64 MiB of new files are read for one list. The files after that are read when they are asked for by name.

use super::snapshot::MAX_NEW_FILE_BYTES;
use super::view::{MOST_LINES, Seen, Since, name_of};
use std::io::Read;
use std::path::Path;

const MOST_BYTES: u64 = 64 * 1024 * 1024;
const MOST_TEXT: u64 = 1024 * 1024;

/// What is shown of the new files `paths` of `project`, in their order.
pub(super) async fn see(project: &Path, paths: Vec<String>) -> Vec<Seen> {
    let (root, count) = (project.to_path_buf(), paths.len());
    let read = tokio::task::spawn_blocking(move || see_up_to(MOST_BYTES, &root, &paths));
    let stopped = |_| (0..count).map(|_| not_read("could not be read")).collect();
    read.await.unwrap_or_else(stopped)
}

fn see_up_to(most: u64, root: &Path, paths: &[String]) -> Vec<Seen> {
    let mut left = most;
    let seen = paths.iter().map(|path| {
        let file = root.join(path);
        let size = file.symlink_metadata().map_or(0, |meta| meta.len());
        match left.checked_sub(size.min(MAX_NEW_FILE_BYTES)) {
            Some(after) => left = after,
            None => {
                return not_read("was not read: there are more new files than are read at once");
            }
        }
        look_at(&file, path).unwrap_or_else(|_| Seen {
            diff: "(this file cannot be read)".to_owned(),
            ..not_read("cannot be read, so no copy of it can be kept")
        })
    });
    seen.collect()
}

fn not_read(why: &'static str) -> Seen {
    Seen {
        diff: String::new(),
        counts: None,
        is_cut: true,
        shown: Err(why),
        raw: Vec::new(),
        since: Since::Nothing,
    }
}

/// A new file, or where it leads when it is a link.
fn look_at(file: &Path, path: &str) -> std::io::Result<Seen> {
    let meta = file.symlink_metadata()?;
    if meta.is_symlink() {
        let to = std::fs::read_link(file)?;
        let to = to.as_os_str().as_encoded_bytes();
        let diff = diff_of(path, &String::from_utf8_lossy(to));
        return Ok(Seen {
            diff,
            counts: Some((1, 0)),
            is_cut: false,
            shown: Ok(name_of("-> ", to)?),
            ..not_read("")
        });
    }
    if meta.is_dir() {
        return Ok(Seen {
            diff: "(a folder with a repository of its own)".to_owned(),
            is_cut: false,
            ..not_read("is a folder with a repository of its own")
        });
    }
    let mut file = std::fs::File::open(file)?;
    let mut first = Vec::new();
    file.by_ref().take(MOST_TEXT).read_to_end(&mut first)?;
    let is_text = !first.contains(&0);
    let diff = match is_text {
        true => diff_of(path, &String::from_utf8_lossy(&first)),
        false => format!("Binary files /dev/null and b/{path} differ\n"),
    };
    if meta.len() > MAX_NEW_FILE_BYTES {
        return Ok(Seen {
            diff,
            ..not_read("is larger than 8 MiB, and no copy is kept of a new file that large")
        });
    }
    let mut all = Counted::new((&first[..]).chain(file.take(MAX_NEW_FILE_BYTES)));
    let name = name_of("??", &mut all)?;
    let lines = if is_text { all.lines() } else { 0 };
    Ok(Seen {
        diff,
        counts: Some((lines, 0)),
        is_cut: lines > first_lines(&String::from_utf8_lossy(&first)).count(),
        shown: Ok(name),
        ..not_read("")
    })
}

fn first_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().take(MOST_LINES)
}

/// The first lines of a new file, as Git would show them. The review of the changes reads its lines by the header that says
/// where they are.
fn diff_of(path: &str, text: &str) -> String {
    let header = match first_lines(text).count() {
        0 => String::new(),
        count => format!("@@ -0,0 +1,{count} @@\n"),
    };
    let added: String = first_lines(text).map(|line| format!("+{line}\n")).collect();
    format!("--- /dev/null\n+++ b/{path}\n{header}{added}")
}

/// Counts the lines of what is read through it.
struct Counted<R> {
    from: R,
    ends: usize,
    last: Option<u8>,
}

impl<R> Counted<R> {
    fn new(from: R) -> Self {
        let (ends, last) = (0, None);
        Self { from, ends, last }
    }

    /// The last line need not have an end.
    fn lines(&self) -> usize {
        self.ends + usize::from(self.last.is_some_and(|last| last != b'\n'))
    }
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.from.read(buffer)?;
        let piece = &buffer[..read];
        self.ends += piece.iter().filter(|byte| **byte == b'\n').count();
        self.last = piece.last().copied().or(self.last);
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_is_one_hunk_and_an_empty_one_has_none() {
        assert_eq!(
            diff_of("a.txt", "one\ntwo"),
            "--- /dev/null\n+++ b/a.txt\n@@ -0,0 +1,2 @@\n+one\n+two\n"
        );
        assert_eq!(diff_of("empty.txt", ""), "--- /dev/null\n+++ b/empty.txt\n");
    }

    #[test]
    fn a_new_file_that_was_not_read_says_so() {
        let folder = tempfile::tempdir().unwrap();
        let paths = ["a.txt", "b.txt", "c.txt"].map(str::to_owned);
        for path in &paths {
            std::fs::write(folder.path().join(path), "one\ntwo\nthree").unwrap();
        }
        let seen = see_up_to(30, folder.path(), &paths).into_iter();
        let seen: Vec<_> = seen.map(|one| (one.counts, one.shown.is_ok())).collect();
        let read = (Some((3, 0)), true);
        assert_eq!(seen, [read, read, (None, false)]);
    }
}
