//! The Linear boundary. The `linear_issues` trigger reads issues and posts comments only through
//! [`Linear`], so tests use [`FakeLinear`] and never touch the network. [`LinearHttp`] calls
//! Linear's GraphQL API with a personal API key read from the environment variable the trigger
//! names (see [`crate::http::secret`]). The key is never stored, logged or put on a command line.

use crate::error::{BotsError, Result};
use crate::http::{self, Method, Request};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Mutex;

pub const API_URL: &str = "https://api.linear.app/graphql";
/// Issues read per poll.
pub const MAX_ISSUES: usize = 20;

/// An open Linear issue.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinearIssue {
    /// Linear's internal id (used to comment).
    pub id: String,
    /// The readable key, such as `ENG-42`.
    pub identifier: String,
    pub title: String,
    pub description: String,
    pub url: String,
    /// Who opened it, when Linear says.
    pub creator: String,
    pub updated_at: String,
}

/// Which issues to read. At least one of the two is set; with both, an issue must match both.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinearFilter {
    /// An email address, or `me` for the owner of the API key.
    pub assignee: Option<String>,
    /// A label name, compared without case.
    pub label: Option<String>,
}

pub trait Linear: Send + Sync {
    /// Open issues (not completed or canceled) matching `filter`, most recently updated first,
    /// at most [`MAX_ISSUES`].
    fn list_issues(&self, secret_env: &str, filter: &LinearFilter) -> Result<Vec<LinearIssue>>;
    /// Add a comment to issue `issue_id`. The caller sends it once and reports a failure; it is
    /// not retried, because a failed reply may still have been posted.
    fn comment(&self, secret_env: &str, issue_id: &str, body: &str) -> Result<()>;
}

/// The GraphQL `IssueFilter` for `filter`.
pub fn filter_json(filter: &LinearFilter) -> serde_json::Value {
    let mut out = json!({"state": {"type": {"nin": ["completed", "canceled"]}}});
    if let Some(who) = filter.assignee.as_deref().map(str::trim) {
        out["assignee"] = if who.eq_ignore_ascii_case("me") {
            json!({"isMe": {"eq": true}})
        } else {
            json!({"email": {"eqIgnoreCase": who}})
        };
    }
    if let Some(label) = filter.label.as_deref().map(str::trim) {
        out["labels"] = json!({"name": {"eqIgnoreCase": label}});
    }
    out
}

const ISSUES_QUERY: &str = "query RecodeIssues($filter: IssueFilter) { issues(filter: $filter, \
    first: 20, orderBy: updatedAt) { nodes { id identifier title description url updatedAt \
    creator { name } } } }";

const COMMENT_MUTATION: &str = "mutation RecodeComment($issueId: String!, $body: String!) { \
    commentCreate(input: {issueId: $issueId, body: $body}) { success } }";

/// The first GraphQL error, or the HTTP status when the body says nothing.
fn failure(status: u16, value: Option<&serde_json::Value>) -> Option<String> {
    let message = value
        .and_then(|v| v.get("errors"))
        .and_then(|e| e.as_array())
        .and_then(|list| list.first())
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
        .map(crate::store::clean);
    match (message, status) {
        (Some(m), _) => Some(m),
        (None, 401 | 403) => Some(format!("Linear refused the API key (HTTP {status})")),
        (None, s) if s >= 400 => Some(format!("Linear answered HTTP {s}")),
        _ => None,
    }
}

#[derive(Deserialize)]
struct Creator {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    id: String,
    identifier: String,
    title: String,
    description: Option<String>,
    url: String,
    updated_at: String,
    creator: Option<Creator>,
}

/// Parse the answer to [`ISSUES_QUERY`].
pub(crate) fn parse_issues(status: u16, body: &str) -> Result<Vec<LinearIssue>> {
    let value: Option<serde_json::Value> = serde_json::from_str(body).ok();
    if let Some(problem) = failure(status, value.as_ref()) {
        return Err(BotsError::Linear(problem));
    }
    let nodes = value
        .as_ref()
        .and_then(|v| v.pointer("/data/issues/nodes"))
        .cloned()
        .ok_or_else(|| BotsError::Linear("the answer had no issue list".into()))?;
    let nodes: Vec<Node> = serde_json::from_value(nodes)?;
    Ok(nodes
        .into_iter()
        .take(MAX_ISSUES)
        .map(|n| LinearIssue {
            id: n.id,
            identifier: n.identifier,
            title: n.title,
            description: n.description.unwrap_or_default(),
            url: n.url,
            creator: n.creator.map(|c| c.name).unwrap_or_default(),
            updated_at: n.updated_at,
        })
        .collect())
}

/// Parse the answer to [`COMMENT_MUTATION`].
pub(crate) fn parse_comment(status: u16, body: &str) -> Result<()> {
    let value: Option<serde_json::Value> = serde_json::from_str(body).ok();
    if let Some(problem) = failure(status, value.as_ref()) {
        return Err(BotsError::Linear(problem));
    }
    let ok = value
        .as_ref()
        .and_then(|v| v.pointer("/data/commentCreate/success"))
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(BotsError::Linear(
            "Linear did not confirm the comment".into(),
        ))
    }
}

