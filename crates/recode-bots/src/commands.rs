//! What you can do to a bot: create it, talk to it, pause it, cancel work, and answer Needs you.
//! These write durable state; the controller acts on it at its next pass.

use crate::controller::{publish_action, publish_op_id};
use crate::db::{immediate, now_ms};
use crate::error::{BotsError, Result};
use crate::model::{Bot, BotState, InboxItem, NewBot, Rule, Task, TaskState};
use crate::store::bots::{self, BotUpdate};
use crate::store::{events, inbox, ops, tasks};
use rusqlite::Connection;
use serde::Deserialize;

const MAX_MESSAGE: usize = 20_000;

fn note(
    conn: &Connection,
    bot_id: &str,
    task_id: Option<&str>,
    kind: &str,
    actor: &str,
    text: &str,
) -> Result<i64> {
    events::append(
        conn,
        &events::NewEvent {
            bot_id,
            task_id,
            kind,
            actor,
            text,
            data: None,
        },
    )
}

pub fn create_bot(conn: &Connection, new: &NewBot) -> Result<Bot> {
    let bot = bots::create(conn, new)?;
    let text = format!(
        "Created the bot \"{}\". Responsibility: {}",
        bot.name, bot.responsibility
    );
    note(
        conn,
        &bot.id,
        None,
        "bot_created",
        events::actor::CONTROLLER,
        &text,
    )?;
    Ok(bot)
}

/// Add your message to the conversation. Returns its sequence number.
pub fn send_message(conn: &Connection, bot_id: &str, text: &str) -> Result<i64> {
    let bot = bots::get(conn, bot_id)?;
    if bot.state == BotState::Archived {
        return Err(BotsError::Conflict("this bot is archived".into()));
    }
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_MESSAGE {
        return Err(BotsError::invalid(format!(
            "a message needs 1 to {MAX_MESSAGE} characters"
        )));
    }
    note(
        conn,
        bot_id,
        None,
        "user_message",
        events::actor::USER,
        text,
    )
}

/// Change settings or lifecycle. Archiving cancels unfinished work that can be cancelled.
pub fn update_bot(conn: &mut Connection, bot_id: &str, change: &BotUpdate) -> Result<Bot> {
    immediate(conn, |tx| {
        let before = bots::get(tx, bot_id)?;
        let bot = bots::update(tx, bot_id, change)?;
        if before.state != bot.state {
            let text = match bot.state {
                BotState::Active => "Resumed.",
                BotState::Paused => "Paused. Running workers finish; nothing new starts.",
                BotState::Archived => "Archived. Unfinished work was cancelled.",
            };
            note(tx, bot_id, None, "bot_state", events::actor::USER, text)?;
        }
        if bot.state == BotState::Archived {
            for task in tasks::list(tx, bot_id)? {
                if task.state.can_move_to(TaskState::Cancelled) {
                    tasks::transition(tx, &task.id, task.state, TaskState::Cancelled)?;
                    inbox::close_for_task(tx, &task.id, "withdrawn", "the bot was archived")?;
                }
            }
        }
        Ok(bot)
    })
}

/// Cancel a task. A running worker is stopped by the controller at its next pass.
pub fn cancel_task(conn: &mut Connection, bot_id: &str, task_id: &str) -> Result<Task> {
    immediate(conn, |tx| {
        let task = tasks::get(tx, task_id)?;
        if task.bot_id != bot_id {
            return Err(BotsError::not_found("task", task_id));
        }
        if task.state.is_terminal() {
            return Ok(task);
        }
        tasks::transition(tx, task_id, task.state, TaskState::Cancelled)?;
        inbox::close_for_task(tx, task_id, "withdrawn", "you cancelled the task")?;
        let text = format!("You cancelled \"{}\".", task.title);
        note(
            tx,
            bot_id,
            Some(task_id),
            "task_cancelled",
            events::actor::USER,
            &text,
        )?;
        tasks::get(tx, task_id)
    })
}

/// Your answer to a Needs-you item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Approve,
    Reject,
    RequestChanges,
    Reply,
    Snooze,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Answer {
    pub decision: Decision,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub snooze_until_ms: Option<i64>,
}

