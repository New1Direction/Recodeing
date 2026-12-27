//! Which of two turns came later. A clock can be set back, so the time does not say. Each turn gets a
//! number instead, higher than all before it, when it ends or when a look at it is taken.
//!
//! The number is the length of the file `order` beside the journal, after a byte was added to it. The
//! system adds each byte at the end, so no two get the same number, in one program or in several, and
//! nobody has to wait for a lock.
//!
//! # Limits
//!
//! - Turns of 1.31.0 and earlier have no number, nor has one for which the byte could not be written, as
//!   on a full disk. A turn that ends now comes after them. Between them and one that waited for the
//!   journal the time decides, as before.
//! - The file grows by a byte with each tool call that may change files.

use super::{Missed, TurnUndoEntry, TurnUndoJournal, create_private_dir};
use std::fs::File;
use std::io::{self, Seek as _, Write as _};
use std::path::Path;

const FILE: &str = "order";

/// The next number, or 0 when there is none to be had.
pub(super) fn next(bucket: &Path) -> u64 {
    let take = || -> io::Result<u64> {
        create_private_dir(bucket)?;
        let mut options = File::options();
        let mut file = options.append(true).create(true).open(bucket.join(FILE))?;
        file.write_all(b".")?;
        // After its own byte, wherever others have added theirs since.
        file.stream_position()
    };
    take().unwrap_or(0)
}

/// After a power cut the file can be shorter than it was. The next number is still above those in the
/// journal.
pub(super) fn catch_up(bucket: &Path, journal: &TurnUndoJournal) {
    let entries = journal.undo_stack.iter().chain(&journal.redo_stack);
    let highest = entries.map(|entry| entry.order).max().unwrap_or(0);
    let file = bucket.join(FILE);
    if highest == 0 || file.metadata().is_ok_and(|file| file.len() >= highest) {
        return;
    }
    let mut options = File::options();
    let file = options.write(true).create(true).truncate(false).open(file);
    // Without it the turns still go by the numbers they have.
    let _ = file.and_then(|file| file.set_len(highest));
}

/// When something was done to the files: its number, and the time for want of one.
#[derive(Clone, Copy, Debug)]
pub(super) struct Moment {
    order: u64,
    ms: u64,
}

impl Moment {
    pub(super) fn of(entry: &TurnUndoEntry) -> Self {
        let (order, ms) = (entry.order, entry.created_ms);
        Self { order, ms }
    }

    fn of_missed(missed: &Missed) -> Self {
        let (order, ms) = (missed.order, missed.created_ms);
        Self { order, ms }
    }

    pub(super) fn new(order: u64, ms: u64) -> Self {
        Self { order, ms }
    }

    pub(super) fn is_after(self, other: Self) -> bool {
        match (self.order, other.order) {
            (0, _) | (_, 0) => self.ms > other.ms,
            (own, other) => own > other,
        }
    }
}

impl TurnUndoJournal {
    /// Puts `entry` after every turn that came before it. One that ends `now` comes after all without a
    /// number.
    pub(super) fn place(&mut self, entry: TurnUndoEntry, now: bool) {
        let moment = Moment::of(&entry);
        let is_later = |other: &&TurnUndoEntry| {
            let known_before = now && (other.order == 0 || moment.order == 0);
            !known_before && Moment::of(other).is_after(moment)
        };
        let later = self.undo_stack.iter().rev().take_while(is_later).count();
        let at = self.undo_stack.len() - later;
        self.undo_stack.insert(at, entry);
        self.drop_oldest();
    }

    /// The files without a copy that turns changed at `from` or later.
    pub(super) fn missed_from(&self, from: Moment) -> Vec<String> {
        let is_later = |missed: &&Missed| !from.is_after(Moment::of_missed(missed));
        super::rewind::names(self.missed.iter().filter(is_later))
    }

    /// Of the newest turn that is known, and of those after it.
    pub(super) fn missed_lately(&self) -> Vec<String> {
        let newest = self.undo_stack.last().or(self.redo_stack.last());
        self.missed_from(newest.map_or(Moment::new(0, 0), Moment::of))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_get_the_same_number() {
        let bucket = tempfile::tempdir().unwrap();
        let mut numbers: Vec<u64> = std::thread::scope(|scope| {
            let take = || (0..50).map(|_| next(bucket.path())).collect::<Vec<_>>();
            let threads: Vec<_> = (0..4).map(|_| scope.spawn(take)).collect();
            let taken = threads.into_iter().map(|thread| thread.join().unwrap());
            taken.flatten().collect()
        });
        numbers.sort_unstable();
        assert!(numbers.into_iter().eq(1..=200));
    }

    #[test]
    fn a_file_that_lost_its_end_goes_on_above_the_turns_that_are_known() {
        let bucket = tempfile::tempdir().unwrap();
        let entry = TurnUndoEntry {
            id: "turn-1".into(),
            created_ms: 1,
            order: 7,
            label: String::new(),
            files: Vec::new(),
            touches_app_db: false,
            message: None,
            turns: Vec::new(),
            cut_off: None,
        };
        let journal = TurnUndoJournal {
            undo_stack: vec![entry],
            ..TurnUndoJournal::default()
        };
        assert_eq!(next(bucket.path()), 1);
        catch_up(bucket.path(), &journal);
        assert_eq!(next(bucket.path()), 8);
        catch_up(bucket.path(), &journal);
        assert_eq!(next(bucket.path()), 9);
    }
}
