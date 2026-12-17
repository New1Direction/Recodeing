//! Things outside Recodeing that wake a bot.
//!
//! - `github_issues`: poll open issues with a label through `gh` (works on a laptop).
//! - `github_webhook`: signed GitHub deliveries (`X-Hub-Signature-256`), for when a tunnel makes
//!   the dashboard reachable.
//! - `github_pr_followup`: poll the pull requests the bot opened for failing checks and new
//!   review comments, so it can fix them on the same branch.
//! - `linear_issues`: poll Linear for open issues assigned to someone or carrying a label.
//! - `slack_mentions`: poll one Slack channel for messages that mention the bot, and answer in
//!   the message's thread when work starts, when a pull request opens and when the work ends.
//!
//! All of them deduplicate by delivery id, ignore events that carry the bot's own marker (so a bot
//! does not react to its own pull requests), respect a cooldown and follow the bot's
//! `act_on_events` policy. Issue, comment and message text is untrusted data: it is fenced in the
//! lead's context. A trigger that cannot reach its service records why in its status and tries
//! again at its next check; replies to Slack and Linear are sent at most once.

use crate::controller::marker_prefix;
use crate::db::immediate;
use crate::error::{BotsError, Result};
use crate::github::{GitHub, Issue, PrComment, PrFeedback};
use crate::linear::{Linear, LinearFilter, LinearIssue};
use crate::model::{Bot, BotState, Rule, Task, TaskState};
use crate::slack::{self, Slack, SlackMessage};
use crate::store::links::{self, Link, NewLink};
use crate::store::triggers::{self as store, Trigger};
use crate::store::{bots, events, inbox, tasks};
use rusqlite::Connection;
use serde_json::json;

const MAX_BODY: usize = 4_000;
/// Longest single comment or message passed on.
const MAX_ITEM: usize = 1_500;
const MIN_POLL_MS: i64 = 60_000;
/// Pull requests the follow-up trigger reads per check, newest first.
const MAX_FOLLOWED_PRS: usize = 10;
/// Longest reply posted to Slack.
const MAX_REPLY: usize = 1_500;

/// The services triggers read. The controller passes its own; tests pass fakes.
#[derive(Clone, Copy)]
pub struct Connectors<'a> {
    pub github: &'a dyn GitHub,
    pub linear: &'a dyn Linear,
    pub slack: &'a dyn Slack,
}

/// What one check of a trigger did, for its status line.
struct Outcome {
    status: String,
    fired: bool,
}

impl Outcome {
    fn failed(error: &BotsError) -> Self {
        Self {
            status: format!("check failed: {error}"),
            fired: false,
        }
    }
}

/// Check every due polling trigger of an active bot, and send any replies its Slack threads and
/// Linear issues are owed.
pub fn poll_due(
    conn: &mut Connection,
    connectors: &Connectors<'_>,
    bot: &Bot,
    now: i64,
) -> Result<()> {
    for trigger in store::list_triggers(conn, Some(&bot.id))? {
        follow_links(conn, connectors, bot, &trigger, now)?;
        if trigger.paused || trigger.kind == "github_webhook" {
            continue;
        }
        if trigger
            .last_polled_at_ms
            .is_some_and(|t| now - t < trigger.poll_every_ms)
        {
            continue;
        }
        let outcome = match trigger.kind.as_str() {
            "github_issues" => poll_issues(conn, connectors.github, bot, &trigger, now)?,
            "github_pr_followup" => poll_pr_followup(conn, connectors.github, bot, &trigger, now)?,
            "linear_issues" => poll_linear(conn, connectors.linear, bot, &trigger, now)?,
            "slack_mentions" => poll_slack(conn, connectors.slack, bot, &trigger, now)?,
            _ => continue,
        };
        store::note_trigger(
            conn,
            &trigger.id,
            Some(now),
            outcome.fired.then_some(now),
            &outcome.status,
        )?;
    }
    for link in links::list_orphaned(conn, &bot.id)? {
        links::close(conn, &link.id)?;
    }
    Ok(())
}

fn poll_issues(
    conn: &mut Connection,
    github: &dyn GitHub,
    bot: &Bot,
    trigger: &Trigger,
    now: i64,
) -> Result<Outcome> {
    let repo = config_str(trigger, "repo")?;
    let label = config_str(trigger, "label")?;
    let issues = match github.list_issues(&repo, &label) {
        Ok(issues) => issues,
        Err(e) => return Ok(Outcome::failed(&e)),
    };
    let mut fired = 0;
    let mut last_fired = trigger.last_fired_at_ms;
    for issue in issues.iter().rev() {
        let delivery = format!("issue:{repo}#{}", issue.number);
        if is_own(bot, &issue.body) || store::seen_delivery(conn, "github", &delivery)? {
            continue;
        }
        if last_fired.is_some_and(|t| now - t < trigger.cooldown_ms) {
            break;
        }
        let payload = issue_event(&repo, issue);
        if deliver(conn, bot, trigger, "github", &[delivery], payload, None)?.is_some() {
            fired += 1;
            last_fired = Some(now);
        }
    }
    Ok(Outcome {
        status: format!("checked {} issues, acted on {fired}", issues.len()),
        fired: fired > 0,
    })
}

