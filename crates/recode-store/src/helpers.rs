//! A helper belongs to a single tool intent in one run. Sync its start before dispatch,
//! then its redacted report before notifying the parent. Delivering the report appends a
//! message and records its sequence in the same transaction. No helper is re-dispatched.
//!
//! # Limits
//! Only a committed report can survive a crash. A start without one is marked lost when
//! the conversation is reopened. Like all messages, reports must be redacted by the caller.

use crate::journal::require_run;
use crate::messages::{IndexText, append_in, check_message};
use crate::{Result, RunState, Store, StoreError};
use recode_core::{Block, Message, MessageKind, Role, RunId};
use rusqlite::{OptionalExtension, params};

text_enum! {
    /// The outcome of one turn-scoped background helper, distinct from report delivery.
    HelperState {
        /// Admitted, with no durable outcome yet.
        Running => "running",
        /// Produced a report.
        Completed => "completed",
        /// The helper failed or returned an error report.
        Failed => "failed",
        /// Closed by the parent without a report.
        Stopped => "stopped",
        /// The owner died before a report was recorded. Nothing was re-run.
        Lost => "lost",
    }
}

/// Content-free status of an individual background helper within a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundHelper {
    /// The unique tool call within this run.
    pub call_id: String,
    /// The number displayed as `bg1`, `bg2`, etc., local to one run.
    pub number: u32,
    /// Last committed state.
    pub state: HelperState,
    /// Sequence in the parent's append-only history, if already delivered.
    pub delivered_seq: Option<u64>,
}

fn check_report(message: &Message) -> Result<()> {
    check_message(message)?;
    if message.role != Role::User
        || message.meta.kind != MessageKind::HelperReport
        || !matches!(message.blocks.as_slice(), [Block::Text { .. }])
    {
        return Err(StoreError::BadMessage(
            "expected a text helper report".into(),
        ));
    }
    Ok(())
}

impl Store {
    /// Record a dispatch against a still-open intent. Only the process that owns the run
    /// can dispatch, and it can never register the same call twice.
    pub fn start_helper(&self, run: &RunId, call: &str, number: u32) -> Result<()> {
        self.write(|tx| {
            let inserted = tx.execute(
                "INSERT INTO background_helpers(run_id, call_id, number, state)
                 SELECT r.id, c.call_id, ?3, 'running' FROM runs r
                 JOIN tool_calls c ON c.run_id = r.id
                 WHERE r.id = ?1 AND c.call_id = ?2 AND r.owner = ?4 AND r.state = 'running'
                 AND c.outcome IS NULL AND c.tool IN ('delegate_investigation', 'delegate_edit')
                 ON CONFLICT DO NOTHING",
                params![run.as_str(), call, number, self.owner()],
            )?;
            if inserted != 1 {
                return Err(StoreError::BadCall(
                    "helper already started or missing its open intent".into(),
                ));
            }
            Ok(())
        })
    }

    /// Save a redacted result without adding a message in the middle of a tool batch.
    pub fn stage_helper_report(
        &self,
        run: &RunId,
        call: &str,
        message: &Message,
        failed: bool,
    ) -> Result<()> {
        check_report(message)?;
        let encoded = serde_json::to_string(message)
            .map_err(|_| StoreError::BadMessage("could not encode a helper report".into()))?;
        let state = if failed {
            HelperState::Failed
        } else {
            HelperState::Completed
        };
        self.write(|tx| {
            let updated = tx.execute(
                "UPDATE background_helpers SET pending_report = ?3, state = ?4
                 WHERE run_id = ?1 AND call_id = ?2 AND state = 'running'
                 AND EXISTS(SELECT 1 FROM runs WHERE id = ?1 AND state = 'running' AND owner = ?5)",
                params![run.as_str(), call, encoded, state.as_str(), self.owner()],
            )?;
            if updated != 1 {
                return Err(StoreError::ContextChanged);
            }
            Ok(())
        })
    }

    /// List all helpers of a run, in launch order, without reading their report contents.
    pub fn background_helpers(&self, run: &RunId) -> Result<Vec<BackgroundHelper>> {
        self.read(|db| {
            let mut stmt = db.prepare_cached(
                "SELECT call_id, number, state, delivered_seq FROM background_helpers
                 WHERE run_id = ?1 ORDER BY number",
            )?;
            let mut rows = stmt.query([run.as_str()])?;
            let mut records = Vec::new();
            while let Some(row) = rows.next()? {
                let state: String = row.get(2)?;
                records.push(BackgroundHelper {
                    call_id: row.get(0)?,
                    number: row.get(1)?,
                    state: HelperState::parse(&state)
                        .ok_or_else(|| StoreError::Corrupt("invalid helper state".into()))?,
                    delivered_seq: row.get(3)?,
                });
            }
            Ok(records)
        })
    }

    /// Deliver a committed report exactly once, returning `None` on a repeated delivery.
    /// A redacted stop/loss note may stand in for a missing report after cancellation or
    /// interruption. A concurrent completion already on disk wins over that note.
    pub fn deliver_helper_report(
        &self,
        run: &RunId,
        call: &str,
        stopped: Option<&Message>,
    ) -> Result<Option<Message>> {
        let now = self.now_ms();
        self.write(|tx| {
            let owner = require_run(tx, run)?;
            let fallback = match owner.state {
                RunState::Running if owner.owner == self.owner() => HelperState::Stopped,
                RunState::Interrupted => {
                    let later: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM runs WHERE take_id = ?1 AND seq > ?2)",
                        params![owner.take.as_str(), owner.seq],
                        |row| row.get(0),
                    )?;
                    if later {
                        return Err(StoreError::ContextChanged);
                    }
                    HelperState::Lost
                }
                _ => return Err(StoreError::ContextChanged),
            };
            let (pending, delivered): (Option<String>, Option<u64>) = tx
                .query_row(
                    "SELECT pending_report, delivered_seq FROM background_helpers
                 WHERE run_id = ?1 AND call_id = ?2",
                    params![run.as_str(), call],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .ok_or_else(|| StoreError::NoSuchCall("background helper".into()))?;
            if delivered.is_some() {
                return Ok(None);
            }
            let message = match pending {
                Some(body) => serde_json::from_str(&body)
                    .map_err(|_| StoreError::Corrupt("invalid helper report".into()))?,
                None => stopped.cloned().ok_or(StoreError::ContextChanged)?,
            };
            check_report(&message)?;
            let stored = append_in(tx, owner.take.as_str(), &message, &IndexText::Default, now)?;
            tx.execute(
                "UPDATE background_helpers SET pending_report = NULL, delivered_seq = ?3,
                    state = CASE WHEN state = 'running' THEN ?4 ELSE state END
                 WHERE run_id = ?1 AND call_id = ?2",
                params![run.as_str(), call, stored.seq, fallback.as_str()],
            )?;
            Ok(Some(stored.message))
        })
    }
}
