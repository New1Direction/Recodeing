//! Pull request follow-up: failing checks and new review comments on the pull requests a bot
//! opened become one event per pull request.

use super::*;

// ---- Pull request follow-up ----------------------------------------------------------------

/// The number at the end of a pull request URL (`…/pull/42`).
pub(super) fn pr_number(url: &str) -> Option<u64> {
    let (_, tail) = url.rsplit_once("/pull/")?;
    tail.trim_end_matches('/').parse().ok()
}

/// A time GitHub reported, in milliseconds. `None` when it cannot be read.
pub(super) fn github_ms(text: &str) -> Option<i64> {
    text.parse::<jiff::Timestamp>()
        .ok()
        .map(|t| t.as_millisecond())
}

/// Feedback on `pr` that is new: failed checks on its current head, and comments people wrote
/// after `since` that this trigger has not passed on yet.
pub(super) fn new_feedback(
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
pub(super) fn worth_passing_on(bot: &Bot, comment: &PrComment, since: i64) -> bool {
    let approval = comment.review_state.as_deref().is_some_and(|s| {
        !s.eq_ignore_ascii_case("changes_requested") && !s.eq_ignore_ascii_case("commented")
    });
    !comment.author_is_bot
        && !approval
        && !comment.body.trim().is_empty()
        && !is_own(bot, &comment.body)
        && github_ms(&comment.created_at).is_some_and(|at| at >= since)
}

pub(super) fn poll_pr_followup(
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

pub(super) fn follow_up_event(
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
