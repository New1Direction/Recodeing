//! Applying a lead agent's actions. Every action is checked against the bot's policy and limits
//! here, in deterministic code. A refused action is recorded in the conversation (the lead sees
//! it on its next wake) and the rest of the block still applies.

use crate::actions::{Actions, Ask, Integrate, Remember, Verdict};
use crate::cloud_model::{DeliveryMode, effective_delivery_mode};
use crate::error::{BotsError, Result};
use crate::model::{Bot, Rule, Task, TaskSpec, TaskState};
use crate::store::memory::{self, NewMemory};
use crate::store::releases::{self, NewRelease};
use crate::store::tasks::{self, TaskOrigin};
use crate::store::{artifacts, events, inbox};
use rusqlite::Connection;
use std::collections::HashMap;

fn note(tx: &Connection, bot: &Bot, task_id: Option<&str>, kind: &str, text: &str) -> Result<()> {
    events::append(
        tx,
        &events::NewEvent {
            bot_id: &bot.id,
            task_id,
            kind,
            actor: events::actor::CONTROLLER,
            text,
            data: None,
        },
    )?;
    Ok(())
}

/// Storage problems abort the block; anything else is a refusal the lead can read.
fn refused(tx: &Connection, bot: &Bot, what: &str, result: Result<()>) -> Result<()> {
    match result {
        Ok(()) => Ok(()),
        Err(e @ (BotsError::Db(_) | BotsError::Io(_) | BotsError::Json(_))) => Err(e),
        Err(e) => note(tx, bot, None, "refused", &format!("Not done: {what}: {e}")),
    }
}

pub(crate) fn apply(tx: &Connection, bot: &Bot, actions: &Actions) -> Result<()> {
    let mut keys: HashMap<String, String> = HashMap::new();
    for spec in &actions.tasks {
        let result = create_task(tx, bot, spec, &mut keys);
        refused(tx, bot, &format!("create task \"{}\"", spec.title), result)?;
    }
    for integrate in &actions.integrate {
        let result = create_integration(tx, bot, integrate, &mut keys);
        refused(tx, bot, &format!("combine \"{}\"", integrate.title), result)?;
    }
    for verdict in &actions.accept {
        let result = accept(tx, bot, verdict, &keys);
        refused(tx, bot, &format!("accept {}", verdict.task), result)?;
    }
    for verdict in &actions.reject {
        let result = reject(tx, bot, verdict, &keys);
        refused(tx, bot, &format!("reject {}", verdict.task), result)?;
    }
    for id in &actions.cancel {
        let result = cancel(tx, bot, id, &keys);
        refused(tx, bot, &format!("cancel {id}"), result)?;
    }
    for ask in &actions.ask {
        let result = ask_user(tx, bot, ask, &keys);
        refused(tx, bot, &format!("ask \"{}\"", ask.title), result)?;
    }
    for remember in &actions.remember {
        let result = record_memory(tx, bot, remember);
        refused(tx, bot, "record a memory", result)?;
    }
    Ok(())
}

/// A task named by id, by a key from this block, or by an existing key.
fn resolve(tx: &Connection, bot: &Bot, name: &str, keys: &HashMap<String, String>) -> Result<Task> {
    if let Some(id) = keys.get(name) {
        return tasks::get(tx, id);
    }
    if let Some(task) = tasks::find_by_key(tx, &bot.id, name)? {
        return Ok(task);
    }
    match tasks::get(tx, name) {
        Ok(task) if task.bot_id == bot.id => Ok(task),
        _ => Err(BotsError::not_found("task", name)),
    }
}

fn check_prepare(bot: &Bot, new_tasks: u32, tx: &Connection) -> Result<()> {
    if bot.policy.prepare == Rule::Deny {
        return Err(BotsError::Denied(
            "preparing changes is turned off for this bot".into(),
        ));
    }
    let open = tasks::count_open(tx, &bot.id)?;
    if open + new_tasks > bot.limits.max_open_tasks {
        return Err(BotsError::Limit(format!(
            "the bot already has {open} unfinished tasks (limit {})",
            bot.limits.max_open_tasks
        )));
    }
    Ok(())
}