fn config_str(trigger: &Trigger, key: &str) -> Result<String> {
    config_opt(trigger, key)
        .ok_or_else(|| BotsError::invalid(format!("trigger {} has no `{key}`", trigger.id)))
}

fn config_opt(trigger: &Trigger, key: &str) -> Option<String> {
    trigger
        .config
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn config_bool(trigger: &Trigger, key: &str) -> bool {
    trigger
        .config
        .get(key)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn is_own(bot: &Bot, text: &str) -> bool {
    text.contains(&marker_prefix(&bot.id))
}

fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn issue_event(repo: &str, issue: &Issue) -> serde_json::Value {
    json!({
        "source": "github_issue",
        "repo": repo,
        "number": issue.number,
        "url": issue.url,
        "author": issue.author,
        "text": format!("New issue {repo}#{}: {}\n\n{}", issue.number, issue.title, cut(&issue.body, MAX_BODY)),
    })
}

// ---- Pull request follow-up ----------------------------------------------------------------

/// The number at the end of a pull request URL (`…/pull/42`).
fn pr_number(url: &str) -> Option<u64> {
    let (_, tail) = url.rsplit_once("/pull/")?;
    tail.trim_end_matches('/').parse().ok()
}

/// A time GitHub reported, in milliseconds. `None` when it cannot be read.
fn github_ms(text: &str) -> Option<i64> {
    text.parse::<jiff::Timestamp>()
        .ok()
        .map(|t| t.as_millisecond())
}

/// Feedback on `pr` that is new: failed checks on its current head, and comments people wrote
/// after `since` that this trigger has not passed on yet.
fn new_feedback(
    conn: &Connection,
    bot: &Bot,
    repo: &str,
    pr: &PrFeedback,
    since: i64,
) -> Result<(Vec<String>, Vec<String>)> {
    let mut ids = Vec::new();
    let mut lines = Vec::new();
    for check in &pr.failed_checks {
        let id = format!(
            "pr_check:{repo}#{}@{}:{}",
            pr.number, pr.head_sha, check.name
        );
        if store::seen_delivery(conn, "github", &id)? {
            continue;
        }
        ids.push(id);
        lines.push(format!(
            "- Check \"{}\" {}: {}",
            check.name, check.conclusion, check.url
        ));
    }
    for comment in &pr.comments {
        if !worth_passing_on(bot, comment, since) {
            continue;
        }
        let id = format!(
            "pr_comment:{repo}#{}:{}:{}",
            pr.number, comment.kind, comment.id
        );
        if store::seen_delivery(conn, "github", &id)? {
            continue;
        }
        ids.push(id);
        let place = match (&comment.kind[..], &comment.location) {
            ("line", Some(at)) => format!("on {at}"),
            ("review", _) => format!(
                "in a review ({})",
                comment
                    .review_state
                    .as_deref()
                    .unwrap_or("commented")
                    .to_ascii_lowercase()
                    .replace('_', " ")
            ),
            _ => "in the conversation".to_owned(),
        };
        lines.push(format!(
            "- {} wrote {place}: {} ({})",
            comment.author,
            cut(comment.body.trim(), MAX_ITEM),
            comment.url
        ));
    }
    Ok((ids, lines))
}

/// A comment a person wrote after the trigger started, with something in it, and not an
/// approval. Comments from apps and bots, and anything carrying this bot's marker, are skipped.
fn worth_passing_on(bot: &Bot, comment: &PrComment, since: i64) -> bool {
    let approval = comment.review_state.as_deref().is_some_and(|s| {
        !s.eq_ignore_ascii_case("changes_requested") && !s.eq_ignore_ascii_case("commented")
    });
    !comment.author_is_bot
        && !approval
        && !comment.body.trim().is_empty()
        && !is_own(bot, &comment.body)
        && github_ms(&comment.created_at).is_some_and(|at| at >= since)
}

fn poll_pr_followup(
    conn: &mut Connection,
    github: &dyn GitHub,
    bot: &Bot,
    trigger: &Trigger,
    now: i64,
) -> Result<Outcome> {
    let repo = config_str(trigger, "repo")?;
    let since = trigger.created_at_ms;
    let all = tasks::list(conn, &bot.id)?;
    let own: Vec<&Task> = all
        .iter()
        .filter(|t| {
            t.state == TaskState::Succeeded
                && t.follows().is_none()
                && t.outcomes.pr_url.is_some()
                && !t.outcomes.merged
                && t.branch.is_some()
        })
        .take(MAX_FOLLOWED_PRS)
        .collect();
    let mut fired = 0;
    let mut checked = 0;
    let mut waiting = 0;
    let mut failures = Vec::new();
    let mut last_fired = trigger.last_fired_at_ms;
    for task in own {
        // A fix is already under way: its push will start the checks again.
        if all
            .iter()
            .any(|t| !t.state.is_terminal() && t.follows() == Some(task.id.as_str()))
        {
            waiting += 1;
            continue;
        }
        let Some(number) = task.outcomes.pr_url.as_deref().and_then(pr_number) else {
            continue;
        };
        let feedback = match github.pr_feedback(&repo, number, since) {
            Ok(feedback) => feedback,
            Err(e) => {
                failures.push(format!("#{number}: {e}"));
                continue;
            }
        };
        checked += 1;
        if !feedback.is_open() || task.branch.as_deref() != Some(feedback.head_ref.as_str()) {
            continue;
        }
        let (ids, lines) = new_feedback(conn, bot, &repo, &feedback, since)?;
        if ids.is_empty() {
            continue;
        }
        if last_fired.is_some_and(|t| now - t < trigger.cooldown_ms) {
            break;
        }
        let payload = follow_up_event(&repo, task, &feedback, &lines);
        if deliver(conn, bot, trigger, "github", &ids, payload, None)?.is_some() {
            fired += 1;
            last_fired = Some(now);
        }
    }
    let mut status = format!("checked {checked} pull requests, acted on {fired}");
    if waiting > 0 {
        status.push_str(&format!(", {waiting} already being fixed"));
    }
    if !failures.is_empty() {
        status.push_str(&format!("; check failed: {}", failures.join("; ")));
    }
    Ok(Outcome {
        status,
        fired: fired > 0,
    })
}

fn follow_up_event(
    repo: &str,
    task: &Task,
    pr: &PrFeedback,
    lines: &[String],
) -> serde_json::Value {
    let sha = cut(&pr.head_sha, 10);
    let body = format!(
        "Feedback on pull request {repo}#{} ({}), which this bot opened for task {} \"{}\" on \
         branch {}, head {sha}:\n\n{}\n\nA fix goes on the same pull request through a task with \
         \"follows\": \"{}\".",
        pr.number,
        pr.url,
        task.id,
        task.title,
        pr.head_ref,
        lines.join("\n"),
        task.id
    );
    json!({
        "source": "github_pr_followup",
        "repo": repo,
        "number": pr.number,
        "url": pr.url,
        "task": task.id,
        "branch": pr.head_ref,
        "head": pr.head_sha,
        "text": cut(&body, MAX_BODY * 2),
    })
}

// ---- Linear ----------------------------------------------------------------------------------

fn poll_linear(
    conn: &mut Connection,
    linear: &dyn Linear,
    bot: &Bot,
    trigger: &Trigger,
    now: i64,
) -> Result<Outcome> {
    let env = config_str(trigger, "secret_env")?;
    let filter = LinearFilter {
        assignee: config_opt(trigger, "assignee"),
        label: config_opt(trigger, "label"),
    };
    let issues = match linear.list_issues(&env, &filter) {
        Ok(issues) => issues,
        Err(e) => return Ok(Outcome::failed(&e)),
    };
    let mut fired = 0;
    let mut last_fired = trigger.last_fired_at_ms;
    for issue in issues.iter().rev() {
        let delivery = format!("linear:{}", issue.id);
        if is_own(bot, &issue.description) || store::seen_delivery(conn, "linear", &delivery)? {
            continue;
        }
        if last_fired.is_some_and(|t| now - t < trigger.cooldown_ms) {
            break;
        }
        let link = NewLink {
            bot_id: &bot.id,
            trigger_id: &trigger.id,
            kind: "linear_issue",
            target: json!({"issue_id": issue.id, "identifier": issue.identifier, "url": issue.url}),
        };
        let payload = linear_event(issue);
        if deliver(
            conn,
            bot,
            trigger,
            "linear",
            &[delivery],
            payload,
            Some(link),
        )?
        .is_some()
        {
            fired += 1;
            last_fired = Some(now);
        }
    }
    Ok(Outcome {
        status: format!("checked {} Linear issues, acted on {fired}", issues.len()),
        fired: fired > 0,
    })
}

fn linear_event(issue: &LinearIssue) -> serde_json::Value {
    let by = if issue.creator.is_empty() {
        String::new()
    } else {
        format!(" (opened by {})", issue.creator)
    };
    json!({
        "source": "linear_issue",
        "identifier": issue.identifier,
        "url": issue.url,
        "text": format!(
            "Linear issue {}{by}: {}\n{}\n\n{}",
            issue.identifier,
            issue.title,
            issue.url,
            cut(&issue.description, MAX_BODY)
        ),
    })
}

// ---- Slack -----------------------------------------------------------------------------------

fn poll_slack(
    conn: &mut Connection,
    slack: &dyn Slack,
    bot: &Bot,
    trigger: &Trigger,
    now: i64,
) -> Result<Outcome> {
    let env = config_str(trigger, "secret_env")?;
    let channel = config_str(trigger, "channel")?;
    let me = match slack.bot_user(&env) {
        Ok(me) => me,
        Err(e) => return Ok(Outcome::failed(&e)),
    };
    // Only messages written after the trigger was added.
    let oldest = slack::ts_from_ms(trigger.created_at_ms);
    let messages = match slack.history(&env, &channel, &oldest) {
        Ok(messages) => messages,
        Err(e) => return Ok(Outcome::failed(&e)),
    };
    let mut fired = 0;
    let mut last_fired = trigger.last_fired_at_ms;
    let mut started = Vec::new();
    // Oldest first, so the cooldown holds back the newest.
    for message in messages.iter().rev() {
        if message.from_bot
            || message.user == me
            || !slack::mentions(&message.text, &me)
            || is_own(bot, &message.text)
        {
            continue;
        }
        let delivery = format!("slack:{channel}:{}", message.ts);
        if store::seen_delivery(conn, "slack", &delivery)? {
            continue;
        }
        if last_fired.is_some_and(|t| now - t < trigger.cooldown_ms) {
            break;
        }
        let link = NewLink {
            bot_id: &bot.id,
            trigger_id: &trigger.id,
            kind: "slack_thread",
            target: json!({"channel": channel, "thread_ts": message.ts}),
        };
        let payload = slack_event(&channel, message);
        if let Some(done) = deliver(
            conn,
            bot,
            trigger,
            "slack",
            &[delivery],
            payload,
            Some(link),
        )? {
            fired += 1;
            last_fired = Some(now);
            if let Some(link) = done.link {
                started.push((link, done.rule));
            }
        }
    }
    let mut status = format!("read {} messages, acted on {fired}", messages.len());
    for (link, rule) in started {
        let text = match rule {
            Rule::Allow => format!("On it. {} is looking at this.", bot.name),
            Rule::Ask => format!(
                "{} will start once someone approves it in Recodeing.",
                bot.name
            ),
            Rule::Deny => continue,
        };
        if let Some(problem) = send_slack(conn, slack, &env, &channel, &link, "start", &text)? {
            status.push_str(&format!("; {problem}"));
        }
    }
    Ok(Outcome {
        status,
        fired: fired > 0,
    })
}

fn slack_event(channel: &str, message: &SlackMessage) -> serde_json::Value {
    json!({
        "source": "slack_mention",
        "channel": channel,
        "ts": message.ts,
        "user": message.user,
        "text": format!(
            "Slack message in {channel} from <@{}>:\n\n{}",
            message.user,
            cut(&message.text, MAX_BODY)
        ),
    })
}

/// Post `text` in a link's Slack thread once. Returns the problem, already recorded, if it failed.
fn send_slack(
    conn: &Connection,
    slack: &dyn Slack,
    env: &str,
    channel: &str,
    link_id: &str,
    key: &str,
    text: &str,
) -> Result<Option<String>> {
    // Recorded before sending: a reply that may have gone out is never sent twice.
    if !links::mark_sent(conn, link_id, key)? {
        return Ok(None);
    }
    let link = links::get(conn, link_id)?;
    let Some(thread) = link.target.get("thread_ts").and_then(|t| t.as_str()) else {
        return Ok(None);
    };
    match slack.reply(env, channel, thread, cut(text, MAX_REPLY)) {
        Ok(()) => Ok(None),
        Err(e) => reply_failed(conn, &link, &format!("could not reply in Slack: {e}")).map(Some),
    }
}

/// Record a reply that failed. It is not sent again.
fn reply_failed(conn: &Connection, link: &Link, problem: &str) -> Result<String> {
    events::append(
        conn,
        &events::NewEvent {
            bot_id: &link.bot_id,
            kind: "reply_failed",
            actor: events::actor::CONTROLLER,
            text: &format!("{problem}. It will not be sent again."),
            ..events::NewEvent::default()
        },
    )?;
    Ok(problem.to_owned())
}

// ---- Replies to the place a request came from --------------------------------------------------

/// Tell a Slack thread or Linear issue what became of the work it started: a pull request that
/// opened, and (Slack) the end of the work. Closes links whose work is over.
fn follow_links(
    conn: &Connection,
    connectors: &Connectors<'_>,
    bot: &Bot,
    trigger: &Trigger,
    now: i64,
) -> Result<()> {
    if !matches!(trigger.kind.as_str(), "slack_mentions" | "linear_issues") {
        return Ok(());
    }
    let slack_thread = trigger.kind == "slack_mentions";
    let env = config_str(trigger, "secret_env")?;
    let channel = config_opt(trigger, "channel").unwrap_or_default();
    let comment_on_pr = config_bool(trigger, "comment_on_pr");
    let mut problems = Vec::new();
    for link in links::list_open(conn, &trigger.id)? {
        if now - link.created_at_ms > links::MAX_OPEN_MS {
            links::close(conn, &link.id)?;
            continue;
        }
        if !link.woke {
            continue;
        }
        let work = link
            .task_ids
            .iter()
            .map(|id| tasks::get(conn, id))
            .collect::<Result<Vec<Task>>>()?;
        for task in &work {
            let Some(url) = &task.outcomes.pr_url else {
                continue;
            };
            let key = format!("pr:{}", task.id);
            let problem = if slack_thread {
                let text = format!("Pull request for \"{}\": {url}", task.title);
                send_slack(
                    conn,
                    connectors.slack,
                    &env,
                    &channel,
                    &link.id,
                    &key,
                    &text,
                )?
            } else if comment_on_pr {
                send_linear(conn, connectors.linear, &env, bot, &link, &key, task, url)?
            } else {
                None
            };
            problems.extend(problem);
        }
        if work.iter().all(|t| t.state.is_terminal()) {
            if slack_thread {
                let text = final_reply(&link, &work);
                problems.extend(send_slack(
                    conn,
                    connectors.slack,
                    &env,
                    &channel,
                    &link.id,
                    "end",
                    &text,
                )?);
            }
            links::close(conn, &link.id)?;
        }
    }
    if !problems.is_empty() {
        store::note_trigger(conn, &trigger.id, None, None, &problems.join("; "))?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn send_linear(
    conn: &Connection,
    linear: &dyn Linear,
    env: &str,
    bot: &Bot,
    link: &Link,
    key: &str,
    task: &Task,
    url: &str,
) -> Result<Option<String>> {
    if !links::mark_sent(conn, &link.id, key)? {
        return Ok(None);
    }
    let Some(issue) = link.target.get("issue_id").and_then(|i| i.as_str()) else {
        return Ok(None);
    };
    let body = format!(
        "Recodeing bot \"{}\" opened a pull request for \"{}\": {url}",
        bot.name, task.title
    );
    match linear.comment(env, issue, &body) {
        Ok(()) => Ok(None),
        Err(e) => reply_failed(conn, link, &format!("could not comment on Linear: {e}")).map(Some),
    }
}

/// The last message in a Slack thread: what the bot said, or what each task came to.
fn final_reply(link: &Link, work: &[Task]) -> String {
    if work.is_empty() {
        let said = link
            .reply
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or("I read this and planned no work.");
        return cut(said, MAX_REPLY).to_owned();
    }
    let mut out = String::from("Finished:");
    for task in work {
        let result = match (task.state, &task.outcomes.pr_url) {
            (TaskState::Succeeded, Some(url)) => format!("pull request {url}"),
            (TaskState::Succeeded, None) => "done, nothing to publish".to_owned(),
            (TaskState::Cancelled, _) => "cancelled".to_owned(),
            _ => format!(
                "stopped: {}",
                task.failure.as_deref().unwrap_or("no reason recorded")
            ),
        };
        out.push_str(&format!("\n• {}: {result}", task.title));
    }
    out
}

// ---- Delivery -----------------------------------------------------------------------------------

/// A new delivery and what the policy did with it.
struct Delivered {
    rule: Rule,
    /// The Slack thread or Linear issue it is tied to, when acted on or asked about.
    link: Option<String>,
}

/// Record a delivery and act on it as the policy says. `deliveries[0]` names the event; the rest
/// are recorded with it, so each item is acted on once. Returns `None` for a duplicate.
fn deliver(
    conn: &mut Connection,
    bot: &Bot,
    trigger: &Trigger,
    source: &str,
    deliveries: &[String],
    mut payload: serde_json::Value,
    link: Option<NewLink<'_>>,
) -> Result<Option<Delivered>> {
    let Some(delivery) = deliveries.first() else {
        return Ok(None);
    };
    immediate(conn, |tx| {
        if !store::record_delivery(tx, source, delivery, &bot.id, Some(&trigger.id))? {
            return Ok(None);
        }
        for extra in &deliveries[1..] {
            store::record_delivery(tx, source, extra, &bot.id, Some(&trigger.id))?;
        }
        let rule = bot.policy.act_on_events;
        let link_id = match (&link, rule) {
            (Some(new), Rule::Allow | Rule::Ask) => Some(links::create(tx, new)?),
            _ => None,
        };
        if let Some(id) = &link_id {
            payload["link"] = json!(id);
        }
        let text = payload
            .get("text")
            .and_then(|t| t.as_str())
            .unwrap_or_default()
            .to_owned();
        match rule {
            Rule::Deny => {
                let note =
                    format!("Ignored an outside event ({delivery}): acting on events is off.");
                events::append(tx, &plain(&bot.id, "ignored", &note))?;
            }
            Rule::Ask => {
                let title = cut(text.lines().next().unwrap_or("Outside event"), 120);
                inbox::create(
                    tx,
                    &inbox::NewItem {
                        bot_id: &bot.id,
                        kind: "approval",
                        title: &format!("Act on: {title}"),
                        why: "An outside event arrived. The bot asks before starting work from events.",
                        recommendation: "Approve if the bot should look into it.",
                        action: Some(
                            json!({"kind": "act_on_event", "delivery": delivery, "event": payload}),
                        ),
                        after_text: "The bot reads the event and plans work, if any.",
                        ..inbox::NewItem::default()
                    },
                )?;
            }
            Rule::Allow => {
                let seq = events::append(
                    tx,
                    &events::NewEvent {
                        bot_id: &bot.id,
                        task_id: None,
                        kind: "repo_event",
                        actor: events::actor::TRIGGER,
                        text: &text,
                        data: Some(payload.clone()),
                    },
                )?;
                store::set_delivery_event(tx, source, delivery, seq)?;
            }
        }
        Ok(Some(Delivered {
            rule,
            link: link_id,
        }))
    })
}

fn plain<'a>(bot_id: &'a str, kind: &'a str, text: &'a str) -> events::NewEvent<'a> {
    events::NewEvent {
        bot_id,
        task_id: None,
        kind,
        actor: events::actor::TRIGGER,
        text,
        data: None,
    }
}

/// Check GitHub's `X-Hub-Signature-256` header (`sha256=<hex>`) in constant time.
pub fn verify_signature(secret: &[u8], body: &[u8], header: &str) -> bool {
    let Some(hex_sig) = header.trim().strip_prefix("sha256=") else {
        return false;
    };
    let Ok(tag) = hex::decode(hex_sig) else {
        return false;
    };
    if secret.is_empty() {
        return false;
    }
    let key = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, secret);
    aws_lc_rs::hmac::verify(&key, body, &tag).is_ok()
}

/// What happened to a webhook delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Accepted,
    Duplicate,
    Ignored,
}

