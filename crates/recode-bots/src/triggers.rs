//! Repository events that wake a bot.
//!
//! - `github_issues`: poll open issues with a label through `gh` (works on a laptop).
//! - `github_webhook`: signed GitHub deliveries (`X-Hub-Signature-256`), for when a tunnel makes
//!   the dashboard reachable.
//!
//! Both deduplicate by delivery id, ignore events that carry the bot's own marker (so a bot does
//! not react to its own pull requests), respect a cooldown and follow the bot's
//! `act_on_events` policy. Issue text is untrusted data: it is fenced in the lead's context.

use crate::controller::marker_prefix;
use crate::db::immediate;
use crate::error::{BotsError, Result};
use crate::github::{GitHub, Issue};
use crate::model::{Bot, BotState, Rule};
use crate::store::triggers::{self as store, Trigger};
use crate::store::{bots, events, inbox};
use rusqlite::Connection;
use serde_json::json;

const MAX_BODY: usize = 4_000;
const MIN_POLL_MS: i64 = 60_000;

/// Poll every due `github_issues` trigger of an active bot.
pub fn poll_due(conn: &mut Connection, github: &dyn GitHub, bot: &Bot, now: i64) -> Result<()> {
    for trigger in store::list_triggers(conn, Some(&bot.id))? {
        if trigger.kind != "github_issues" || trigger.paused {
            continue;
        }
        if trigger
            .last_polled_at_ms
            .is_some_and(|t| now - t < trigger.poll_every_ms)
        {
            continue;
        }
        let repo = config_str(&trigger, "repo")?;
        let label = config_str(&trigger, "label")?;
        let issues = match github.list_issues(&repo, &label) {
            Ok(issues) => issues,
            Err(e) => {
                store::note_trigger(
                    conn,
                    &trigger.id,
                    Some(now),
                    None,
                    &format!("check failed: {e}"),
                )?;
                continue;
            }
        };
        let mut fired = 0;
        let mut last_fired = trigger.last_fired_at_ms;
        for issue in issues.iter().rev() {
            let delivery = format!("issue:{repo}#{}", issue.number);
            if is_own(bot, &issue.body) || seen(conn, &delivery)? {
                continue;
            }
            if last_fired.is_some_and(|t| now - t < trigger.cooldown_ms) {
                break;
            }
            let payload = issue_event(&repo, issue);
            if deliver(conn, bot, &trigger, "github", &delivery, payload)? {
                fired += 1;
                last_fired = Some(now);
            }
        }
        let status = format!("checked {} issues, acted on {fired}", issues.len());
        store::note_trigger(
            conn,
            &trigger.id,
            Some(now),
            (fired > 0).then_some(now),
            &status,
        )?;
    }
    Ok(())
}

fn config_str(trigger: &Trigger, key: &str) -> Result<String> {
    trigger
        .config
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .ok_or_else(|| BotsError::invalid(format!("trigger {} has no `{key}`", trigger.id)))
}

fn is_own(bot: &Bot, text: &str) -> bool {
    text.contains(&marker_prefix(&bot.id))
}

fn seen(conn: &Connection, delivery: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_deliveries WHERE source = 'github' AND delivery_id = ?1)",
        [delivery],
        |r| r.get(0),
    )?)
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

/// Record a delivery and act on it as the policy says. Returns false for a duplicate.
fn deliver(
    conn: &mut Connection,
    bot: &Bot,
    trigger: &Trigger,
    source: &str,
    delivery: &str,
    payload: serde_json::Value,
) -> Result<bool> {
    let text = payload
        .get("text")
        .and_then(|t| t.as_str())
        .unwrap_or_default()
        .to_owned();
    immediate(conn, |tx| {
        if !store::record_delivery(tx, source, delivery, &bot.id, Some(&trigger.id))? {
            return Ok(false);
        }
        match bot.policy.act_on_events {
            Rule::Deny => {
                let note =
                    format!("Ignored a repository event ({delivery}): acting on events is off.");
                events::append(tx, &plain(&bot.id, "ignored", &note))?;
            }
            Rule::Ask => {
                let title = payload
                    .get("text")
                    .and_then(|t| t.as_str())
                    .map(|t| cut(t.lines().next().unwrap_or(t), 120))
                    .unwrap_or("Repository event");
                inbox::create(
                    tx,
                    &inbox::NewItem {
                        bot_id: &bot.id,
                        kind: "approval",
                        title: &format!("Act on: {title}"),
                        why: "A repository event arrived. The bot asks before starting work from events.",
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
        Ok(true)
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
    if deliver(conn, &bot, &trigger, "github_webhook", delivery_id, event)? {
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

/// Create a webhook trigger. The secret is named by an environment variable, never stored.
pub fn create_webhook(
    conn: &Connection,
    bot_id: &str,
    secret_env: &str,
    events_list: &[String],
    cooldown_ms: i64,
) -> Result<Trigger> {
    let valid = !secret_env.is_empty()
        && secret_env
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if !valid {
        return Err(BotsError::invalid(
            "secret_env must be an environment variable name like RECODE_BOTS_WEBHOOK_SECRET",
        ));
    }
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
}