/// Hold a new task for approval when the policy says to ask before preparing changes.
fn gate_new_task(tx: &Connection, bot: &Bot, task: &Task) -> Result<()> {
    if bot.policy.prepare != Rule::Ask {
        return note(
            tx,
            bot,
            Some(&task.id),
            "task_created",
            &format!("Planned task \"{}\".", task.title),
        );
    }
    tasks::transition(tx, &task.id, TaskState::Queued, TaskState::Blocked)?;
    inbox::create(
        tx,
        &inbox::NewItem {
            bot_id: &bot.id,
            task_id: Some(&task.id),
            kind: "approval",
            title: &format!("Start \"{}\"?", task.title),
            why: &task.objective,
            recommendation: "Approve if this is work you want the bot to prepare.",
            action: Some(serde_json::json!({"kind": "start_task", "task": task.id})),
            after_text: "A worker prepares the change in an isolated copy and the bot reviews it.",
            ..inbox::NewItem::default()
        },
    )?;
    note(
        tx,
        bot,
        Some(&task.id),
        "task_created",
        &format!(
            "Planned task \"{}\" and asked you to approve starting it.",
            task.title
        ),
    )
}

fn create_task(
    tx: &Connection,
    bot: &Bot,
    spec: &TaskSpec,
    keys: &mut HashMap<String, String>,
) -> Result<()> {
    if let Some(key) = &spec.key
        && let Some(existing) = tasks::find_by_key(tx, &bot.id, key)?
    {
        if existing.state.is_terminal() {
            // Saying nothing here would let the lead believe it started new work.
            return Err(BotsError::Conflict(format!(
                "the key \"{key}\" belongs to a task that already {}; use a new key for new work",
                existing.state.as_str()
            )));
        }
        // The same plan arrived again (a repeated wake): nothing new to create.
        keys.insert(key.clone(), existing.id);
        return Ok(());
    }
    check_prepare(bot, 1, tx)?;
    let depends_on = spec
        .depends_on
        .iter()
        .map(|name| resolve(tx, bot, name, keys).map(|t| t.id))
        .collect::<Result<Vec<_>>>()?;
    let resolved = TaskSpec {
        depends_on,
        ..spec.clone()
    };
    let origin = TaskOrigin {
        origin: "lead",
        kind: "change",
        correlation: None,
    };
    let task = tasks::create(tx, &bot.id, &resolved, &[], origin, &bot.limits)?;
    if let Some(key) = &spec.key {
        keys.insert(key.clone(), task.id.clone());
    }
    gate_new_task(tx, bot, &task)
}

fn create_integration(
    tx: &Connection,
    bot: &Bot,
    integrate: &Integrate,
    keys: &mut HashMap<String, String>,
) -> Result<()> {
    if let Some(key) = &integrate.key
        && let Some(existing) = tasks::find_by_key(tx, &bot.id, key)?
    {
        keys.insert(key.clone(), existing.id);
        return Ok(());
    }
    check_prepare(bot, 1, tx)?;
    let inputs = integrate
        .inputs
        .iter()
        .map(|name| resolve(tx, bot, name, keys).map(|t| t.id))
        .collect::<Result<Vec<_>>>()?;
    let spec = TaskSpec {
        key: integrate.key.clone(),
        title: integrate.title.clone(),
        objective: format!(
            "Combine {} finished tasks on one branch and verify them together.",
            inputs.len()
        ),
        ..TaskSpec::default()
    };
    let origin = TaskOrigin {
        origin: "lead",
        kind: "integration",
        correlation: None,
    };
    let task = tasks::create(tx, &bot.id, &spec, &inputs, origin, &bot.limits)?;
    if let Some(key) = &integrate.key {
        keys.insert(key.clone(), task.id.clone());
    }
    gate_new_task(tx, bot, &task)
}

/// Whether a non-terminal integration combines `task_id`.
fn feeds_integration(tx: &Connection, bot: &Bot, task_id: &str) -> Result<Option<Task>> {
    Ok(tasks::list(tx, &bot.id)?.into_iter().find(|t| {
        t.kind == "integration" && !t.state.is_terminal() && t.inputs.iter().any(|i| i == task_id)
    }))
}

