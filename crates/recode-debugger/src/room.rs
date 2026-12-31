//! How much room the recordings on a computer take, and which of them go when it is too much.
//!
//! What goes first is what is made again when somebody looks: the indexes. After those it is the recordings that nobody
//! wrote into or looked at for the longest time, which the time of the file says. The conversations stay, and so does
//! everything else in their folders.
//!
//! # Limits
//!
//! - A recording that a process writes into stays, and counts towards what there is.
//! - A process that is killed in between leaves an empty recording, and maybe texts that belong to nothing. Those go when
//!   it is their turn.
//! - Somebody looks once a day at most, so for a day there can be more than there may be.

use crate::index::{self, Index};
use crate::{bodies, contents, trace};
use recode_core::TakeId;
use std::fs::{self, DirEntry, File};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How often somebody looks.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// The file whose time says when that was.
const LOOKED: &str = ".room";

/// What went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gone {
    pub recordings: u32,
    pub bytes: u64,
}

/// Whether nobody has looked below `takes` for a day.
pub fn is_due(takes: &Path) -> bool {
    let looked = fs::metadata(takes.join(LOOKED)).and_then(|about| about.modified());
    // One that is still to come says nothing: the clock was put back since.
    !looked.is_ok_and(|looked| looked.elapsed().is_ok_and(|since| since < EVERY))
}

/// Have the recordings below `takes`, where each conversation has a folder, take no more than `most` bytes. That of
/// `mine` stays in any case. `None` when somebody has looked less than a day ago, or when that cannot be noted.
pub fn keep_within(takes: &Path, most: u64, mine: &TakeId) -> Option<Gone> {
    if !is_due(takes) {
        return None;
    }
    let mut options = File::options();
    let options = options.append(true).create(true).mode(0o600);
    let looked = options.open(takes.join(LOOKED)).ok()?;
    // It counts when it is done. A process that ends meanwhile leaves the rest to the next one.
    looked.set_modified(UNIX_EPOCH).ok()?;
    let mut gone = Gone::default();
    let folders = fs::read_dir(takes).ok()?.flatten();
    let mut kept: Vec<Kept> = folders
        .filter_map(|folder| Kept::of(&folder, &mut gone))
        .collect();
    kept.sort_unstable_by_key(|one| one.used);
    let mut all: u64 = kept.iter().map(|one| one.index + one.recording).sum();
    let mut goes = |bytes: u64| {
        all -= bytes;
        gone.bytes += bytes;
        all <= most
    };
    let mut is_enough = goes(0);
    for one in kept.iter().filter(|one| one.index > 0) {
        if !is_enough && Index::discard(&one.folder).is_ok() {
            is_enough = goes(one.index);
        }
    }
    let mut recordings = 0;
    for one in kept.iter().filter(|one| one.recording > 0) {
        if !is_enough && one.take != *mine && trace::forget(&one.folder).is_ok() {
            is_enough = goes(one.recording);
            recordings += 1;
        }
    }
    gone.recordings = recordings;
    let _ = looked.set_modified(SystemTime::now());
    Some(gone)
}

/// What there is of one conversation, in bytes.
struct Kept {
    take: TakeId,
    folder: PathBuf,
    /// When somebody last wrote into the recording or looked at it.
    used: SystemTime,
    index: u64,
    recording: u64,
}

