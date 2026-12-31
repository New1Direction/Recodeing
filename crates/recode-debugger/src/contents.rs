//! What was in the project's files, one version after another, so that the project can be put together again as it was
//! at any checkpoint.
//!
//! All versions stand in one file beside the recording, which says where each of them is. A version that is much like
//! one before it is kept as the part in the middle that differs, with how many bytes before and after that part both
//! have in common. Most edits are a few lines, so a long file that is edited a hundred times takes little more room
//! than once.
//!
//! A version is a line of JSON and then its bytes: `[digest, length]` for one that is kept whole, and
//! `[digest, length, where the other one is, bytes in common before, bytes in common after]`.
//!
//! # Limits
//!
//! - The bytes are kept as they are, readable by the owner alone. Files whose names say that they hold credentials
//!   never come here ([`crate::workspace`]), but a credential in an ordinary file is in its copy as well.
//! - A file of more than [`MOST_BYTES`] is not kept, and none is once all of them together have [`MOST_IN_ALL`].
//! - Nothing is forced to the disk. What a power cut damaged has another digest and counts as not there.

use crate::bodies::digest;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

/// The name of the file, in the folder of its conversation.
pub const FILE: &str = "contents";
/// The longest file that is kept.
pub const MOST_BYTES: usize = 16 * 1024 * 1024;
/// When there is as much as this, nothing more is kept.
pub const MOST_IN_ALL: u64 = 2 * 1024 * 1024 * 1024;
/// How many versions have to be read at most to put one together.
const LONGEST_CHAIN: u32 = 24;
/// Longer than the first line of any version.
const LONGEST_HEAD: u64 = 256;
/// How many of the versions of other processes are looked up. Those after them can be kept twice.
const MOST_KNOWN: usize = 20_000;

/// Puts versions at the end of the file. Only the process that records the conversation does that.
pub struct Contents {
    path: PathBuf,
    file: Option<File>,
    length: u64,
    /// Where the versions are that this process kept, and how many others each one needs.
    known: HashMap<String, (u64, u32)>,
}

/// A version that another one can be told by: its digest and its bytes.
pub type Like<'a> = (&'a str, &'a [u8]);

impl Contents {
    /// Nothing is made before the first version is kept.
    pub fn of(folder: &Path) -> Self {
        Self {
            path: folder.join(FILE),
            file: None,
            length: 0,
            known: HashMap::new(),
        }
    }

    /// Where the version with this digest is, when it is known to be there.
    pub fn find(&mut self, digest: &str) -> Option<u64> {
        self.ready(false).ok()?;
        self.known.get(digest).map(|(at, _)| *at)
    }

    /// Keep `bytes`, whose digest is `digest`, by its difference from `like` when that takes less room. Where it is, or
    /// `None` when it could not be kept.
    pub fn keep(&mut self, digest: &str, bytes: &[u8], like: Option<Like<'_>>) -> Option<u64> {
        if bytes.len() > MOST_BYTES {
            return None;
        }
        self.ready(true).ok()?;
        if let Some((at, _)) = self.known.get(digest) {
            return Some(*at);
        }
        if self.length > MOST_IN_ALL {
            return None;
        }
        let part = like.and_then(|(other, its)| {
            let (at, chain) = *self.known.get(other)?;
            let (before, after) = in_common(its, bytes);
            // What is left has to be worth another look at the disk.
            let is_short = before + after > bytes.len() / 2;
            (is_short && chain < LONGEST_CHAIN).then_some((at, chain + 1, before, after))
        });
        let (head, middle, chain) = match part {
            Some((at, chain, before, after)) => {
                let head = serde_json::json!([digest, bytes.len(), at, before, after]);
                (head, &bytes[before..bytes.len() - after], chain)
            }
            None => (serde_json::json!([digest, bytes.len()]), bytes, 0),
        };
        let at = self.put(&head.to_string(), middle).ok()?;
        self.known.insert(digest.to_owned(), (at, chain));
        Some(at)
    }

    /// Opens the file, unless it is open, and finds out what is in it.
    fn ready(&mut self, makes_it: bool) -> io::Result<()> {
        let file = self.file.as_ref();
        // A folder that was deleted meanwhile took its files along.
        if file.is_some_and(|file| file.metadata().is_ok_and(|about| about.nlink() > 0)) {
            return Ok(());
        }
        let mut options = File::options();
        let options = options.append(true).create(makes_it).mode(0o600);
        let file = options.open(&self.path)?;
        self.length = file.metadata()?.len();
        let there = There::in_file(&self.path, self.length);
        self.known = there.known;
        if let Some(torn) = there.torn {
            // A process that was killed or a full disk left a part of a version. Nothing says where it is.
            file.set_len(torn)?;
            self.length = torn;
        }
        self.file = Some(file);
        Ok(())
    }