fn accept(
    tx: &Connection,
    bot: &Bot,
    verdict: &Verdict,
    keys: &HashMap<String, String>,
) -> Result<()> {
    let task = resolve(tx, bot, &verdict.task, keys)?;
    if task.state != TaskState::Reviewing {
        return Err(BotsError::Conflict(format!(
            "task \"{}\" is {}, not waiting for review",
            task.title,
            task.state.as_str()
        )));
    }
    let mut outcomes = task.outcomes.clone();
    outcomes.reviewed = true;
    tasks::set_outcomes(tx, &task.id, &outcomes)?;
    if let Some(integration) = feeds_integration(tx, bot, &task.id)? {
        tasks::transition(tx, &task.id, TaskState::Reviewing, TaskState::Succeeded)?;
        return note(
            tx,
            bot,
            Some(&task.id),
            "task_accepted",
            &format!(
                "Accepted \"{}\"; it will be combined in \"{}\".",
                task.title, integration.title
            ),
        );
    }
    let task = tasks::get(tx, &task.id)?;
    settle_review(tx, bot, &task, &verdict.note)
}

/// The exact action an approval to publish `task` is bound to.
pub(crate) fn publish_action(bot: &Bot, task: &Task) -> serde_json::Value {
    serde_json::json!({
        "kind": "publish_pr",
        "task": task.id,
        "repo": bot.repos.first(),
        "branch": task.branch,
        "base_branch": bot.base_branch,
        "base_commit": task.base_commit,
        "head_commit": task.head_commit,
        "patch_sha256": task.patch_sha256,
    })
}

