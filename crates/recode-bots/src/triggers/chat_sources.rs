//! Linear and Slack: polling for work, and replies to the place a request came from.

use super::*;

// ---- Linear ----------------------------------------------------------------------------------

pub(super) fn poll_linear(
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

pub(super) fn linear_event(issue: &LinearIssue) -> serde_json::Value {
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

pub(super) fn poll_slack(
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

pub(super) fn slack_event(channel: &str, message: &SlackMessage) -> serde_json::Value {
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
pub(super) fn send_slack(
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
pub(super) fn reply_failed(conn: &Connection, link: &Link, problem: &str) -> Result<String> {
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
pub(super) fn follow_links(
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
pub(super) fn send_linear(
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
pub(super) fn final_reply(link: &Link, work: &[Task]) -> String {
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