    fn put(&mut self, head: &str, bytes: &[u8]) -> io::Result<u64> {
        let at = self.length;
        let mut entry = Vec::with_capacity(head.len() + bytes.len() + 2);
        entry.extend_from_slice(head.as_bytes());
        entry.push(b'\n');
        entry.extend_from_slice(bytes);
        entry.push(b'\n');
        // After an error nobody knows how much of it is there, and the file is looked at again.
        let mut file = self.file.take().ok_or(io::ErrorKind::NotFound)?;
        file.write_all(&entry)?;
        self.length += entry.len() as u64;
        self.file = Some(file);
        Ok(at)
    }
}

/// What is in the file already.
#[derive(Default)]
struct There {
    /// Where each version is, and how many others it needs.
    known: HashMap<String, (u64, u32)>,
    /// Where the last one begins when it is not whole.
    torn: Option<u64>,
}

impl There {
    fn in_file(path: &Path, length: u64) -> Self {
        let mut there = Self::default();
        let mut chains = HashMap::new();
        let Ok(file) = File::open(path) else {
            return there;
        };
        let (mut file, mut at) = (BufReader::with_capacity(4096, file), 0);
        while there.known.len() < MOST_KNOWN && at < length {
            let Some(head) = head(&mut file, at) else {
                // Its line was cut off, unless one ends further on: then something is damaged that others come after.
                let mut rest = Vec::new();
                let is_read = file.seek(SeekFrom::Start(at)).is_ok()
                    && (&mut file)
                        .take(LONGEST_HEAD)
                        .read_to_end(&mut rest)
                        .is_ok();
                let is_cut_off = is_read && !rest.contains(&b'\n');
                there.torn = is_cut_off.then_some(at);
                break;
            };
            let (chain, both) = match head.like {
                None => (Some(0), 0),
                Some((like, before, after)) => {
                    let chain = chains.get(&like).map(|chain| chain + 1);
                    (chain, before.saturating_add(after))
                }
            };
            let next = head.data + head.length.saturating_sub(both) as u64 + 1;
            if next > length {
                there.torn = Some(at);
                break;
            }
            if let Some(chain) = chain {
                chains.insert(at, chain);
                there.known.insert(head.digest, (at, chain));
            }
            at = next;
        }
        there
    }
}

/// How many bytes two versions have in common at their start, and how many of the others at their end.
fn in_common(one: &[u8], other: &[u8]) -> (usize, usize) {
    let shorter = one.len().min(other.len());
    let before = same(one.iter().zip(other), shorter);
    let left = shorter - before;
    let after = same(one.iter().rev().zip(other.iter().rev()), left);
    (before, after)
}

fn same<'a>(pairs: impl Iterator<Item = (&'a u8, &'a u8)>, most: usize) -> usize {
    pairs
        .take(most)
        .take_while(|(one, other)| one == other)
        .count()
}

/// The first line of a version.
struct Head {
    digest: String,
    length: usize,
    /// Where the version is that it is like, and what both have in common.
    like: Option<(u64, usize, usize)>,
    /// Where the bytes begin.
    data: u64,
}

fn head(file: &mut BufReader<File>, at: u64) -> Option<Head> {
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut line = Vec::new();
    let read = file.take(LONGEST_HEAD).read_until(b'\n', &mut line).ok()?;
    if line.last() != Some(&b'\n') {
        return None;
    }
    let said: Vec<serde_json::Value> = serde_json::from_slice(&line).ok()?;
    let number = |nth: usize| said.get(nth)?.as_u64();
    let size = |nth: usize| usize::try_from(number(nth)?).ok();
    let like = match said.len() {
        2 => None,
        5 => Some((number(2)?, size(3)?, size(4)?)),
        _ => return None,
    };
    let length = size(1).filter(|length| *length <= MOST_BYTES)?;
    Some(Head {
        digest: said.first()?.as_str()?.to_owned(),
        length,
        like,
        data: at + read as u64,
    })
}