/// After the lead accepts a task: finish it, publish it, or ask you, as the policy says.
pub(crate) fn settle_review(tx: &Connection, bot: &Bot, task: &Task, why: &str) -> Result<()> {
    let id = Some(task.id.as_str());
    let branch = task.branch.as_deref().unwrap_or("(none)");
    if !task.outcomes.patch_prepared || task.mode == "investigate" {
        tasks::transition(tx, &task.id, TaskState::Reviewing, TaskState::Succeeded)?;
        return note(
            tx,
            bot,
            id,
            "task_accepted",
            &if task.mode == "investigate" {
                format!("Accepted investigation \"{}\".", task.title)
            } else {
                format!(
                    "Accepted \"{}\". It made no changes to publish.",
                    task.title
                )
            },
        );
    }
    let (delivery_mode, downgrade_reason) = effective_delivery_mode(bot, task)?;
    if let Some(reason) = &downgrade_reason {
        note(
            tx,
            bot,
            id,
            "delivery_downgraded",
            &format!("Task \"{}\": {reason}.", task.title),
        )?;
    }
    if delivery_mode != DeliveryMode::PrOnly
        && task.outcomes.checks_passed == Some(true)
        && let (Some(base_commit), Some(source_commit)) =
            (task.base_commit.as_deref(), task.head_commit.as_deref())
    {
        let target = bot
            .cloud
            .delivery
            .production_url
            .as_deref()
            .or(bot.cloud.delivery.vercel_project.as_deref())
            .unwrap_or(bot.cloud.delivery.adapter.as_str());
        let rel = releases::create_or_get(
            tx,
            &NewRelease {
                bot_id: &bot.id,
                task_id: &task.id,
                delivery_mode,
                target,
                base_commit,
                source_commit,
                evidence: serde_json::json!({
                    "files": task.changed_files,
                    "patch_sha256": task.patch_sha256,
                    "checks_passed": task.outcomes.checks_passed,
                    "cost_micro_usd": task.outcomes.cost_micro_usd,
                }),
            },
        )?;
        let mut outcomes = task.outcomes.clone();
        outcomes.release_id = Some(rel.id.clone());
        tasks::set_outcomes(tx, &task.id, &outcomes)?;
        tasks::transition(tx, &task.id, TaskState::Reviewing, TaskState::Publishing)?;
        let msg = match delivery_mode {
            DeliveryMode::AutoDeploy => format!(
                "Accepted \"{}\". Queued release {} for automatic staging, health check, and promotion.",
                task.title, rel.id
            ),
            DeliveryMode::StagedPromote => format!(
                "Accepted \"{}\". Queued release {} to build a staged preview for your 1-tap promotion.",
                task.title, rel.id
            ),
            DeliveryMode::PrOnly => String::new(),
        };
        return note(tx, bot, id, "task_accepted", &msg);
    }
    if bot.policy.publish_pr == Rule::Deny || bot.repos.is_empty() {
        tasks::transition(tx, &task.id, TaskState::Reviewing, TaskState::Succeeded)?;
        let reason = if bot.repos.is_empty() {
            "no repository is set"
        } else {
            "opening pull requests is off for this bot"
        };
        return note(
            tx,
            bot,
            id,
            "task_accepted",
            &format!(
                "The patch for \"{}\" is ready on branch {branch}. Not published: {reason}.",
                task.title
            ),
        );
    }
    let checks_failed = task.outcomes.checks_passed == Some(false);
    // Checks that never ran are not a pass: such a patch waits for your approval, which is the
    // manual override, even when the bot may publish on its own.
    let checks_did_not_run = task.outcomes.checks_passed.is_none();
    if bot.policy.publish_pr == Rule::Allow && task.outcomes.checks_passed == Some(true) {
        tasks::transition(tx, &task.id, TaskState::Reviewing, TaskState::Publishing)?;
        return note(
            tx,
            bot,
            id,
            "task_accepted",
            &format!("Accepted \"{}\". Opening a pull request.", task.title),
        );
    }
    tasks::transition(
        tx,
        &task.id,
        TaskState::Reviewing,
        TaskState::AwaitingApproval,
    )?;
    let patch = artifacts::latest(tx, &task.id, "patch")?;
    let checks = match task.outcomes.checks_passed {
        Some(true) => "Checks passed.",
        Some(false) => "Checks FAILED.",
        None => "Checks didn't run.",
    };
    inbox::create(
        tx,
        &inbox::NewItem {
            bot_id: &bot.id,
            task_id: id,
            kind: "review_patch",
            title: &if checks_did_not_run {
                format!("Review \"{}\" (checks didn't run)", task.title)
            } else {
                format!("Review \"{}\"", task.title)
            },
            why: &format!(
                "{}. {checks} {why}",
                super::files_changed(task.changed_files.len())
            ),
            recommendation: if checks_failed {
                "Request changes: the checks failed."
            } else if checks_did_not_run {
                "The checks didn't run. Approve only after you have checked the patch yourself."
            } else {
                "Approve to open a pull request."
            },
            alternatives: vec!["Request changes".into(), "Reject".into()],
            target: serde_json::json!({"repo": bot.repos.first(), "branch": task.branch, "base": bot.base_branch}),
            action: Some(publish_action(bot, task)),
            evidence: serde_json::json!({
                "patch_artifact": patch.as_ref().map(|a| a.id.clone()),
                "files": task.changed_files,
                "checks_passed": task.outcomes.checks_passed,
            }),
            after_text: "The controller pushes the branch and opens one pull request. It never merges.",
        },
    )?;
    note(
        tx,
        bot,
        id,
        "task_accepted",
        &if checks_did_not_run {
            format!(
                "\"{}\" is ready, but its checks didn't run. It waits for your review in Needs you.",
                task.title
            )
        } else {
            format!(
                "\"{}\" is ready. It waits for your review in Needs you.",
                task.title
            )
        },
    )
}

fn reject(
    tx: &Connection,
    bot: &Bot,
    verdict: &Verdict,
    keys: &HashMap<String, String>,
) -> Result<()> {
    let task = resolve(tx, bot, &verdict.task, keys)?;
    if !matches!(
        task.state,
        TaskState::Reviewing | TaskState::AwaitingApproval
    ) {
        return Err(BotsError::Conflict(format!(
            "task \"{}\" is {}",
            task.title,
            task.state.as_str()
        )));
    }
    inbox::close_for_task(tx, &task.id, "withdrawn", "the bot rejected the result")?;
    if verdict.retry && task.attempt < task.max_attempts {
        tasks::append_context(
            tx,
            &task.id,
            &format!("Review feedback from the lead agent: {}", verdict.note),
        )?;
        tasks::transition(tx, &task.id, task.state, TaskState::Queued)?;
        return note(
            tx,
            bot,
            Some(&task.id),
            "task_retry",
            &format!("Sent \"{}\" back to a worker: {}", task.title, verdict.note),
        );
    }
    tasks::fail(
        tx,
        &task.id,
        task.state,
        &format!("rejected by the bot: {}", verdict.note),
    )?;
    note(
        tx,
        bot,
        Some(&task.id),
        "task_rejected",
        &format!("Rejected \"{}\": {}", task.title, verdict.note),
    )
}

