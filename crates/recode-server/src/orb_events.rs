//! What an issue or a webhook's event asks a remote agent to do, and whether it asks for anything.

use serde::Deserialize;
use serde_json::Value;

/// The most agents that one poll starts.
const STARTED_AT_ONCE: usize = 5;

/// One piece of work for a new agent.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Task {
    /// What a trigger remembers, so that it does not start the same work twice.
    pub(super) key: Option<String>,
    pub(super) title: String,
    pub(super) prompt: String,
}

/// An open issue as `gh issue list` gives it.
#[derive(Clone, Debug, Deserialize)]
pub(super) struct Issue {
    pub(super) number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    url: String,
}

impl Issue {
    /// The name that a webhook's event gives the same issue, so that both ways start one agent.
    fn key(&self) -> String {
        // https://HOST/OWNER/REPOSITORY/issues/NUMBER
        let mut parts = self.url.split('/').skip(3);
        match (parts.next(), parts.next()) {
            (Some(owner), Some(repository)) => format!("{owner}/{repository}#{}", self.number),
            _ => self.old_key(),
        }
    }

    /// What a poll called it up to 1.31.0.
    fn old_key(&self) -> String {
        format!("gh#{}", self.number)
    }

    pub(super) fn into_task(self) -> Task {
        let (number, title) = (self.number, &self.title);
        Task {
            key: Some(self.key()),
            prompt: format!("Resolve GitHub issue #{number}: {title}\n\n{}", self.body),
            title: format!("GH #{number}: {title}"),
        }
    }
}

/// Whether a trigger that has `seen` these had an agent for what `key` names. A poll of 1.31.0 or earlier
/// noted an issue by its number alone, until the next poll gives it its name.
pub(super) fn was_seen(seen: &[String], key: &str) -> bool {
    let old = key
        .split_once('#')
        .map(|(_, number)| format!("gh#{number}"));
    seen.iter()
        .any(|one| one == key || Some(one) == old.as_ref())
}

/// `seen` with today's names for the issues in `open` that a poll noted under an old one.
pub(super) fn renamed(seen: &[String], open: &[Issue]) -> Vec<String> {
    let name = |key: &String| {
        let issue = open.iter().find(|issue| issue.old_key() == *key);
        issue.map_or_else(|| key.clone(), Issue::key)
    };
    seen.iter().map(name).collect()
}

/// The issues to start now, and how many are left for the next poll.
pub(super) fn not_started_yet(open: Vec<Issue>, seen: &[String]) -> (Vec<Issue>, usize) {
    let mut new: Vec<_> = open
        .into_iter()
        .filter(|issue| !seen.contains(&issue.key()))
        .collect();
    let waiting = new.len().saturating_sub(STARTED_AT_ONCE);
    new.truncate(STARTED_AT_ONCE);
    (new, waiting)
}

/// The work that a webhook's `event` asks for. The error says why it asks for none.
pub(super) fn task_of(
    event: &Value,
    delivery: Option<&str>,
    wanted: &str,
) -> Result<Task, &'static str> {
    let text = |paths: &[&str]| {
        let found = paths.iter().find_map(|path| event.pointer(path)?.as_str());
        found.map(str::trim).filter(|text| !text.is_empty())
    };
    let is_one_of =
        |path: &str, words: &[&str]| text(&[path]).is_some_and(|it| words.contains(&it));
    let is_over = is_one_of("/action", &["closed", "deleted", "transferred", "remove"])
        || is_one_of("/issue/state", &["closed"])
        || is_one_of("/data/state/type", &["completed", "canceled", "duplicate"]);
    if is_over {
        return Err("the issue is done, closed or gone");
    }
    // Linear sends its projects, comments and cycles to the same address, and says what each is.
    if event.get("data").is_some() && text(&["/type"]).is_some_and(|what| what != "Issue") {
        return Err("it is not about an issue");
    }
    if !has_name(event, wanted) {
        return Err("it does not have the trigger's label or assignee");
    }
    let title = text(&["/issue/title", "/data/title", "/title"]);
    let more = text(&["/issue/body", "/data/description", "/prompt"]);
    if title.or(more).is_none() {
        return Err("the event has no issue, title or prompt");
    }
    let title = title.unwrap_or("Webhook task");
    Ok(Task {
        key: key_of(event).or_else(|| delivery.map(|number| format!("delivery:{number}"))),
        title: format!("Webhook · {title}"),
        prompt: format!("{title}\n\n{}", more.unwrap_or_default())
            .trim()
            .to_owned(),
    })
}

/// One name for an issue in all of its events. The same number in another repository is another issue.
fn key_of(event: &Value) -> Option<String> {
    if let Some(number) = event.pointer("/issue/number").and_then(Value::as_u64) {
        let repository = event.pointer("/repository/full_name");
        let repository = repository.and_then(Value::as_str).unwrap_or("gh");
        return Some(format!("{repository}#{number}"));
    }
    let id = event.pointer("/data/id")?.as_str()?;
    Some(format!("linear:{id}"))
}