impl Kept {
    /// `None` when `folder` is not that of a conversation. What is left there of an index that was never whole goes at
    /// once.
    fn of(folder: &DirEntry, gone: &mut Gone) -> Option<Self> {
        let name = folder.file_name();
        let take = TakeId::parse(name.to_str()?).ok()?;
        // A link leads to what is not ours.
        if take.as_str() != name || !folder.file_type().ok()?.is_dir() {
            return None;
        }
        let mut kept = Self {
            take,
            folder: folder.path(),
            used: UNIX_EPOCH,
            index: 0,
            recording: 0,
        };
        for file in fs::read_dir(&kept.folder).ok()?.flatten() {
            let (Ok(about), Ok(name)) = (file.metadata(), file.file_name().into_string()) else {
                continue;
            };
            if !about.is_file() {
                continue;
            }
            let written = about.modified().unwrap_or(UNIX_EPOCH);
            match name.as_str() {
                trace::FILE => {
                    kept.used = written;
                    kept.recording += about.len();
                }
                bodies::FILE | contents::FILE => kept.recording += about.len(),
                _ => match name.strip_prefix(index::FILE) {
                    Some("" | "-wal" | "-shm") => kept.index += about.len(),
                    Some(_) if written.elapsed().is_ok_and(|since| since >= EVERY) => {
                        let is_gone = fs::remove_file(file.path()).is_ok();
                        gone.bytes += if is_gone { about.len() } else { 0 };
                    }
                    _ => {}
                },
            }
        }
        Some(kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::Trace;
    use crate::trace::What;
    use recode_store::Store;

    const HOUR: Duration = Duration::from_secs(60 * 60);

    /// Folders of conversations, each with a recording of `bytes` in its copies.
    struct Takes(tempfile::TempDir);

    impl Takes {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        fn folder(&self, take: &TakeId) -> PathBuf {
            self.0.path().join(take.as_str())
        }

        /// One that was last used `ago`.
        fn with(&self, bytes: usize, ago: Duration) -> TakeId {
            let take = TakeId::new();
            let folder = self.folder(&take);
            let trace = Trace::open(&folder, &take, Path::new("/work/app")).unwrap();
            trace.note(What::Paused);
            let text = trace.keep(&bodies::digest(b"told"), b"told");
            assert!(text.is_some());
            drop(trace);
            fs::write(folder.join(contents::FILE), vec![b'x'; bytes]).unwrap();
            fs::write(folder.join("tape.jsonl"), "not mine\n").unwrap();
            self.used(&take, ago);
            take
        }

        fn used(&self, take: &TakeId, ago: Duration) {
            let file = File::open(self.folder(take).join(trace::FILE)).unwrap();
            file.set_modified(SystemTime::now() - ago).unwrap();
        }

        /// The names in the folder of a conversation.
        fn names(&self, take: &TakeId) -> Vec<String> {
            let names = fs::read_dir(self.folder(take)).unwrap();
            let names = names.map(|name| name.unwrap().file_name().into_string().unwrap());
            let mut names: Vec<String> = names.collect();
            names.sort_unstable();
            names
        }

        fn has_recording(&self, take: &TakeId) -> bool {
            self.folder(take).join(trace::FILE).exists()
        }

        /// As if the last look was long ago.
        fn look(&self, most: u64) -> Option<Gone> {
            let _ = fs::remove_file(self.0.path().join(LOOKED));
            keep_within(self.0.path(), most, &TakeId::new())
        }
    }

    const ALL: [&str; 4] = ["bodies.jsonl", "contents", "tape.jsonl", "trace.jsonl"];

    #[test]
    fn the_recordings_that_were_not_used_for_the_longest_time_go_first() {
        let takes = Takes::new();
        let [old, older, new] = [2, 3, 1].map(|hours| takes.with(10_000, hours * HOUR));
        assert_eq!(
            takes.look(100_000),
            Some(Gone::default()),
            "there is room for all"
        );
        let gone = takes.look(25_000).unwrap();
        assert_eq!(gone.recordings, 1);
        assert!(gone.bytes > 10_000, "{gone:?}");
        assert_eq!(
            takes.names(&older),
            ["tape.jsonl"],
            "only what is the recording's goes"
        );
        assert_eq!([&old, &new].map(|take| takes.names(take)), [ALL, ALL]);
        assert_eq!(takes.look(0).unwrap().recordings, 2);
        assert_eq!(takes.look(0), Some(Gone::default()));
        assert_eq!(takes.names(&new), ["tape.jsonl"]);
    }

    #[test]
    fn an_index_goes_before_a_recording_and_one_that_is_looked_at_counts_as_used() {
        let takes = Takes::new();
        let journal = Store::open_in_memory().unwrap();
        let [seen, other] = [3, 2].map(|hours| takes.with(100, hours * HOUR));
        let indexed = |take: &TakeId| {
            let mut index = index::Index::open(&takes.folder(take), take).unwrap();
            index.catch_up(&journal).unwrap();
        };
        indexed(&seen);
        let room = |take: &TakeId| -> u64 {
            let sizes = takes
                .names(take)
                .into_iter()
                .map(|name| fs::metadata(takes.folder(take).join(name)).unwrap().len());
            sizes.sum()
        };
        let without = room(&other) + room(&other);
        let gone = takes.look(without + 100).unwrap();
        assert_eq!(gone.recordings, 0, "the index was enough: {gone:?}");
        assert_eq!(
            [&seen, &other].map(|take| takes.has_recording(take)),
            [true; 2]
        );
        assert!(!takes.folder(&seen).join(index::FILE).exists());

        // Somebody looks at it once more, and the index that is there is enough for that.
        indexed(&seen);
        takes.used(&seen, 3 * HOUR);
        indexed(&seen);
        takes.look(room(&other));
        assert_eq!(
            [&seen, &other].map(|take| takes.has_recording(take)),
            [true, false]
        );
    }

    #[test]
    fn one_that_is_written_into_stays_and_so_does_that_of_who_looks() {
        let takes = Takes::new();
        let [open, mine] = [9, 8].map(|hours| takes.with(5_000, hours * HOUR));
        // Which version it is of says nothing about who needs it.
        fs::write(
            takes.folder(&mine).join(trace::FILE),
            "{\"v\":\"recode-trace@v9\"}\n",
        )
        .unwrap();
        let trace = Trace::open(&takes.folder(&open), &open, Path::new("/work/app")).unwrap();
        assert_eq!(keep_within(takes.0.path(), 0, &mine), Some(Gone::default()));
        assert_eq!([&open, &mine].map(|take| takes.names(take)), [ALL, ALL]);
        drop(trace);
        assert_eq!(takes.look(0).unwrap().recordings, 2);
        assert_eq!(
            [&open, &mine].map(|take| takes.names(take)),
            [["tape.jsonl"]; 2]
        );
    }

    /// A process that is killed while it makes an index leaves a part of one under a name that nobody asks for again.
    #[test]
    fn what_is_left_of_an_index_that_was_never_whole_goes_after_a_day() {
        let takes = Takes::new();
        let take = takes.with(100, HOUR);
        let folder = takes.folder(&take);
        for (name, hours) in [("index.db.41-0", 25), ("index.db.42-0", 1)] {
            fs::write(folder.join(name), "a part").unwrap();
            let file = File::open(folder.join(name)).unwrap();
            file.set_modified(SystemTime::now() - hours * HOUR).unwrap();
        }
        assert_eq!(
            takes.look(u64::MAX),
            Some(Gone {
                recordings: 0,
                bytes: 6
            })
        );
        assert_eq!(takes.names(&take).len(), ALL.len() + 1);
        assert!(
            folder.join("index.db.42-0").exists(),
            "somebody may be making that one"
        );
    }

    /// An agent that is still there notices that its recording is gone, and begins another one.
    #[test]
    fn an_agent_whose_recording_went_between_two_turns_begins_another() {
        let takes = Takes::new();
        let take = takes.with(5_000, HOUR);
        let trace = Trace::open(&takes.folder(&take), &take, Path::new("/work/app")).unwrap();
        trace.let_go();
        assert_eq!(takes.look(0).unwrap().recordings, 1);
        assert!(!trace.take_back());
        Trace::open(&takes.folder(&take), &take, Path::new("/work/app")).unwrap();
        assert!(takes.has_recording(&take));
    }

    #[test]
    fn nobody_looks_twice_a_day_and_nothing_else_is_touched() {
        let takes = Takes::new();
        let take = takes.with(5_000, HOUR);
        let elsewhere = tempfile::tempdir().unwrap();
        fs::write(
            elsewhere.path().join(trace::FILE),
            "{\"v\":\"recode-trace@v1\"}\n",
        )
        .unwrap();
        let link = TakeId::new();
        std::os::unix::fs::symlink(elsewhere.path(), takes.folder(&link)).unwrap();
        let stranger = takes.0.path().join("notes");
        fs::create_dir(&stranger).unwrap();
        fs::write(stranger.join(trace::FILE), "{\"v\":\"recode-trace@v1\"}\n").unwrap();

        let place = takes.0.path();
        let look = |most| keep_within(place, most, &TakeId::new());
        assert!(is_due(place), "nobody ever looked");
        assert_eq!(look(u64::MAX), Some(Gone::default()));
        assert!(!is_due(place));
        assert_eq!(look(0), None, "that was only just now");
        assert!(takes.has_recording(&take));
        let looked = File::open(place.join(LOOKED)).unwrap();
        looked.set_modified(SystemTime::now() - 25 * HOUR).unwrap();
        assert!(is_due(place));
        assert_eq!(look(0).unwrap().recordings, 1);
        assert!(elsewhere.path().join(trace::FILE).exists());
        assert!(stranger.join(trace::FILE).exists());
        assert_eq!(keep_within(&place.join("nowhere"), 0, &take), None);

        // A clock that was put back must not keep everybody from looking.
        looked
            .set_modified(SystemTime::now() + 1_000 * HOUR)
            .unwrap();
        assert!(is_due(place));
        assert_eq!(look(0), Some(Gone::default()));
        assert!(!is_due(place));
    }
}