/// The version with this digest, which is at `at`, when it is there and whole.
pub fn read(folder: &Path, digest: &str, at: u64) -> Option<Vec<u8>> {
    let mut file = BufReader::with_capacity(4096, File::open(folder.join(FILE)).ok()?);
    let mut chain = Vec::new();
    let mut next = Some(at);
    while let Some(at) = next {
        let head = head(&mut file, at)?;
        next = head.like.map(|(at, ..)| at);
        // Each one is told by one before it, so this comes to an end.
        if next.is_some_and(|next| next >= at) || chain.len() > LONGEST_CHAIN as usize {
            return None;
        }
        chain.push(head);
    }
    if chain.first()?.digest != digest {
        return None;
    }
    let mut version = Vec::new();
    for head in chain.into_iter().rev() {
        let (before, after) = head
            .like
            .map_or((0, 0), |(_, before, after)| (before, after));
        let middle = head.length.checked_sub(before.checked_add(after)?)?;
        let last = version.len().checked_sub(after)?;
        let mut whole = Vec::with_capacity(head.length);
        whole.extend_from_slice(version.get(..before)?);
        file.seek(SeekFrom::Start(head.data)).ok()?;
        let read = (&mut file)
            .take(middle as u64)
            .read_to_end(&mut whole)
            .ok()?;
        whole.extend_from_slice(version.get(last..)?);
        if read != middle {
            return None;
        }
        version = whole;
    }
    (self::digest(&version) == digest).then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Place {
        dir: tempfile::TempDir,
        contents: Contents,
    }

    impl Place {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let contents = Contents::of(dir.path());
            Self { dir, contents }
        }

        fn keep(&mut self, bytes: &[u8], like: Option<&[u8]>) -> Option<u64> {
            let other = like.map(digest);
            let like = other.as_deref().zip(like);
            self.contents.keep(&digest(bytes), bytes, like)
        }

        fn read(&self, bytes: &[u8], at: u64) -> Option<Vec<u8>> {
            read(self.dir.path(), &digest(bytes), at)
        }

        fn size(&self) -> u64 {
            std::fs::metadata(self.dir.path().join(FILE)).unwrap().len()
        }
    }

    fn long(lines: usize) -> Vec<u8> {
        let lines = (0..lines).map(|n| format!("line number {n}\n"));
        lines.collect::<String>().into_bytes()
    }

    #[test]
    fn versions_are_kept_once_and_read_back() {
        let mut place = Place::new();
        assert!(!place.dir.path().join(FILE).exists());
        let empty = place.keep(b"", None).unwrap();
        let bytes: Vec<u8> = (0..=255).collect();
        let binary = place.keep(&bytes, None).unwrap();
        assert_eq!(place.keep(&bytes, None), Some(binary));
        assert_eq!(place.read(b"", empty).unwrap(), b"");
        assert_eq!(place.read(&bytes, binary).unwrap(), bytes);
        assert_eq!(place.read(b"other", binary), None, "not what is asked for");
    }

    #[test]
    fn an_edit_takes_little_room() {
        let mut place = Place::new();
        let mut version = long(5_000);
        place.keep(&version, None).unwrap();
        let whole = place.size();
        let mut kept = Vec::new();
        for n in 0..100 {
            let before = version.clone();
            let at = version.len() / 2 + n;
            version.splice(at..at + 3, format!("[{n}]").into_bytes());
            let at = place.keep(&version, Some(&before)).unwrap();
            kept.push((version.clone(), at));
        }
        for (version, at) in &kept {
            assert_eq!(&place.read(version, *at).unwrap(), version);
        }
        // A whole one is there again after every 24 others, so that none takes long to read.
        assert!(place.size() < whole * 6, "{} of {whole}", place.size());
    }

    #[test]
    fn every_kind_of_change_is_put_together_again() {
        let base = b"one two three four five six seven".as_slice();
        let versions: [&[u8]; 8] = [
            b"ONE two three four five six seven",
            b"one two three four five six SEVEN",
            b"one two three four",
            b"three four five six seven",
            b"one two three four five six seven eight nine",
            b"zero one two three four five six seven",
            b"one one two three four five six seven",
            b"aaaa",
        ];
        let mut place = Place::new();
        place.keep(base, None).unwrap();
        for version in versions {
            let at = place.keep(version, Some(base)).unwrap();
            assert_eq!(place.read(version, at).unwrap(), version);
        }
        // What repeats itself can count at both ends.
        let mut place = Place::new();
        place.keep(b"aaaaaaaa", None).unwrap();
        for version in [&b"aaaaaa"[..], b"aaaaaaaaaaa", b"aaaabaaaa"] {
            let at = place.keep(version, Some(b"aaaaaaaa")).unwrap();
            assert_eq!(place.read(version, at).unwrap(), version);
        }
    }

    #[test]
    fn one_that_is_not_known_is_nothing_to_tell_another_by() {
        let mut place = Place::new();
        let (before, after) = (long(100), long(101));
        // As in a process that goes on with the recording of another one.
        let at = place.keep(&after, Some(&before)).unwrap();
        assert_eq!(place.read(&after, at).unwrap(), after);
    }

    /// Wherever a process is killed, or the disk is full, nothing that was kept before is lost, and the file goes on.
    #[test]
    fn a_version_that_was_cut_off_anywhere_is_dropped() {
        let mut place = Place::new();
        let (one, two) = (long(3), [long(3), b"two".to_vec()].concat());
        let first = place.keep(&one, None).unwrap();
        let whole = place.size();
        let second = place.keep(&two, Some(&one)).unwrap();
        let path = place.dir.path().join(FILE);
        let bytes = std::fs::read(&path).unwrap();
        for length in whole as usize..bytes.len() {
            std::fs::write(&path, &bytes[..length]).unwrap();
            place.contents = Contents::of(place.dir.path());
            let three = place.keep(b"three", None).unwrap();
            assert_eq!(three, whole, "cut at {length}");
            assert_eq!(place.read(b"three", three).unwrap(), b"three");
            assert_eq!(place.read(&one, first).unwrap(), one);
            let again = place.keep(&two, Some(&one)).unwrap();
            assert_ne!(again, second);
            assert_eq!(place.read(&two, again).unwrap(), two);
        }
    }

    #[test]
    fn the_next_process_goes_on_behind_the_last() {
        let mut place = Place::new();
        let one = place.keep(b"one", None).unwrap();
        let mut file = File::options()
            .append(true)
            .open(place.dir.path().join(FILE))
            .unwrap();
        file.write_all(b"[\"cut o").unwrap();
        place.contents = Contents::of(place.dir.path());
        let two = place.keep(b"two", None).unwrap();
        assert_eq!(place.read(b"one", one).unwrap(), b"one");
        assert_eq!(place.read(b"two", two).unwrap(), b"two");
    }

    #[test]
    fn the_next_process_knows_what_is_there() {
        let mut place = Place::new();
        let (before, after) = (long(100), [long(100), b"more".to_vec()].concat());
        let first = place.keep(&before, None).unwrap();
        let second = place.keep(&after, Some(&before)).unwrap();
        let size = place.size();
        place.contents = Contents::of(place.dir.path());
        assert_eq!(place.keep(&after, None), Some(second));
        assert_eq!(place.keep(&before, None), Some(first));
        assert_eq!(place.size(), size, "neither was written again");
        // Another one can be told by those.
        let next = [long(100), b"and more".to_vec()].concat();
        let at = place.keep(&next, Some(&after)).unwrap();
        assert_eq!(place.read(&next, at).unwrap(), next);
        assert!(place.size() < size + 150);
        // It goes no further than to where the file is damaged.
        let mut bytes = std::fs::read(place.dir.path().join(FILE)).unwrap();
        bytes[second as usize] = b'x';
        std::fs::write(place.dir.path().join(FILE), bytes).unwrap();
        place.contents = Contents::of(place.dir.path());
        assert_eq!(place.keep(&before, None), Some(first));
        assert!(place.keep(&after, None).unwrap() > second);
    }

    #[test]
    fn what_is_damaged_counts_as_not_there() {
        let mut place = Place::new();
        let (before, after) = (long(100), [long(100), b"more".to_vec()].concat());
        let first = place.keep(&before, None).unwrap();
        let second = place.keep(&after, Some(&before)).unwrap();
        assert!(place.read(&after, second).is_some());
        assert_eq!(place.read(&after, second + 1), None);
        assert_eq!(place.read(&after, 1 << 40), None);
        let path = place.dir.path().join(FILE);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[300] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(place.read(&before, first), None);
        assert_eq!(
            place.read(&after, second),
            None,
            "it is told by the damaged one"
        );
        // One that says it is like itself must not go on for ever.
        std::fs::write(&path, format!("[\"{}\",4,0,2,2]\n\n", digest(b"aaaa"))).unwrap();
        assert_eq!(place.read(b"aaaa", 0), None);
        std::fs::write(&path, format!("[\"{}\",99999999999]\n", digest(b"aaaa"))).unwrap();
        assert_eq!(place.read(b"aaaa", 0), None);
    }

    #[test]
    fn a_folder_that_was_deleted_is_begun_again() {
        let mut place = Place::new();
        place.keep(b"one", None).unwrap();
        std::fs::remove_file(place.dir.path().join(FILE)).unwrap();
        let two = place.keep(b"one and two", Some(b"one")).unwrap();
        let read = place.read(b"one and two", two).unwrap();
        assert_eq!((two, read), (0, b"one and two".to_vec()));
    }

    #[test]
    fn too_much_is_not_kept() {
        let mut place = Place::new();
        assert_eq!(place.keep(&vec![0; MOST_BYTES + 1], None), None);
        assert!(!place.dir.path().join(FILE).exists());
        place.keep(b"one", None).unwrap();
        place.contents.length = MOST_IN_ALL + 1;
        assert_eq!(place.keep(b"two", None), None);
    }
}