/// Linear's GraphQL API over HTTPS (through `curl`; see [`crate::http`]).
#[derive(Clone, Debug, Default)]
pub struct LinearHttp;

impl LinearHttp {
    fn post(secret_env: &str, body: &serde_json::Value) -> Result<http::Response> {
        let key = http::secret(secret_env).map_err(BotsError::Linear)?;
        let body = serde_json::to_string(body)?;
        http::send(&Request {
            method: Method::Post,
            url: API_URL,
            // A personal API key goes in the header as it is, without `Bearer`.
            authorization: &key,
            json: Some(&body),
        })
        .map_err(BotsError::Linear)
    }
}

impl Linear for LinearHttp {
    fn list_issues(&self, secret_env: &str, filter: &LinearFilter) -> Result<Vec<LinearIssue>> {
        let body = json!({"query": ISSUES_QUERY, "variables": {"filter": filter_json(filter)}});
        let answer = Self::post(secret_env, &body)?;
        parse_issues(answer.status, &answer.body)
    }

    fn comment(&self, secret_env: &str, issue_id: &str, body: &str) -> Result<()> {
        let request = json!({
            "query": COMMENT_MUTATION,
            "variables": {"issueId": issue_id, "body": body},
        });
        let answer = Self::post(secret_env, &request)?;
        parse_comment(answer.status, &answer.body)
    }
}

/// In-memory Linear for tests.
#[derive(Debug, Default)]
pub struct FakeLinear {
    pub state: Mutex<FakeLinearState>,
}

#[derive(Debug, Default)]
pub struct FakeLinearState {
    pub issues: Vec<LinearIssue>,
    /// `(issue id, body)` for every comment posted.
    pub comments: Vec<(String, String)>,
    /// The filters asked for, in order.
    pub filters: Vec<LinearFilter>,
    pub fail_list: bool,
    pub fail_comment: bool,
}

impl FakeLinear {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, FakeLinearState>> {
        self.state
            .lock()
            .map_err(|_| BotsError::Linear("fake Linear lock poisoned".into()))
    }

    pub fn add_issue(&self, issue: LinearIssue) -> Result<()> {
        self.lock()?.issues.push(issue);
        Ok(())
    }

    pub fn comments(&self) -> Result<Vec<(String, String)>> {
        Ok(self.lock()?.comments.clone())
    }

    pub fn set_fail_comment(&self, fail: bool) -> Result<()> {
        self.lock()?.fail_comment = fail;
        Ok(())
    }
}

impl Linear for FakeLinear {
    fn list_issues(&self, _secret_env: &str, filter: &LinearFilter) -> Result<Vec<LinearIssue>> {
        let mut state = self.lock()?;
        state.filters.push(filter.clone());
        if state.fail_list {
            return Err(BotsError::Linear("simulated list failure".into()));
        }
        Ok(state.issues.iter().take(MAX_ISSUES).cloned().collect())
    }

    fn comment(&self, _secret_env: &str, issue_id: &str, body: &str) -> Result<()> {
        let mut state = self.lock()?;
        if state.fail_comment {
            return Err(BotsError::Linear("simulated comment failure".into()));
        }
        state.comments.push((issue_id.to_owned(), body.to_owned()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_name_the_assignee_or_label_and_skip_closed_issues() {
        let me = filter_json(&LinearFilter {
            assignee: Some("me".into()),
            label: None,
        });
        assert_eq!(me["assignee"], json!({"isMe": {"eq": true}}));
        assert_eq!(me["state"]["type"]["nin"][0], "completed");
        assert!(me.get("labels").is_none());
        let both = filter_json(&LinearFilter {
            assignee: Some("dev@example.com".into()),
            label: Some(" bot ".into()),
        });
        assert_eq!(
            both["assignee"],
            json!({"email": {"eqIgnoreCase": "dev@example.com"}})
        );
        assert_eq!(both["labels"], json!({"name": {"eqIgnoreCase": "bot"}}));
    }

    #[test]
    fn answers_parse_and_errors_carry_linear_s_message() {
        let body = r#"{"data": {"issues": {"nodes": [{"id": "uuid-1", "identifier": "ENG-1",
            "title": "Crash", "description": null, "url": "https://linear.app/x/issue/ENG-1",
            "updatedAt": "2026-12-03T00:00:00.000Z", "creator": {"name": "Ada"}}]}}}"#;
        let issues = parse_issues(200, body).unwrap();
        assert_eq!(issues[0].identifier, "ENG-1");
        assert_eq!(issues[0].creator, "Ada");
        assert_eq!(issues[0].description, "");
        let err = parse_issues(
            400,
            r#"{"errors": [{"message": "Authentication required"}]}"#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("Authentication required"), "{err}");
        assert!(parse_issues(401, "not json").is_err());
        assert!(parse_comment(200, r#"{"data": {"commentCreate": {"success": true}}}"#).is_ok());
        assert!(parse_comment(200, r#"{"data": {"commentCreate": {"success": false}}}"#).is_err());
    }
}
