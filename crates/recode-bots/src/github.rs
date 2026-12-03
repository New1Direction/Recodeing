//! The GitHub boundary. The controller only talks to GitHub through [`GitHub`], so tests use
//! [`FakeGitHub`] and never touch the network. [`GhCli`] uses the `gh` command, which keeps
//! its own sign-in; no token passes through Recodeing.

use crate::error::{BotsError, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::{Command, Stdio};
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

pub trait GitHub: Send + Sync {
    /// The pull request whose head is `head`, in any state.
    fn find_pr(&self, repo: &str, head: &str) -> Result<Option<PullRequest>>;
    fn create_pr(&self, repo: &str, request: &PrRequest) -> Result<PullRequest>;
    /// Push `branch` from `worktree` to `origin`.
    fn push(&self, worktree: &Path, branch: &str) -> Result<()>;
    /// Open issues with `label`, newest first, at most 20.
    fn list_issues(&self, repo: &str, label: &str) -> Result<Vec<Issue>>;
}

/// `gh` command line client.
#[derive(Clone, Debug, Default)]
pub struct GhCli;

fn gh(args: &[&str], stdin: Option<&str>) -> Result<String> {
    use std::io::Write;
    let mut child = Command::new("gh")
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

    fn push(&self, worktree: &Path, branch: &str) -> Result<()> {
        crate::git::push(worktree, branch)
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

    fn push(&self, _worktree: &Path, branch: &str) -> Result<()> {
        let mut state = self.lock()?;
        if state.fail_push {
            return Err(BotsError::Git("simulated push failure".into()));
        }
        state.pushes.push(branch.to_owned());
        Ok(())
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
}
