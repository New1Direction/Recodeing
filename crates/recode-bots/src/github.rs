//! The GitHub boundary. The controller only talks to GitHub through [`GitHub`], so tests use
//! [`FakeGitHub`] and never touch the network. [`GhCli`] uses the `gh` command, which keeps
//! its own sign-in; no token passes through Recodeing.

use crate::error::{BotsError, Result};
use recode_tape::checkout::command_with_git;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;

/// A pull request as GitHub reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    /// `OPEN`, `CLOSED` or `MERGED`.
    pub state: String,
    pub head: String,
}

impl PullRequest {
    pub fn merged(&self) -> bool {
        self.state.eq_ignore_ascii_case("merged")
    }
}

/// What to open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PrRequest {
    pub head: String,
    pub base: String,
    pub title: String,
    pub body: String,
}

impl PrRequest {
    /// Refuse it if a credential is in what GitHub would show.
    pub fn check(&self) -> Result<()> {
        recode_tape::outgoing::check_texts(&[
            ("the title of the pull request", &self.title),
            ("the text of the pull request", &self.body),
        ])?;
        Ok(())
    }
}

/// An open issue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub url: String,
    pub author: String,
    pub updated_at: String,
}

/// A check on a pull request's head commit that finished and failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedCheck {
    pub name: String,
    /// `failure`, `timed_out`, `action_required`, `startup_failure` or `error`.
    pub conclusion: String,
    pub url: String,
}

/// Something a person wrote on a pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrComment {
    /// `review` (a review's summary), `line` (a comment on a line) or `conversation`.
    pub kind: String,
    pub id: u64,
    pub author: String,
    /// The author is an app or bot account, not a person.
    pub author_is_bot: bool,
    pub body: String,
    /// For a line comment, `path:line`.
    pub location: Option<String>,
    /// For a review: `CHANGES_REQUESTED`, `COMMENTED` or `APPROVED`.
    pub review_state: Option<String>,
    pub url: String,
    /// When it was written, as GitHub reports it (RFC 3339).
    pub created_at: String,
}

/// What the follow-up trigger reads about one pull request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrFeedback {
    pub number: u64,
    pub url: String,
    /// `open` or `closed`.
    pub state: String,
    pub merged: bool,
    pub head_ref: String,
    pub head_sha: String,
    /// Checks on the head commit that finished and failed. Running checks are not listed.
    pub failed_checks: Vec<FailedCheck>,
    pub comments: Vec<PrComment>,
}

impl PrFeedback {
    pub fn is_open(&self) -> bool {
        self.state.eq_ignore_ascii_case("open") && !self.merged
    }
}

pub trait GitHub: Send + Sync {
    /// The pull request whose head is `head`, in any state.
    fn find_pr(&self, repo: &str, head: &str) -> Result<Option<PullRequest>>;
    fn create_pr(&self, repo: &str, request: &PrRequest) -> Result<PullRequest>;
    /// Push `branch` from `worktree` (belonging to `project`) to `origin`.
    fn push(&self, project: &Path, worktree: &Path, branch: &str) -> Result<()>;
    /// Open issues with `label`, newest first, at most 20.
    fn list_issues(&self, repo: &str, label: &str) -> Result<Vec<Issue>>;
    /// Pull request `number`: its state, the checks that failed on its head commit, and what
    /// people wrote on it since `since_ms` (review summaries, line comments, conversation).
    /// Read only: nothing here changes the pull request.
    fn pr_feedback(&self, repo: &str, number: u64, since_ms: i64) -> Result<PrFeedback> {
        let _ = (repo, since_ms);
        Err(BotsError::GitHub(format!(
            "this GitHub client cannot read pull request {number}"
        )))
    }
    /// Push local `branch` from `worktree` (belonging to `project`) to `remote_branch` on `origin` (a follow-up updates
    /// the pull request it fixes). Never forced.
    fn push_to(
        &self,
        project: &Path,
        worktree: &Path,
        branch: &str,
        remote_branch: &str,
    ) -> Result<()> {
        if branch == remote_branch {
            return self.push(project, worktree, branch);
        }
        Err(BotsError::GitHub(format!(
            "this GitHub client cannot push {branch} to {remote_branch}"
        )))
    }
}

/// `gh` command line client.
#[derive(Clone, Debug, Default)]
pub struct GhCli;