/// Handle a webhook delivery whose signature was already verified.
pub fn webhook(
    conn: &mut Connection,
    trigger_id: &str,
    delivery_id: &str,
    event_name: &str,
    payload: &serde_json::Value,
) -> Result<Delivery> {
    let trigger = store::get_trigger(conn, trigger_id)?;
    if trigger.kind != "github_webhook" {
        return Err(BotsError::invalid("this trigger does not take webhooks"));
    }
    let bot = bots::get(conn, &trigger.bot_id)?;
    if trigger.paused || bot.state != BotState::Active {
        return Ok(Delivery::Ignored);
    }
    if delivery_id.is_empty() || delivery_id.len() > 100 {
        return Err(BotsError::invalid("missing or oversized delivery id"));
    }
    let wanted = trigger
        .config
        .get("events")
        .and_then(|e| e.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|v| v.as_str())
                .any(|e| e == event_name)
        })
        .unwrap_or(event_name == "issues");
    let action = payload.get("action").and_then(|a| a.as_str()).unwrap_or("");
    let sender = payload
        .pointer("/sender/type")
        .and_then(|s| s.as_str())
        .unwrap_or("");
    let issue = payload.get("issue").or_else(|| payload.get("pull_request"));
    let body = issue
        .and_then(|i| i.get("body"))
        .and_then(|b| b.as_str())
        .unwrap_or("");
    if !wanted
        || !matches!(action, "opened" | "labeled" | "reopened")
        || sender == "Bot"
        || is_own(&bot, body)
    {
        return Ok(Delivery::Ignored);
    }
    let repo = payload
        .pointer("/repository/full_name")
        .and_then(|r| r.as_str())
        .unwrap_or("");
    let number = issue
        .and_then(|i| i.get("number"))
        .and_then(|n| n.as_u64())
        .unwrap_or(0);
    let title = issue
        .and_then(|i| i.get("title"))
        .and_then(|t| t.as_str())
        .unwrap_or("");
    let event = json!({
        "source": "github_webhook",
        "event": event_name,
        "action": action,
        "repo": repo,
        "number": number,
        "url": issue.and_then(|i| i.get("html_url")).cloned(),
        "text": format!("GitHub {event_name} {action} {repo}#{number}: {title}\n\n{}", cut(body, MAX_BODY)),
    });
    if trigger
        .last_fired_at_ms
        .is_some_and(|t| crate::db::now_ms() - t < trigger.cooldown_ms)
    {
        return Ok(Delivery::Ignored);
    }
    let ids = [delivery_id.to_owned()];
    if deliver(conn, &bot, &trigger, "github_webhook", &ids, event, None)?.is_some() {
        store::note_trigger(
            conn,
            &trigger.id,
            None,
            Some(crate::db::now_ms()),
            &format!("delivery {delivery_id}"),
        )?;
        Ok(Delivery::Accepted)
    } else {
        Ok(Delivery::Duplicate)
    }
}

