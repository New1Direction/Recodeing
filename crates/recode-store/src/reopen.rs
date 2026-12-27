//! Adding to a take whose run died, without racing another process that does the same, and asking
//! whether an agent is at work in a project.

use crate::messages::{IndexText, append_in};
use crate::store::{Result, Store};
use crate::takes::require_take_exists;
use recode_core::{Message, TakeId};
use rusqlite::params;

impl Store {
    /// Append messages only if nobody else has touched the take: its newest message is still
    /// number `last_seq` (0 for none) and no run of it is running. Returns whether they were
    /// added; all of them are, or none.
    ///
    /// Two programs can open the conversation a killed process left at the same moment. Each
    /// reads it, sees tool calls without a result and answers them. This lets the first one in
    /// and tells the other to read again.
    pub fn append_if_unchanged(
        &self,
        take: &TakeId,
        last_seq: u64,
        messages: &[Message],
    ) -> Result<bool> {
        let now = self.now_ms();
        self.write(|tx| {
            require_take_exists(tx, take)?;
            let unchanged: bool = tx.query_row(
                "SELECT COALESCE((SELECT MAX(seq) FROM messages WHERE take_id = ?1), 0) = ?2 \
                   AND NOT EXISTS(SELECT 1 FROM runs WHERE take_id = ?1 AND state = 'running')",
                params![take.as_str(), last_seq],
                |row| row.get(0),
            )?;
            if unchanged {
                for message in messages {
                    append_in(tx, take.as_str(), message, &IndexText::Default, now)?;
                }
            }
            Ok(unchanged)
        })
    }

    /// Whether a turn is running in the project at `root`, in any of its takes. Call
    /// [`Store::recover`] first: until then the turns of dead processes count as running.
    pub fn is_running_in(&self, root: &str) -> Result<bool> {
        self.read(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM runs JOIN takes ON takes.id = runs.take_id \
                   WHERE runs.state = 'running' AND takes.project_root = ?1)",
                [root],
                |row| row.get(0),
            )?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewTake, RunOutcome};
    use recode_core::{Gain, ModelRef, RunId, StopReason};

    #[test]
    fn only_the_first_of_two_writers_that_read_the_same_state_gets_in() {
        let store = Store::open_in_memory().unwrap();
        let model = ModelRef::new("mock", "m");
        let take = store
            .create_take(&NewTake::new("/w", "/w", Gain::Hot, model))
            .unwrap()
            .id;
        let two = [Message::user("a"), Message::user("b")];
        assert!(store.append_if_unchanged(&take, 0, &two).unwrap());
        assert!(!store.append_if_unchanged(&take, 0, &two[..1]).unwrap());
        assert!(!store.append_if_unchanged(&take, 1, &[]).unwrap());
        assert_eq!(store.messages(&take).unwrap().len(), 2);

        // A run that has started owns the conversation, even before it writes anything.
        let run = RunId::new();
        store.start_run(&take, &run).unwrap();
        let next = [Message::user("c")];
        assert!(!store.append_if_unchanged(&take, 2, &next).unwrap());
        let stop = StopReason::EndTurn;
        store.end_run(&run, &RunOutcome::Finished { stop }).unwrap();
        assert!(store.append_if_unchanged(&take, 2, &next).unwrap());
    }
    #[test]
    fn a_running_turn_is_seen_in_its_own_project_only() {
        let store = Store::open_in_memory().unwrap();
        let model = ModelRef::new("mock", "m");
        let new = NewTake::new("/w", "/w", Gain::Hot, model);
        let take = store.create_take(&new).unwrap().id;
        assert!(!store.is_running_in("/w").unwrap());

        let run = RunId::new();
        store.start_run(&take, &run).unwrap();
        assert!(store.is_running_in("/w").unwrap());
        assert!(!store.is_running_in("/w/inner").unwrap());
        assert!(!store.is_running_in("/").unwrap());

        let stop = StopReason::EndTurn;
        store.end_run(&run, &RunOutcome::Finished { stop }).unwrap();
        assert!(!store.is_running_in("/w").unwrap());
    }
}
