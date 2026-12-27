//! Turns that ended while the journal could not be changed: it was damaged, or something else kept it
//! locked for too long. They wait in `late.json` beside the journal, which is a journal too, and are
//! entered by whoever opens the journal next.
//!
//! So undo and rewind either know such a turn or answer with what is wrong. They never go on without it.

use super::{Opened, TurnUndoJournal, order};
use crate::state_file::{StateFile, StateFileError};
use std::path::Path;

pub(super) fn file(bucket: &Path) -> StateFile {
    StateFile::private(bucket.join("late.json"))
}

/// Enters the turn that `ended` holds, and that ends now, in the journal. When that is not possible the
/// turn waits.
pub(super) fn enter_now(bucket: &Path, mut ended: TurnUndoJournal) -> Result<(), StateFileError> {
    let opened = Opened::alone(bucket);
    // The number comes when the journal is open, and so above all that are in there.
    let order = order::next(bucket);
    ended
        .undo_stack
        .iter_mut()
        .for_each(|turn| turn.order = order);
    ended
        .missed
        .iter_mut()
        .for_each(|missed| missed.order = order);
    let entered = opened
        .and_then(|mut opened| opened.save_with(|journal| journal.take_in(ended.clone(), true)));
    entered.or_else(|_| {
        file(bucket).update(|late: &mut TurnUndoJournal| {
            late.take_in(ended, true);
            Ok(())
        })
    })
}

/// Whether a turn waits.
pub(super) fn is_any(bucket: &Path) -> Result<bool, StateFileError> {
    let late: TurnUndoJournal = file(bucket).read()?;
    Ok(!late.undo_stack.is_empty() || !late.missed.is_empty())
}

/// Enters the turns that wait.
pub(super) fn enter(bucket: &Path, opened: &mut Opened) -> Result<(), StateFileError> {
    if !is_any(bucket)? {
        return Ok(());
    }
    file(bucket).update(|late: &mut TurnUndoJournal| {
        let waiting = std::mem::take(late);
        opened.save_with(|journal| journal.take_in(waiting, false))
    })
}

impl TurnUndoJournal {
    /// Adds the turns of `other`, each where it belongs ([`TurnUndoJournal::place`]). One that is there
    /// already is skipped: a crash can leave a turn in both files.
    pub(super) fn take_in(&mut self, other: TurnUndoJournal, now: bool) {
        for mut turn in other.undo_stack {
            let is_same = |known: &super::TurnUndoEntry| {
                (known.created_ms, &known.label, &known.files)
                    == (turn.created_ms, &turn.label, &turn.files)
            };
            if self.undo_stack.iter().any(is_same) {
                continue;
            }
            turn.id = self.free_id(turn.created_ms);
            self.place(turn, now);
            // What was undone before belongs to a state that is gone.
            self.redo_stack.clear();
        }
        for missed in other.missed {
            self.push_missed(missed);
        }
        self.forget_until(other.dropped_ms);
    }
}