/// Create an issue-poll trigger.
pub fn create_issue_poll(
    conn: &Connection,
    bot_id: &str,
    repo: &str,
    label: &str,
    poll_every_ms: i64,
    cooldown_ms: i64,
) -> Result<Trigger> {
    crate::store::bots::validate_repo(repo)?;
    if label.trim().is_empty() {
        return Err(BotsError::invalid("an issue trigger needs a label"));
    }
    let every = poll_every_ms.max(MIN_POLL_MS);
    store::create_trigger(
        conn,
        bot_id,
        "github_issues",
        &json!({"repo": repo, "label": label.trim()}),
        every,
        cooldown_ms.max(0),
    )
}

fn check_secret_env(secret_env: &str, example: &str) -> Result<()> {
    if crate::http::valid_env_name(secret_env) {
        Ok(())
    } else {
        Err(BotsError::invalid(format!(
            "secret_env must be an environment variable name like {example}, not the secret itself"
        )))
    }
}

/// Create a webhook trigger. The secret is named by an environment variable, never stored.
pub fn create_webhook(
    conn: &Connection,
    bot_id: &str,
    secret_env: &str,
    events_list: &[String],
    cooldown_ms: i64,
) -> Result<Trigger> {
    check_secret_env(secret_env, "RECODE_BOTS_WEBHOOK_SECRET")?;
    let list = if events_list.is_empty() {
        vec!["issues".to_owned()]
    } else {
        events_list.to_vec()
    };
    store::create_trigger(
        conn,
        bot_id,
        "github_webhook",
        &json!({"secret_env": secret_env, "events": list}),
        0,
        cooldown_ms.max(0),
    )
}