fn gh(args: &[&str], stdin: Option<&str>) -> Result<String> {
    use std::io::Write;
    let mut child = command_with_git("gh")
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| BotsError::GitHub(format!("could not run gh: {e}")))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(text.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(BotsError::GitHub(format!(
            "gh {} failed: {}",
            args.iter().take(2).copied().collect::<Vec<_>>().join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhPr {
    number: u64,
    url: String,
    state: String,
    head_ref_name: String,
}

#[derive(Deserialize)]
struct GhAuthor {
    login: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhIssue {
    number: u64,
    title: String,
    #[serde(default)]
    body: String,
    url: String,
    author: Option<GhAuthor>,
    updated_at: String,
}

#[derive(Deserialize)]
struct RestUser {
    login: String,
    #[serde(rename = "type", default)]
    kind: String,
}

#[derive(Deserialize)]
struct RestHead {
    #[serde(rename = "ref")]
    git_ref: String,
    sha: String,
}

#[derive(Deserialize)]
struct RestPull {
    number: u64,
    html_url: String,
    state: String,
    #[serde(default)]
    merged: bool,
    head: RestHead,
}

#[derive(Deserialize)]
struct RestCheckRuns {
    #[serde(default)]
    check_runs: Vec<RestCheckRun>,
}

#[derive(Deserialize)]
struct RestCheckRun {
    name: String,
    #[serde(default)]
    status: String,
    conclusion: Option<String>,
    html_url: Option<String>,
    details_url: Option<String>,
}

#[derive(Deserialize)]
struct RestCombinedStatus {
    #[serde(default)]
    statuses: Vec<RestStatus>,
}

#[derive(Deserialize)]
struct RestStatus {
    context: String,
    state: String,
    target_url: Option<String>,
}

#[derive(Deserialize)]
struct RestReview {
    id: u64,
    user: Option<RestUser>,
    body: Option<String>,
    #[serde(default)]
    state: String,
    #[serde(default)]
    html_url: String,
    submitted_at: Option<String>,
}

#[derive(Deserialize)]
struct RestComment {
    id: u64,
    user: Option<RestUser>,
    body: Option<String>,
    path: Option<String>,
    line: Option<u64>,
    original_line: Option<u64>,
    #[serde(default)]
    html_url: String,
    created_at: String,
}

/// The raw `gh api` answers for one pull request.
pub(crate) struct RawFeedback<'a> {
    pub pull: &'a str,
    pub check_runs: &'a str,
    pub status: &'a str,
    pub reviews: &'a str,
    pub line_comments: &'a str,
    pub conversation: &'a str,
}

fn author(user: Option<RestUser>) -> (String, bool) {
    match user {
        Some(u) => {
            let bot = u.kind.eq_ignore_ascii_case("bot") || u.login.ends_with("[bot]");
            (u.login, bot)
        }
        None => ("ghost".to_owned(), false),
    }
}

/// Turn GitHub's REST answers into [`PrFeedback`].
pub(crate) fn parse_feedback(raw: &RawFeedback<'_>) -> Result<PrFeedback> {
    let pull: RestPull = serde_json::from_str(raw.pull)?;
    let runs: RestCheckRuns = serde_json::from_str(raw.check_runs)?;
    let status: RestCombinedStatus = serde_json::from_str(raw.status)?;
    let reviews: Vec<RestReview> = serde_json::from_str(raw.reviews)?;
    let lines: Vec<RestComment> = serde_json::from_str(raw.line_comments)?;
    let conversation: Vec<RestComment> = serde_json::from_str(raw.conversation)?;
    let mut failed_checks = Vec::new();
    for run in runs.check_runs {
        let conclusion = run.conclusion.unwrap_or_default().to_ascii_lowercase();
        let failed = matches!(
            conclusion.as_str(),
            "failure" | "timed_out" | "action_required" | "startup_failure"
        );
        if run.status.eq_ignore_ascii_case("completed") && failed {
            failed_checks.push(FailedCheck {
                name: run.name,
                conclusion,
                url: run.html_url.or(run.details_url).unwrap_or_default(),
            });
        }
    }
    for st in status.statuses {
        let state = st.state.to_ascii_lowercase();
        if matches!(state.as_str(), "failure" | "error") {
            failed_checks.push(FailedCheck {
                name: st.context,
                conclusion: state,
                url: st.target_url.unwrap_or_default(),
            });
        }
    }
    let mut comments = Vec::new();
    for review in reviews {
        let (login, bot) = author(review.user);
        comments.push(PrComment {
            kind: "review".into(),
            id: review.id,
            author: login,
            author_is_bot: bot,
            body: review.body.unwrap_or_default(),
            location: None,
            review_state: Some(review.state),
            url: review.html_url,
            created_at: review.submitted_at.unwrap_or_default(),
        });
    }
    for (kind, list) in [("line", lines), ("conversation", conversation)] {
        for c in list {
            let (login, bot) = author(c.user);
            let location = c.path.map(|p| match c.line.or(c.original_line) {
                Some(n) => format!("{p}:{n}"),
                None => p,
            });
            comments.push(PrComment {
                kind: kind.into(),
                id: c.id,
                author: login,
                author_is_bot: bot,
                body: c.body.unwrap_or_default(),
                location,
                review_state: None,
                url: c.html_url,
                created_at: c.created_at,
            });
        }
    }
    Ok(PrFeedback {
        number: pull.number,
        url: pull.html_url,
        state: pull.state.to_ascii_lowercase(),
        merged: pull.merged,
        head_ref: pull.head.git_ref,
        head_sha: pull.head.sha,
        failed_checks,
        comments,
    })
}

/// `since_ms` as the ISO 8601 time GitHub's `since` parameter takes.
fn iso_since(since_ms: i64) -> String {
    jiff::Timestamp::from_second(since_ms.max(0) / 1000)
        .map(|t| t.to_string())
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned())
}

impl GitHub for GhCli {
    fn find_pr(&self, repo: &str, head: &str) -> Result<Option<PullRequest>> {
        let out = gh(
            &[
                "pr",
                "list",
                "-R",
                repo,
                "--head",
                head,
                "--state",
                "all",
                "--limit",
                "5",
                "--json",
                "number,url,state,headRefName",
            ],
            None,
        )?;
        let prs: Vec<GhPr> = serde_json::from_str(&out)?;
        Ok(prs
            .into_iter()
            .find(|pr| pr.head_ref_name == head)
            .map(|pr| PullRequest {
                number: pr.number,
                url: pr.url,
                state: pr.state,
                head: pr.head_ref_name,
            }))
    }

    fn create_pr(&self, repo: &str, request: &PrRequest) -> Result<PullRequest> {
        request.check()?;
        gh(
            &[
                "pr",
                "create",
                "-R",
                repo,
                "--head",
                &request.head,
                "--base",
                &request.base,
                "--title",
                &request.title,
                "--body-file",
                "-",
            ],
            Some(&request.body),
        )?;
        self.find_pr(repo, &request.head)?.ok_or_else(|| {
            BotsError::GitHub("gh reported success but the pull request was not found".into())
        })
    }

    fn push(&self, project: &Path, worktree: &Path, branch: &str) -> Result<()> {
        crate::git::push(project, worktree, branch)
    }

    fn push_to(
        &self,
        project: &Path,
        worktree: &Path,
        branch: &str,
        remote_branch: &str,
    ) -> Result<()> {
        crate::git::push_to(project, worktree, branch, remote_branch)
    }

    fn list_issues(&self, repo: &str, label: &str) -> Result<Vec<Issue>> {
        let out = gh(
            &[
                "issue",
                "list",
                "-R",
                repo,
                "--label",
                label,
                "--state",
                "open",
                "--limit",
                "20",
                "--json",
                "number,title,body,url,author,updatedAt",
            ],
            None,
        )?;
        let issues: Vec<GhIssue> = serde_json::from_str(&out)?;
        Ok(issues
            .into_iter()
            .map(|i| Issue {
                number: i.number,
                title: i.title,
                body: i.body,
                url: i.url,
                author: i.author.map(|a| a.login).unwrap_or_default(),
                updated_at: i.updated_at,
            })
            .collect())
    }

    fn pr_feedback(&self, repo: &str, number: u64, since_ms: i64) -> Result<PrFeedback> {
        crate::store::bots::validate_repo(repo)?;
        let base = format!("repos/{repo}");
        let pull = gh(&["api", &format!("{base}/pulls/{number}")], None)?;
        let head: RestPull = serde_json::from_str(&pull)?;
        let sha = &head.head.sha;
        if !sha.chars().all(|c| c.is_ascii_hexdigit()) || sha.is_empty() {
            return Err(BotsError::GitHub(format!(
                "pull request {number} reported an unexpected head commit"
            )));
        }
        let since = iso_since(since_ms);
        let check_runs = gh(
            &[
                "api",
                &format!("{base}/commits/{sha}/check-runs?per_page=100"),
            ],
            None,
        )?;
        let status = gh(&["api", &format!("{base}/commits/{sha}/status")], None)?;
        let reviews = gh(
            &[
                "api",
                &format!("{base}/pulls/{number}/reviews?per_page=100"),
            ],
            None,
        )?;
        let line_comments = gh(
            &[
                "api",
                &format!("{base}/pulls/{number}/comments?per_page=100&since={since}"),
            ],
            None,
        )?;
        let conversation = gh(
            &[
                "api",
                &format!("{base}/issues/{number}/comments?per_page=100&since={since}"),
            ],
            None,
        )?;
        parse_feedback(&RawFeedback {
            pull: &pull,
            check_runs: &check_runs,
            status: &status,
            reviews: &reviews,
            line_comments: &line_comments,
            conversation: &conversation,
        })
    }
}

/// How the fake should misbehave on the next `create_pr`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CreateFault {
    #[default]
    None,
    /// Fail without creating anything.
    FailBefore,
    /// Create the pull request, then report an error (a lost reply).
    FailAfter,
}

/// In-memory GitHub for tests.
#[derive(Debug, Default)]
pub struct FakeGitHub {
    pub state: Mutex<FakeState>,
}

#[derive(Debug, Default)]
pub struct FakeState {
    pub prs: Vec<(String, PullRequest)>,
    pub pushes: Vec<String>,
    pub creates: u32,
    pub fault: CreateFault,
    pub issues: Vec<(String, Issue)>,
    pub fail_push: bool,
    /// Failed checks per (repo, pull request number).
    pub failed_checks: Vec<(String, u64, FailedCheck)>,
    /// Comments per (repo, pull request number).
    pub pr_comments: Vec<(String, u64, PrComment)>,
    /// Make the next `pr_feedback` calls fail.
    pub fail_feedback: bool,
}

impl FakeGitHub {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, FakeState>> {
        self.state
            .lock()
            .map_err(|_| BotsError::GitHub("fake GitHub lock poisoned".into()))
    }

    pub fn set_fault(&self, fault: CreateFault) -> Result<()> {
        self.lock()?.fault = fault;
        Ok(())
    }

    pub fn add_issue(&self, repo: &str, issue: Issue) -> Result<()> {
        self.lock()?.issues.push((repo.to_owned(), issue));
        Ok(())
    }

    pub fn add_failed_check(&self, repo: &str, number: u64, check: FailedCheck) -> Result<()> {
        self.lock()?
            .failed_checks
            .push((repo.to_owned(), number, check));
        Ok(())
    }

    pub fn add_pr_comment(&self, repo: &str, number: u64, comment: PrComment) -> Result<()> {
        self.lock()?
            .pr_comments
            .push((repo.to_owned(), number, comment));
        Ok(())
    }

    /// Forget the failed checks of a pull request (its checks passed again).
    pub fn clear_failed_checks(&self, repo: &str, number: u64) -> Result<()> {
        self.lock()?
            .failed_checks
            .retain(|(r, n, _)| !(r == repo && *n == number));
        Ok(())
    }

    /// Branches pushed so far, in order.
    pub fn pushes(&self) -> Result<Vec<String>> {
        Ok(self.lock()?.pushes.clone())
    }

    pub fn merge(&self, head: &str) -> Result<()> {
        let mut state = self.lock()?;
        for (_, pr) in state.prs.iter_mut().filter(|(_, pr)| pr.head == head) {
            pr.state = "MERGED".into();
        }
        Ok(())
    }

    pub fn creates(&self) -> Result<u32> {
        Ok(self.lock()?.creates)
    }

    pub fn pr_count(&self) -> Result<usize> {
        Ok(self.lock()?.prs.len())
    }
}

impl GitHub for FakeGitHub {
    fn find_pr(&self, repo: &str, head: &str) -> Result<Option<PullRequest>> {
        Ok(self
            .lock()?
            .prs
            .iter()
            .find(|(r, pr)| r == repo && pr.head == head)
            .map(|(_, pr)| pr.clone()))
    }

    fn create_pr(&self, repo: &str, request: &PrRequest) -> Result<PullRequest> {
        let mut state = self.lock()?;
        state.creates += 1;
        let fault = std::mem::take(&mut state.fault);
        if fault == CreateFault::FailBefore {
            return Err(BotsError::GitHub("simulated failure before create".into()));
        }
        if state
            .prs
            .iter()
            .any(|(r, pr)| r == repo && pr.head == request.head)
        {
            return Err(BotsError::GitHub(
                "a pull request for this branch already exists".into(),
            ));
        }
        let number = state.prs.len() as u64 + 1;
        let pr = PullRequest {
            number,
            url: format!("https://github.com/{repo}/pull/{number}"),
            state: "OPEN".into(),
            head: request.head.clone(),
        };
        state.prs.push((repo.to_owned(), pr.clone()));
        if fault == CreateFault::FailAfter {
            return Err(BotsError::GitHub(
                "simulated lost reply after create".into(),
            ));
        }
        Ok(pr)
    }

    fn push(&self, _project: &Path, _worktree: &Path, branch: &str) -> Result<()> {
        let mut state = self.lock()?;
        if state.fail_push {
            return Err(BotsError::Git("simulated push failure".into()));
        }
        state.pushes.push(branch.to_owned());
        Ok(())
    }

    /// Records the remote branch, the one a pull request sees.
    fn push_to(
        &self,
        project: &Path,
        worktree: &Path,
        _branch: &str,
        remote_branch: &str,
    ) -> Result<()> {
        self.push(project, worktree, remote_branch)
    }

    fn list_issues(&self, repo: &str, _label: &str) -> Result<Vec<Issue>> {
        Ok(self
            .lock()?
            .issues
            .iter()
            .filter(|(r, _)| r == repo)
            .map(|(_, issue)| issue.clone())
            .collect())
    }

    /// The pull request as the fake knows it. The head commit changes with every push of its
    /// branch, so failed checks recorded for it stand for the current head.
    fn pr_feedback(&self, repo: &str, number: u64, _since_ms: i64) -> Result<PrFeedback> {
        let state = self.lock()?;
        if state.fail_feedback {
            return Err(BotsError::GitHub("simulated feedback failure".into()));
        }
        let pr = state
            .prs
            .iter()
            .find(|(r, pr)| r == repo && pr.number == number)
            .map(|(_, pr)| pr.clone())
            .ok_or_else(|| BotsError::GitHub(format!("no pull request {number}")))?;
        let pushes = state.pushes.iter().filter(|b| **b == pr.head).count();
        Ok(PrFeedback {
            number,
            url: pr.url.clone(),
            state: if pr.state.eq_ignore_ascii_case("open") {
                "open".into()
            } else {
                "closed".into()
            },
            merged: pr.merged(),
            head_ref: pr.head.clone(),
            head_sha: format!("{pushes:040x}"),
            failed_checks: state
                .failed_checks
                .iter()
                .filter(|(r, n, _)| r == repo && *n == number)
                .map(|(_, _, c)| c.clone())
                .collect(),
            comments: state
                .pr_comments
                .iter()
                .filter(|(r, n, _)| r == repo && *n == number)
                .map(|(_, _, c)| c.clone())
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rest_answers_become_feedback() {
        let raw = RawFeedback {
            pull: r#"{"number": 7, "html_url": "https://github.com/acme/app/pull/7", "state": "open",
                      "merged": false, "head": {"ref": "recode-bot/b/t", "sha": "abc123"}}"#,
            check_runs: r#"{"total_count": 3, "check_runs": [
                {"name": "build", "status": "completed", "conclusion": "failure", "html_url": "https://ci/1"},
                {"name": "lint", "status": "completed", "conclusion": "success", "html_url": "https://ci/2"},
                {"name": "slow", "status": "in_progress", "conclusion": null, "html_url": "https://ci/3"}]}"#,
            status: r#"{"state": "failure", "statuses": [
                {"context": "ci/legacy", "state": "error", "target_url": "https://legacy"},
                {"context": "ci/ok", "state": "success", "target_url": null}]}"#,
            reviews: r#"[{"id": 11, "user": {"login": "alice", "type": "User"}, "body": "Please rename.",
                          "state": "CHANGES_REQUESTED", "html_url": "https://r/11", "submitted_at": "2026-12-03T10:00:00Z"}]"#,
            line_comments: r#"[{"id": 21, "user": {"login": "reviewbot[bot]", "type": "Bot"}, "body": "nit",
                                "path": "src/lib.rs", "line": 4, "html_url": "https://c/21", "created_at": "2026-12-03T10:01:00Z"}]"#,
            conversation: r#"[{"id": 31, "user": null, "body": "ping", "html_url": "https://c/31",
                               "created_at": "2026-12-03T10:02:00Z"}]"#,
        };
        let fb = parse_feedback(&raw).unwrap();
        assert!(fb.is_open());
        assert_eq!(fb.head_ref, "recode-bot/b/t");
        let names: Vec<&str> = fb.failed_checks.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["build", "ci/legacy"]);
        assert_eq!(fb.comments.len(), 3);
        assert_eq!(
            fb.comments[0].review_state.as_deref(),
            Some("CHANGES_REQUESTED")
        );
        assert_eq!(fb.comments[1].location.as_deref(), Some("src/lib.rs:4"));
        assert!(fb.comments[1].author_is_bot);
        assert_eq!(fb.comments[2].author, "ghost");
        assert_eq!(iso_since(1_765_000_000_123), "2025-12-06T05:46:40Z");
    }
}