pub fn answer(conn: &mut Connection, item_id: &str, answer: &Answer) -> Result<InboxItem> {
    let result = immediate(conn, |tx| answer_in(tx, item_id, answer));
    if let Err(BotsError::Conflict(msg)) = &result {
        // A stale approval is recorded even though the answer itself was refused.
        if msg.contains("out of date") {
            let item = inbox::get(conn, item_id)?;
            if matches!(item.state.as_str(), "open" | "snoozed") {
                inbox::resolve(conn, item_id, "stale", Some(msg))?;
                note(
                    conn,
                    &item.bot_id,
                    item.task_id.as_deref(),
                    "stale",
                    events::actor::CONTROLLER,
                    msg,
                )?;
            }
        }
    }
    result?;
    inbox::get(conn, item_id)
}

fn answer_in(tx: &Connection, item_id: &str, answer: &Answer) -> Result<()> {
    let item = inbox::get(tx, item_id)?;
    if !matches!(item.state.as_str(), "open" | "snoozed") {
        return Err(BotsError::Conflict(format!(
            "this item was already {}",
            item.state
        )));
    }
    let bot = bots::get(tx, &item.bot_id)?;
    let action = item
        .action
        .get("kind")
        .and_then(|k| k.as_str())
        .unwrap_or("");
    match answer.decision {
        Decision::Snooze => {
            let until = answer
                .snooze_until_ms
                .filter(|t| *t > now_ms())
                .ok_or_else(|| BotsError::invalid("snooze needs a time in the future"))?;
            inbox::snooze(tx, item_id, until)
        }
        Decision::Reply => reply(tx, &bot, &item, &answer.text),
        Decision::Approve => approve(tx, &bot, &item, action),
        Decision::Reject => reject(tx, &bot, &item, action, &answer.text),
        Decision::RequestChanges => request_changes(tx, &bot, &item, action, &answer.text),
    }
}

fn reply(tx: &Connection, bot: &Bot, item: &InboxItem, text: &str) -> Result<()> {
    let text = text.trim();
    if text.is_empty() {
        return Err(BotsError::invalid("a reply needs text"));
    }
    inbox::resolve(tx, &item.id, "answered", Some(text))?;
    let body = format!("You answered \"{}\": {text}", item.title);
    note(
        tx,
        &bot.id,
        item.task_id.as_deref(),
        "inbox_answer",
        events::actor::USER,
        &body,
    )?;
    Ok(())
}

fn task_of(tx: &Connection, item: &InboxItem) -> Result<Task> {
    let id = item
        .task_id
        .as_deref()
        .ok_or_else(|| BotsError::invalid("this item has no task"))?;
    tasks::get(tx, id)
}

fn approve(tx: &Connection, bot: &Bot, item: &InboxItem, action: &str) -> Result<()> {
    match action {
        "publish_pr" => approve_publish(tx, bot, item),
        "start_task" => {
            let task = task_of(tx, item)?;
            tasks::transition(tx, &task.id, TaskState::Blocked, TaskState::Queued)?;
            inbox::resolve(tx, &item.id, "approved", None)?;
            note(
                tx,
                &bot.id,
                Some(&task.id),
                "approved",
                events::actor::USER,
                &format!("You approved starting \"{}\".", task.title),
            )?;
            Ok(())
        }
        "retry_publish" => {
            let task = task_of(tx, item)?;
            tasks::transition(tx, &task.id, TaskState::Blocked, TaskState::Publishing)?;
            ops::reset(tx, &publish_op_id(&task.id))?;
            tasks::set_failure(tx, &task.id, None)?;
            inbox::resolve(tx, &item.id, "approved", None)?;
            note(
                tx,
                &bot.id,
                Some(&task.id),
                "approved",
                events::actor::USER,
                &format!("You asked to try publishing \"{}\" again.", task.title),
            )?;
            Ok(())
        }
        "act_on_event" => {
            let event = item.action.get("event").cloned().unwrap_or_default();
            let text = event
                .get("text")
                .and_then(|t| t.as_str())
                .unwrap_or_default()
                .to_owned();
            inbox::resolve(tx, &item.id, "approved", None)?;
            events::append(
                tx,
                &events::NewEvent {
                    bot_id: &bot.id,
                    task_id: None,
                    kind: "repo_event",
                    actor: events::actor::TRIGGER,
                    text: &text,
                    data: Some(event),
                },
            )?;
            Ok(())
        }
        _ => reply(tx, bot, item, &format!("Approved. {}", item.recommendation)),
    }
}