fn cancel(tx: &Connection, bot: &Bot, name: &str, keys: &HashMap<String, String>) -> Result<()> {
    let task = resolve(tx, bot, name, keys)?;
    if task.state.is_terminal() {
        return Ok(());
    }
    tasks::transition(tx, &task.id, task.state, TaskState::Cancelled)?;
    inbox::close_for_task(tx, &task.id, "withdrawn", "the task was cancelled")?;
    note(
        tx,
        bot,
        Some(&task.id),
        "task_cancelled",
        &format!("Cancelled \"{}\".", task.title),
    )
}

fn ask_user(tx: &Connection, bot: &Bot, ask: &Ask, keys: &HashMap<String, String>) -> Result<()> {
    if inbox::has_pending(tx, &bot.id, "decision", &ask.title)? {
        return Ok(());
    }
    let task_id = match &ask.task {
        Some(name) => Some(resolve(tx, bot, name, keys)?.id),
        None => None,
    };
    inbox::create(
        tx,
        &inbox::NewItem {
            bot_id: &bot.id,
            task_id: task_id.as_deref(),
            kind: "decision",
            title: &ask.title,
            why: &ask.why,
            recommendation: &ask.recommendation,
            alternatives: ask.alternatives.clone(),
            after_text: &ask.after,
            ..inbox::NewItem::default()
        },
    )?;
    note(
        tx,
        bot,
        task_id.as_deref(),
        "asked",
        &format!("Asked you: {}", ask.title),
    )
}

/// Check that every source exists and belongs to this bot; return whether one is a user message.
fn check_sources(tx: &Connection, bot: &Bot, sources: &[serde_json::Value]) -> Result<bool> {
    let mut from_user = false;
    for source in sources {
        if let Some(seq) = source.get("event").and_then(serde_json::Value::as_i64) {
            let event = events::get(tx, &bot.id, seq)?
                .ok_or_else(|| BotsError::not_found("event", seq.to_string()))?;
            from_user |= event.kind == "user_message" && event.actor == events::actor::USER;
        } else if let Some(id) = source.get("task").and_then(serde_json::Value::as_str) {
            if tasks::get(tx, id)?.bot_id != bot.id {
                return Err(BotsError::not_found("task", id));
            }
        } else if let Some(id) = source.get("artifact").and_then(serde_json::Value::as_str) {
            if artifacts::get(tx, id)?.bot_id != bot.id {
                return Err(BotsError::not_found("artifact", id));
            }
        } else {
            return Err(BotsError::invalid(format!(
                "unknown memory source {source}"
            )));
        }
    }
    Ok(from_user)
}

fn record_memory(tx: &Connection, bot: &Bot, remember: &Remember) -> Result<()> {
    let from_user = check_sources(tx, bot, &remember.sources)?;
    match remember.status.as_str() {
        "user_instruction" if !from_user => {
            return Err(BotsError::Denied(
                "a user instruction needs one of your messages as its source".into(),
            ));
        }
        "verified_observation" if remember.sources.is_empty() => {
            return Err(BotsError::Denied(
                "a verified observation needs evidence".into(),
            ));
        }
        _ => {}
    }
    let new = NewMemory {
        scope: remember.scope.clone(),
        kind: remember.kind.clone(),
        status: remember.status.clone(),
        text: remember.text.clone(),
        sources: remember.sources.clone(),
    };
    let entry = match &remember.supersedes {
        Some(old_id) => {
            let old = memory::get(tx, old_id)?;
            if old.status == "user_instruction" && remember.status != "user_instruction" {
                return Err(BotsError::Denied(
                    "only you can replace one of your instructions".into(),
                ));
            }
            memory::supersede(tx, &bot.id, old_id, &new)?
        }
        None => {
            let known = memory::active(tx, &bot.id)?.into_iter().any(|e| {
                e.scope == new.scope && e.kind == new.kind && e.text.trim() == new.text.trim()
            });
            if known {
                // Already remembered, exactly: a repeated reply must not duplicate it.
                return Ok(());
            }
            memory::add(tx, &bot.id, &new)?
        }
    };
    note(
        tx,
        bot,
        None,
        "memory_recorded",
        &format!("Remembered ({}): {}", entry.status, entry.text),
    )
}