/// Whether the issue has `wanted` as a label or an assignee. An event that says neither is let through.
fn has_name(event: &Value, wanted: &str) -> bool {
    let wanted = wanted.trim();
    let names: Vec<&str> = ["/issue", "/data"]
        .iter()
        .filter_map(|path| event.pointer(path))
        .flat_map(|issue| {
            let labels = issue["labels"].as_array().into_iter().flatten();
            labels.chain([&issue["assignee"]])
        })
        .filter_map(|one| {
            ["name", "login"]
                .iter()
                .find_map(|field| one[*field].as_str())
        })
        .collect();
    let says_labels = ["/issue/labels", "/data/labels"]
        .iter()
        .any(|path| event.pointer(path).is_some_and(Value::is_array));
    wanted.is_empty() || !says_labels || names.iter().any(|name| name.eq_ignore_ascii_case(wanted))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn issues(numbers: impl IntoIterator<Item = u64>) -> Vec<Issue> {
        let issue = |number| Issue {
            number,
            title: "t".into(),
            body: String::new(),
            url: String::new(),
        };
        numbers.into_iter().map(issue).collect()
    }

    /// The five newest were all that was asked for, so an older one that was never started stayed hidden.
    #[test]
    fn issues_that_had_their_agent_do_not_hide_an_older_one() {
        let seen: Vec<_> = (3..=9).map(|number| format!("gh#{number}")).collect();
        let (now, waiting) = not_started_yet(issues((1..=9).rev()), &seen);
        assert_eq!(now.iter().map(|i| i.number).collect::<Vec<_>>(), [2, 1]);
        assert_eq!(waiting, 0);
    }

    #[test]
    fn one_poll_starts_five_and_says_how_many_wait() {
        let (now, waiting) = not_started_yet(issues(1..=12), &[]);
        assert_eq!((now.len(), waiting), (5, 7));
    }

    #[test]
    fn the_same_number_in_two_repositories_is_two_issues() {
        let key = |repository: &str| {
            let issue = json!({"number": 7, "title": "t"});
            let event = json!({"issue": issue, "repository": {"full_name": repository}});
            task_of(&event, Some("d-1"), "").unwrap().key
        };
        assert_eq!(key("a/b").as_deref(), Some("a/b#7"));
        assert_ne!(key("a/b"), key("a/c"));
    }

    /// One of the two ways did not know what the other had started, and the issue had two agents.
    #[test]
    fn a_poll_and_a_webhook_call_an_issue_the_same() {
        let listed = r#"[{"number": 7, "title": "t", "body": "", "url": "https://github.com/a/b/issues/7"}]"#;
        let polled: Vec<Issue> = serde_json::from_str(listed).unwrap();
        let event =
            json!({"issue": {"number": 7, "title": "t"}, "repository": {"full_name": "a/b"}});
        let sent = task_of(&event, None, "").unwrap().key.unwrap();
        assert_eq!(polled[0].key(), sent);
        assert!(not_started_yet(polled.clone(), &[sent]).0.is_empty());

        let seen = ["gh#7".to_owned(), "gh#8".to_owned(), "linear:x".to_owned()];
        assert!(was_seen(&seen, "a/b#7") && was_seen(&seen, "linear:x"));
        assert!(!was_seen(&seen, "a/b#9") && !was_seen(&seen, "linear:y"));
        assert_eq!(renamed(&seen, &polled), ["a/b#7", "gh#8", "linear:x"]);
    }

    #[test]
    fn a_finished_issue_or_something_else_of_linear_starts_nothing() {
        let issue = |state: &str| {
            let data = json!({"id": "a-1", "title": "t", "state": {"type": state}});
            json!({"action": "update", "type": "Issue", "data": data})
        };
        for state in ["completed", "canceled", "duplicate"] {
            assert!(task_of(&issue(state), None, "").is_err(), "{state}");
        }
        assert!(task_of(&issue("started"), None, "").is_ok());
        for what in ["Project", "Comment", "Cycle"] {
            let data = json!({"id": "a-1", "name": "n", "description": "All of it"});
            let event = json!({"action": "update", "type": what, "data": data});
            assert!(task_of(&event, None, "").is_err(), "{what}");
        }
    }

    #[test]
    fn an_event_without_an_issue_is_known_by_its_delivery() {
        let event = json!({"title": "Nightly build failed", "prompt": "Fix it"});
        let task = task_of(&event, Some("d-1"), "recode").unwrap();
        assert_eq!(task.key.as_deref(), Some("delivery:d-1"));
        assert_eq!(task.prompt, "Nightly build failed\n\nFix it");
        assert_eq!(task_of(&event, None, "recode").unwrap().key, None);
    }

    #[test]
    fn a_label_or_an_assignee_is_compared_when_the_event_says_them() {
        let event = |issue| json!({ "data": issue });
        let bug = json!([{"name": "Bug"}]);
        let labelled = event(json!({"title": "t", "labels": bug}));
        assert!(task_of(&labelled, None, "bug").is_ok());
        assert!(task_of(&labelled, None, "").is_ok());
        assert!(task_of(&labelled, None, "feature").is_err());
        let assigned = json!({"title": "t", "labels": [], "assignee": {"name": "robin"}});
        assert!(task_of(&event(assigned), None, "robin").is_ok());
        assert!(task_of(&event(json!({"title": "t"})), None, "bug").is_ok());
    }
}