/// Approve publishing exactly the patch that was reviewed.
fn approve_publish(tx: &Connection, bot: &Bot, item: &InboxItem) -> Result<()> {
    let task = task_of(tx, item)?;
    if task.state != TaskState::AwaitingApproval {
        return Err(BotsError::Conflict(format!(
            "this approval is out of date: the task is now {}",
            task.state.as_str()
        )));
    }
    if bot.policy.publish_pr == Rule::Deny {
        return Err(BotsError::Conflict(
            "this approval is out of date: opening pull requests is now off for this bot".into(),
        ));
    }
    let current = inbox::action_hash(&publish_action(bot, &task));
    let reviewed = item.action_hash.as_deref().unwrap_or_default();
    if current != reviewed || inbox::action_hash(&item.action) != reviewed {
        return Err(BotsError::Conflict(
            "this approval is out of date: the patch, branch or repository changed after it was requested".into(),
        ));
    }
    let mut outcomes = task.outcomes.clone();
    outcomes.approved = true;
    tasks::set_outcomes(tx, &task.id, &outcomes)?;
    tasks::transition(
        tx,
        &task.id,
        TaskState::AwaitingApproval,
        TaskState::Publishing,
    )?;
    inbox::resolve(tx, &item.id, "approved", None)?;
    let text = format!("You approved \"{}\". Opening a pull request.", task.title);
    note(
        tx,
        &bot.id,
        Some(&task.id),
        "approved",
        events::actor::USER,
        &text,
    )?;
    Ok(())
}

fn reject(tx: &Connection, bot: &Bot, item: &InboxItem, action: &str, text: &str) -> Result<()> {
    let why = if text.trim().is_empty() {
        "no reason given"
    } else {
        text.trim()
    };
    match action {
        "publish_pr" | "start_task" | "retry_publish" => {
            let task = task_of(tx, item)?;
            inbox::resolve(tx, &item.id, "rejected", Some(why))?;
            if !task.state.is_terminal() {
                tasks::fail(tx, &task.id, task.state, &format!("rejected by you: {why}"))?;
            }
            let body = format!("You rejected \"{}\": {why}", task.title);
            note(
                tx,
                &bot.id,
                Some(&task.id),
                "inbox_answer",
                events::actor::USER,
                &body,
            )?;
            Ok(())
        }
        "act_on_event" => {
            inbox::resolve(tx, &item.id, "rejected", Some(why))?;
            note(
                tx,
                &bot.id,
                None,
                "ignored",
                events::actor::USER,
                &format!("You chose not to act on: {}", item.title),
            )?;
            Ok(())
        }
        _ => reply(tx, bot, item, &format!("No. {why}")),
    }
}

fn request_changes(
    tx: &Connection,
    bot: &Bot,
    item: &InboxItem,
    action: &str,
    text: &str,
) -> Result<()> {
    let text = text.trim();
    if text.is_empty() {
        return Err(BotsError::invalid("say what should change"));
    }
    if action != "publish_pr" {
        return reply(tx, bot, item, text);
    }
    let task = task_of(tx, item)?;
    if task.state != TaskState::AwaitingApproval {
        return Err(BotsError::Conflict(format!(
            "this approval is out of date: the task is now {}",
            task.state.as_str()
        )));
    }
    tasks::append_context(
        tx,
        &task.id,
        &format!("Changes requested by the user: {text}"),
    )?;
    tasks::transition(tx, &task.id, TaskState::AwaitingApproval, TaskState::Queued)?;
    inbox::resolve(tx, &item.id, "changes_requested", Some(text))?;
    let body = format!("You asked for changes to \"{}\": {text}", task.title);
    note(
        tx,
        &bot.id,
        Some(&task.id),
        "inbox_answer",
        events::actor::USER,
        &body,
    )?;
    Ok(())
}

/// Add something for the bot to remember, as your instruction. The note itself becomes the
/// evidence: an event in the conversation.
pub fn add_user_memory(
    conn: &mut Connection,
    bot_id: &str,
    kind: &str,
    text: &str,
) -> Result<crate::model::MemoryEntry> {
    immediate(conn, |tx| {
        bots::get(tx, bot_id)?;
        let body = format!("Remember: {}", text.trim());
        let seq = note(tx, bot_id, None, "memory_note", events::actor::USER, &body)?;
        let entry = crate::store::memory::add(
            tx,
            bot_id,
            &crate::store::memory::NewMemory {
                scope: "project".into(),
                kind: kind.into(),
                status: "user_instruction".into(),
                text: text.into(),
                sources: vec![serde_json::json!({"event": seq})],
            },
        )?;
        Ok(entry)
    })
}