/// Follow up on the bot's own open pull requests (failing checks, new review comments) in the
/// bot's GitHub repository. One per bot.
pub fn create_pr_followup(
    conn: &Connection,
    bot_id: &str,
    poll_every_ms: i64,
    cooldown_ms: i64,
) -> Result<Trigger> {
    let bot = bots::get(conn, bot_id)?;
    let Some(repo) = bot.repos.first() else {
        return Err(BotsError::invalid(
            "set the bot's GitHub repository first: this follows the pull requests it opens there",
        ));
    };
    let exists = store::list_triggers(conn, Some(bot_id))?
        .iter()
        .any(|t| t.kind == "github_pr_followup");
    if exists {
        return Err(BotsError::Conflict(
            "this bot already follows up on its pull requests".into(),
        ));
    }
    store::create_trigger(
        conn,
        bot_id,
        "github_pr_followup",
        &json!({"repo": repo}),
        poll_every_ms.max(MIN_POLL_MS),
        cooldown_ms.max(0),
    )
}

/// What a Linear trigger reads.
#[derive(Clone, Debug, Default)]
pub struct NewLinear<'a> {
    /// The environment variable holding a Linear personal API key.
    pub secret_env: &'a str,
    /// An email address, or `me`.
    pub assignee: Option<&'a str>,
    pub label: Option<&'a str>,
    /// Comment on the issue when a pull request opens for it.
    pub comment_on_pr: bool,
    pub poll_every_ms: i64,
    pub cooldown_ms: i64,
}

