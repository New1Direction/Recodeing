//! `recode undo` and `recode redo`: the files that a turn changed in the project in this folder.
//! What is done, refused and said is [`recode_agent::recovery`]'s, as in the terminal UI. No model
//! is asked and nothing is sent.

use crate::optional::Feature;
use anyhow::{Context as _, Result, anyhow};
use clap::Args;
use recode_agent::recovery::{Recovery, RecoveryError, recorded_text, redone_text, undone_text};
use recode_agent::turn_undo::{CutOff, TurnUndoEntry, TurnUndoOutcome, TurnUndoStatus};
use recode_core::Coded;
use recode_core::paths::Dirs;
use recode_tape::redact::redact_string;
use serde_json::{Value, json};
use std::io::Write as _;
use std::path::PathBuf;

/// What `--json` prints.
const FORMAT: &str = "recode-undo@v1";
/// What to type to take an undo back.
const REDO: &str = "recode redo";

#[derive(Debug, Args)]
pub(crate) struct UndoArgs {
    /// The turn to undo, as `--list` shows it. Without an ID, the newest one.
    #[arg(value_name = "ID", conflicts_with = "list")]
    id: Option<String>,
    /// Show the recorded turns, the newest first, and change nothing.
    #[arg(long)]
    list: bool,
    /// Print one JSON object (`recode-undo@v1`), for a refusal too.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub(crate) struct RedoArgs {
    /// Print one JSON object (`recode-undo@v1`), for a refusal too.
    #[arg(long)]
    json: bool,
}

/// What `recode capabilities` says about undoing, going back and opening again.
pub(crate) fn capabilities() -> Value {
    let acp = Feature::Acp.is_built();
    let acp_commands: &[&str] = if acp { &["undo", "redo"] } else { &[] };
    json!({
        "undo_command": "recode undo",
        "undo_list_flag": "--list",
        "redo_command": REDO,
        "json_flag": "--json",
        "json_format": FORMAT,
        "undo_scope": "files_of_one_turn_in_the_current_folder",
        "undo_all_or_nothing": true,
        "file_changed_since_the_turn": "refused",
        "turn_running_in_the_project": "refused",
        "turns_without_saving_recorded": false,
        "killed_turns_recorded": "up_to_the_call_that_was_running",
        "plain_chat_commands": ["/undo", "/redo", "/rewind"],
        "resume_flag": "--resume",
        "acp_session_load": acp,
        "acp_session_load_asks_a_model": false,
        "acp_commands": acp_commands,
    })
}

pub(crate) fn undo(args: &UndoArgs) -> Result<()> {
    let here = here()?;
    // `/undo list` is what a person knows from the chats, and no ID looks like it.
    if args.list || args.id.as_deref() == Some("list") {
        let listed = here.and_then(|here| here.recorded()).map(|recorded| {
            let text = recorded_text(&recorded, usize::MAX);
            (text, list_report(&recorded))
        });
        return say("list", args.json, listed);
    }
    let undone = here.and_then(|here| here.undo(args.id.as_deref()));
    let undone = undone.map(|undone| (undone_text(&undone, REDO), report("undo", &undone)));
    say("undo", args.json, undone)
}

pub(crate) fn redo(args: &RedoArgs) -> Result<()> {
    let redone = here()?.and_then(|here| here.redo());
    let redone = redone.map(|redone| (redone_text(&redone), report("redo", &redone)));
    say("redo", args.json, redone)
}

/// The project in this folder. The inner error is one that `--json` reports.
fn here() -> Result<Result<Recovery, RecoveryError>> {
    let folder: PathBuf = std::env::current_dir().context("cannot find the current directory")?;
    Ok(Recovery::in_folder(&folder, &Dirs::from_env()?))
}

fn report(action: &str, done: &TurnUndoOutcome) -> Value {
    let report = json!({
        "format": FORMAT, "ok": true, "action": action, "id": done.id,
        "label": redact_string(&done.label).0, "files": done.files_changed,
        "app_db": done.touches_app_db,
    });
    with_missed(with_cut_off(report, done.cut_off.as_ref()), &done.missed)
}

/// Names in `report` the changed files of which there is no copy. Without any there is no such key.
fn with_missed(mut report: Value, missed: &[String]) -> Value {
    if !missed.is_empty() {
        report["not_kept"] = json!(missed);
    }
    report
}

/// Says in `report` that the turn was cut off, and in which call. Other turns have no such key. What only
/// a turn has that could not save its notes is left out of the others.
fn with_cut_off(mut report: Value, cut_off: Option<&CutOff>) -> Value {
    let Some(cut_off) = cut_off else {
        return report;
    };
    report["cut_off"] = json!({ "during": cut_off.during });
    if !cut_off.calls.is_empty() {
        report["cut_off"]["calls"] = json!(cut_off.calls);
    }
    if cut_off.note_lost {
        report["cut_off"]["note_lost"] = json!(true);
    }
    report
}

fn list_report(recorded: &TurnUndoStatus) -> Value {
    let newest_first = |entries: &[TurnUndoEntry]| -> Vec<Value> {
        let shown = |entry: &TurnUndoEntry| {
            let files: Vec<&str> = entry.files.iter().map(|file| file.path.as_str()).collect();
            let shown = json!({
                "id": entry.id, "created_ms": entry.created_ms,
                "label": redact_string(&entry.label).0, "files": files,
                "app_db": entry.touches_app_db,
            });
            with_cut_off(shown, entry.cut_off.as_ref())
        };
        entries.iter().rev().map(shown).collect()
    };
    let report = json!({
        "format": FORMAT, "ok": true, "action": "list",
        "undo": newest_first(&recorded.undo_entries), "redo": newest_first(&recorded.redo_entries),
    });
    with_missed(report, &recorded.missed)
}

/// Prints what happened. A refusal is an error, so the command ends with exit code 1.
fn say(action: &str, json: bool, done: Result<(String, Value), RecoveryError>) -> Result<()> {
    let (text, report, refused) = match done {
        Ok((text, report)) => (redact_string(&text).0, report, None),
        Err(error) => {
            let message = redact_string(&error.to_string()).0;
            let report = json!({
                "format": FORMAT, "ok": false, "action": action, "code": error.code(),
                "message": message,
            });
            (String::new(), report, Some(message))
        }
    };
    let mut stdout = std::io::stdout().lock();
    if json {
        let report = serde_json::to_string_pretty(&report)?;
        writeln!(stdout, "{}", crate::json_terminal_safe(&report))?;
    } else if refused.is_none() {
        writeln!(stdout, "{}", crate::terminal_safe(&text))?;
    }
    match refused {
        Some(message) => Err(anyhow!("{message}")),
        None => Ok(()),
    }
}