/// Correct an entry: the old one is kept, marked as replaced by your corrected text.
pub fn correct_memory(
    conn: &mut Connection,
    bot_id: &str,
    id: &str,
    text: &str,
) -> Result<crate::model::MemoryEntry> {
    immediate(conn, |tx| {
        let old = crate::store::memory::get(tx, id)?;
        let body = format!("Correction: {}", text.trim());
        let seq = note(tx, bot_id, None, "memory_note", events::actor::USER, &body)?;
        crate::store::memory::supersede(
            tx,
            bot_id,
            id,
            &crate::store::memory::NewMemory {
                scope: old.scope.clone(),
                kind: old.kind.clone(),
                status: "user_instruction".into(),
                text: text.into(),
                sources: vec![serde_json::json!({"event": seq})],
            },
        )
    })
}

/// Everything the bot remembers, with evidence, as `recode-bot-memory@v1` JSON. Deleted entries
/// are left out.
/// What a memory entry rests on: each source resolved to the message, task or artifact it names.
/// A source that no longer resolves is reported as missing, never dropped.
pub fn memory_evidence(
    conn: &Connection,
    bot_id: &str,
    memory_id: &str,
) -> Result<serde_json::Value> {
    let entry = crate::store::memory::get(conn, memory_id)?;
    if entry.bot_id != bot_id {
        return Err(BotsError::not_found("memory", memory_id));
    }
    if entry.deleted_at_ms.is_some() {
        return Err(BotsError::Conflict(
            "this memory was deleted, with its sources".into(),
        ));
    }
    let sources = entry
        .sources
        .iter()
        .map(|source| resolve_source(conn, bot_id, source))
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::json!({"memory": entry, "sources": sources}))
}

fn resolve_source(
    conn: &Connection,
    bot_id: &str,
    source: &serde_json::Value,
) -> Result<serde_json::Value> {
    let missing = || serde_json::json!({"kind": "missing", "source": source});
    if let Some(seq) = source.get("event").and_then(serde_json::Value::as_i64) {
        return Ok(events::get(conn, bot_id, seq)?.map_or_else(missing, |e| {
            serde_json::json!({"kind": "event", "seq": seq, "event": {
                "kind": e.kind, "actor": e.actor, "text": e.text, "created_at_ms": e.created_at_ms,
            }})
        }));
    }
    if let Some(id) = source.get("task").and_then(serde_json::Value::as_str) {
        return match tasks::get(conn, id) {
            Ok(t) if t.bot_id == bot_id => Ok(serde_json::json!({"kind": "task", "task": {
                "id": t.id, "title": t.title, "state": t.state.as_str(),
            }})),
            Ok(_) | Err(BotsError::NotFound { .. }) => Ok(missing()),
            Err(e) => Err(e),
        };
    }
    if let Some(id) = source.get("artifact").and_then(serde_json::Value::as_str) {
        return match crate::store::artifacts::get(conn, id) {
            Ok(a) if a.bot_id == bot_id => Ok(serde_json::json!({"kind": "artifact", "artifact": {
                "id": a.id, "kind": a.kind, "label": a.label, "bytes": a.bytes,
                "created_at_ms": a.created_at_ms,
            }})),
            Ok(_) | Err(BotsError::NotFound { .. }) => Ok(missing()),
            Err(e) => Err(e),
        };
    }
    Ok(missing())
}

pub fn export_memory(conn: &Connection, bot_id: &str) -> Result<serde_json::Value> {
    let bot = bots::get(conn, bot_id)?;
    let entries: Vec<crate::model::MemoryEntry> = crate::store::memory::list(conn, bot_id)?
        .into_iter()
        .filter(|e| e.deleted_at_ms.is_none())
        .collect();
    Ok(serde_json::json!({
        "format": "recode-bot-memory@v1",
        "bot": {"id": bot.id, "name": bot.name},
        "exported_at_ms": now_ms(),
        "entries": entries,
    }))
}