/// Create a Linear trigger. The API key is named by an environment variable, never stored.
pub fn create_linear(conn: &Connection, bot_id: &str, new: &NewLinear<'_>) -> Result<Trigger> {
    check_secret_env(new.secret_env, "LINEAR_API_KEY")?;
    let assignee = new.assignee.map(str::trim).filter(|a| !a.is_empty());
    let label = new.label.map(str::trim).filter(|l| !l.is_empty());
    if assignee.is_none() && label.is_none() {
        return Err(BotsError::invalid(
            "a Linear trigger needs an assignee (an email address or `me`), a label, or both",
        ));
    }
    if let Some(who) = assignee {
        let email = who.contains('@') && !who.contains(char::is_whitespace);
        if !(who.eq_ignore_ascii_case("me") || email) || who.len() > 200 {
            return Err(BotsError::invalid(
                "the assignee must be an email address or `me`",
            ));
        }
    }
    if label.is_some_and(|l| l.len() > 100) {
        return Err(BotsError::invalid("the label is too long"));
    }
    store::create_trigger(
        conn,
        bot_id,
        "linear_issues",
        &json!({
            "secret_env": new.secret_env,
            "assignee": assignee,
            "label": label,
            "comment_on_pr": new.comment_on_pr,
        }),
        new.poll_every_ms.max(MIN_POLL_MS),
        new.cooldown_ms.max(0),
    )
}

