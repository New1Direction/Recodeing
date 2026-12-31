//! What calls did that putting the project's files back does not undo.
//!
//! # Limits
//!
//! - Which programs a command reached is not known, only how far it could reach. One that ran in the sandbox without a
//!   network can have changed the project, temporary folders and caches, and nothing else, so it is not told here.
//! - A tool of a server or of a plugin says itself whether it changes something.
//! - Notes and lessons that the agent saved, and pages that it only read, are not told.

use super::{Index, Result};
use crate::event::{Event, State};
use rusqlite::{OptionalExtension as _, params};
use serde::Serialize;

/// Tools of Recodeing that change the project's files or the conversation and nothing else, or whose helpers have their
/// calls told one by one. A name that is missing here is told, which errs on the safe side.
const ONLY_HERE: &[&str] = &[
    "batch_read",
    "checklist_update",
    "checkpoint",
    "delegate_edit",
    "delegate_edits",
    "delegate_investigation",
    "delegate_investigations",
    "delete_file",
    "move_file",
    "notes",
    "patch",
    "record_lesson",
    "swarm",
    "write_file",
];
/// The same for what `use_riff_tool` runs. The label of the call has the name.
const RIFFS_ONLY_HERE: &[&str] = &[
    "check_sources",
    "fetch_page",
    "make_chart",
    "make_diagram",
    "make_scene",
    "read_corrections",
    "research_parallel",
    "search_web",
];
/// Tools that start commands. How far one reached is known when the command was recorded.
const RUNS_COMMANDS: &[&str] = &["execute_command", "vm_exec", "run_trial"];
/// How many calls are looked at.
const MOST_CALLS: u32 = 100_000;

/// How far something could reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    /// A command in the sandbox that could use the network.
    Network,
    /// A command that ran without the sandbox.
    Computer,
    /// A tool that belongs to a server or a plugin, or that works outside the project.
    Service,
    /// A command, and nobody recorded where it ran.
    Unknown,
}

/// A call that can have changed something besides the project's files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Beyond {
    pub event: Event,
    pub reach: Reach,
}

impl Index {
    /// The calls from the event `from` on that can have changed something besides the project's files, at most `limit`.
    pub fn beyond(&self, from: i64, limit: u32) -> Result<Vec<Beyond>> {
        let mut calls = self.db.prepare_cached(
            "SELECT c.event FROM calls c JOIN events e ON e.id = c.event JOIN names n ON n.id = e.name \
             WHERE c.event >= ?1 AND c.effect > 0 AND e.state <> ?2 AND c.code IS NOT 'not_run' \
               AND n.name NOT IN (SELECT value FROM json_each(?3)) \
               AND NOT (n.name = 'use_riff_tool' AND e.label IN (SELECT value FROM json_each(?4))) \
             ORDER BY c.event LIMIT ?5",
        )?;
        let refused = State::Refused.number();
        let list = |names: &[&str]| serde_json::json!(names).to_string();
        let (tools, riffs) = (list(ONLY_HERE), list(RIFFS_ONLY_HERE));
        let calls = calls.query_map(params![from, refused, tools, riffs, MOST_CALLS], |row| {
            row.get(0)
        })?;
        let mut found = Vec::new();
        for call in calls {
            if found.len() >= limit as usize {
                break;
            }
            if let Some(event) = self.event(call?)?
                && let Some(reach) = self.reach_of(&event)?
            {
                found.push(Beyond { event, reach });
            }
        }
        Ok(found)
    }

    /// How far the call could reach. `None` when it could not reach anything besides the project.
    fn reach_of(&self, call: &Event) -> Result<Option<Reach>> {
        // The place that reaches furthest, when it started several.
        let mut places = self.db.prepare_cached(
            "SELECT n.name FROM events e JOIN names n ON n.id = e.name JOIN commands c ON c.event = e.id \
             WHERE e.parent = ?1 ORDER BY n.name = 'sandbox', n.name = 'online' LIMIT 1",
        )?;
        let place = places.query_row([call.id], |row| row.get::<_, String>(0));
        Ok(match place.optional()?.as_deref() {
            Some("sandbox") => None,
            Some("online") => Some(Reach::Network),
            Some("outside") => Some(Reach::Computer),
            Some(_) => Some(Reach::Unknown),
            None => {
                let tool = match call.name.as_str() {
                    "use_riff_tool" => &call.label,
                    name => name,
                };
                let is_command = RUNS_COMMANDS.contains(&tool);
                Some(if is_command {
                    Reach::Unknown
                } else {
                    Reach::Service
                })
            }
        })
    }
}