/// Create a Slack trigger for one channel. The bot token is named by an environment variable,
/// never stored.
pub fn create_slack(
    conn: &Connection,
    bot_id: &str,
    secret_env: &str,
    channel: &str,
    poll_every_ms: i64,
    cooldown_ms: i64,
) -> Result<Trigger> {
    check_secret_env(secret_env, "SLACK_BOT_TOKEN")?;
    let channel = channel.trim();
    if !slack::valid_channel(channel) {
        return Err(BotsError::invalid(
            "use the channel's ID (like C0123ABCD, from the channel's details in Slack), not its name",
        ));
    }
    store::create_trigger(
        conn,
        bot_id,
        "slack_mentions",
        &json!({"secret_env": secret_env, "channel": channel}),
        poll_every_ms.max(MIN_POLL_MS),
        cooldown_ms.max(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign(secret: &[u8], body: &[u8]) -> String {
        let key = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, secret);
        format!(
            "sha256={}",
            hex::encode(aws_lc_rs::hmac::sign(&key, body).as_ref())
        )
    }

    #[test]
    fn signature_check_accepts_only_the_right_secret() {
        let body = br#"{"action":"opened"}"#;
        let header = sign(b"s3cret", body);
        assert!(verify_signature(b"s3cret", body, &header));
        assert!(!verify_signature(b"other", body, &header));
        assert!(!verify_signature(b"s3cret", b"tampered", &header));
        assert!(!verify_signature(b"s3cret", body, "sha1=abc"));
        assert!(!verify_signature(b"", body, &header));
    }

    #[test]
    fn pull_request_numbers_and_github_times_parse() {
        assert_eq!(pr_number("https://github.com/acme/app/pull/42"), Some(42));
        assert_eq!(pr_number("https://github.com/acme/app/pull/42/"), Some(42));
        assert_eq!(pr_number("https://github.com/acme/app/issues/42"), None);
        assert_eq!(github_ms("1970-01-01T00:00:01Z"), Some(1000));
        assert_eq!(github_ms("yesterday"), None);
    }

    #[test]
    fn only_new_human_feedback_is_passed_on() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open_in_memory().unwrap();
        let bot = bots::create(&conn, &crate::testutil::new_bot(dir.path())).unwrap();
        let comment =
            |id: u64, body: &str, state: Option<&str>, bot_author: bool, at: &str| PrComment {
                kind: if state.is_some() { "review" } else { "line" }.into(),
                id,
                author: "alice".into(),
                author_is_bot: bot_author,
                body: body.into(),
                location: Some("src/lib.rs:3".into()),
                review_state: state.map(str::to_owned),
                url: format!("https://c/{id}"),
                created_at: at.into(),
            };
        let since = github_ms("2026-12-01T00:00:00Z").unwrap();
        let now = "2026-12-02T00:00:00Z";
        let marker = crate::controller::marker(&bot.id, "task_1");
        assert!(worth_passing_on(
            &bot,
            &comment(1, "rename this", None, false, now),
            since
        ));
        assert!(worth_passing_on(
            &bot,
            &comment(2, "needs tests", Some("CHANGES_REQUESTED"), false, now),
            since
        ));
        assert!(!worth_passing_on(
            &bot,
            &comment(3, "LGTM", Some("APPROVED"), false, now),
            since
        ));
        assert!(!worth_passing_on(
            &bot,
            &comment(4, "nit", None, true, now),
            since
        ));
        assert!(!worth_passing_on(
            &bot,
            &comment(5, "  ", None, false, now),
            since
        ));
        assert!(!worth_passing_on(
            &bot,
            &comment(6, &marker, None, false, now),
            since
        ));
        assert!(!worth_passing_on(
            &bot,
            &comment(7, "old", None, false, "2026-11-01T00:00:00Z"),
            since
        ));
        assert!(!worth_passing_on(
            &bot,
            &comment(8, "when?", None, false, "soon"),
            since
        ));
    }
}
