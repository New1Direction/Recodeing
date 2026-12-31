//! What `ship_api.rs` looks at before anything is published: what would be sent, whether it holds a key or a
//! password, and the words for the commit and the pull request.

use super::ship_consent::KeysInFiles;
use super::ship_release::{GitChanges, all_files, git_changes, scan, scan_to_publish, web_release};
use crate::chat_visuals_assets::file_tour_api::{classify_chapter, counted};
use recode_tape::checkout::{command_with_git, git_command};
use recode_tape::outgoing::shown_path;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// A commit can wait for the tests in a hook, and for a person who signs it.
const GIT_LIMIT: Duration = Duration::from_secs(10 * 60);

pub(super) struct PreflightReport {
    pub(super) project_name: String,
    pub(super) suggested_slug: String,
    pub(super) is_web_app: bool,
    pub(super) is_git_repo: bool,
    pub(super) branch: String,
    pub(super) has_remote: bool,
    pub(super) gh_available: bool,
    pub(super) changed_files: Vec<String>,
    pub(super) insertions: u64,
    pub(super) deletions: u64,
    pub(super) secret_scan_clean: bool,
    /// In anything that a commit, a push or a published web app would send.
    pub(super) secret_findings: Vec<String>,
    /// In what a commit and a push would send.
    pub(super) git_findings: Vec<String>,
    /// What stops the web app from being published.
    pub(super) publish_findings: Vec<String>,
    /// Keys in the web app's files that are asked about before it is published.
    pub(super) public_keys: KeysInFiles,
    pub(super) suggested_commit_message: String,
    pub(super) suggested_pr_title: String,
    pub(super) suggested_pr_body: String,
}

pub(super) fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 36 {
            break;
        }
    }
    let clean = out.trim_matches('-').to_owned();
    if clean.len() >= 2 {
        clean
    } else {
        "live-app".into()
    }
}

pub(super) async fn run_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = Command::from(git_command());
    command.arg("-C").arg(dir).args(args);
    finish(command).await
}

/// Run Git for the check before shipping, which happens before anybody asked for anything.
async fn look(dir: &Path, args: &[&str]) -> Result<String, String> {
    finish(crate::project_git::look(dir, args).await).await
}

async fn finish(command: Command) -> Result<String, String> {
    let out = super::ship_run::output(command, GIT_LIMIT).await?;
    let [printed, said] =
        [&out.stdout, &out.stderr].map(|bytes| String::from_utf8_lossy(bytes).trim().to_owned());
    if out.status.success() {
        return Ok(printed);
    }
    // `git commit` says on its output what is wrong, and a Git that was killed says nothing.
    let reason = [said, printed].into_iter().find(|text| !text.is_empty());
    Err(reason.unwrap_or_else(|| format!("git ended with {}", out.status)))
}

pub(super) fn detect_web_root(project: &Path) -> Option<PathBuf> {
    for sub in ["dist", "build", "public", "."] {
        let cand = if sub == "." {
            project.to_path_buf()
        } else {
            project.join(sub)
        };
        if cand.join("index.html").is_file() {
            return Some(cand);
        }
    }
    None
}

/// One line for each file that has a credential, or that could not be checked.
#[derive(Default)]
struct Findings {
    /// In what a commit and a push would send.
    in_git: Vec<String>,
    /// What stops publishing: those in the web app, and those of a commit beside it.
    to_publish: Vec<String>,
    /// Keys in the web app that the person is asked about instead.
    public_keys: KeysInFiles,
}

impl Findings {
    fn failed(what: &str, error: &std::io::Error) -> Self {
        let mut findings = Self::default();
        findings.add(&format!("{what}: not checked ({error})"));
        findings
    }

    fn add(&mut self, line: &str) {
        self.in_git.push(line.to_owned());
        self.to_publish.push(line.to_owned());
    }

    fn all(&self) -> Vec<String> {
        let asked = self.public_keys.values().flatten().map(|file| {
            let file = shown_path(&file.to_string_lossy());
            format!("{file}: a database key meant for everyone, asked about before it is published")
        });
        let found = self.in_git.iter().chain(&self.to_publish).cloned();
        let all: BTreeSet<_> = found.chain(asked).collect();
        all.into_iter().collect()
    }
}

async fn find_secrets(
    project: &Path,
    is_git_repo: bool,
    has_remote: bool,
    changes: GitChanges,
) -> Findings {
    let changed = changes.uncommitted.into_iter();
    let mut files: BTreeSet<_> = changed.chain(changes.unpushed).collect();
    // Without a repository nothing says what would stay here. With one, Git does: a file that it ignores
    // or that the remote has is not sent, and must not stop a push.
    if !is_git_repo {
        match all_files(project) {
            Ok(all) => files.extend(all),
            Err(error) => return Findings::failed("The project's files", &error),
        }
    }
    let mut web = BTreeSet::new();
    if let Some(root) = detect_web_root(project) {
        let below = root.strip_prefix(project).unwrap_or(Path::new(""));
        match web_release(&root) {
            Ok(release) => web.extend(release.files.iter().map(|file| below.join(file))),
            Err(error) => return Findings::failed("The web app's files", &error),
        }
    }
    let origin = has_remote.then_some("origin");
    let beside = files.difference(&web).cloned().collect();
    let in_git = scan(project, files, origin).await;
    let mut to_publish = Vec::new();
    if !in_git.is_empty() {
        to_publish = scan_to_publish(project, beside, origin).await.0;
    }
    // What `origin` has already is no news to it, and still is to whoever opens the web app.
    let (in_web, public_keys) = scan_to_publish(project, web, None).await;
    to_publish.extend(in_web);
    Findings {
        in_git,
        to_publish,
        public_keys,
    }
}

/// What a pull request says when nobody wrote it: the title, how much changed, and the files in the order
/// in which they build on each other.
fn draft_pull_request(
    title: &str,
    files: &[String],
    (ins, del): (u64, u64),
    flagged: usize,
) -> String {
    const NAMED: usize = 15;
    let mut grouped = std::collections::BTreeMap::<_, Vec<&str>>::new();
    for file in files {
        let (order, part, _) = classify_chapter(file);
        grouped.entry((order, part)).or_default().push(file);
    }
    let mut text = format!(
        "{title}\n\n{} changed, {} added and {del} removed.",
        counted(files.len(), "file"),
        counted(usize::try_from(ins).unwrap_or(usize::MAX), "line"),
    );
    if flagged == 0 {
        text.push_str(" Recodeing looked for keys and passwords in them and found none.");
    }
    text.push('\n');
    for ((_, part), files) in grouped {
        text.push_str(&format!("\n### {part}\n\n"));
        for file in files.iter().take(NAMED) {
            text.push_str(&format!("- `{file}`\n"));
        }
        if files.len() > NAMED {
            text.push_str(&format!("- and {} more\n", files.len() - NAMED));
        }
    }
    text
}

pub(super) async fn compute_preflight(project: &Path) -> PreflightReport {
    let project_name = project
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "app".into());
    let suggested_slug = slugify(&project_name);
    let is_web_app = detect_web_root(project).is_some();
    let is_git_repo = project.join(".git").exists();

    let mut branch = "main".to_owned();
    let mut has_remote = false;
    let mut changes = GitChanges::default();
    let mut git_failed = None;
    let mut insertions = 0u64;
    let mut deletions = 0u64;

    if is_git_repo {
        // It may have no commit yet. Without a branch it is called `HEAD`, as Git does.
        let head = look(project, &["symbolic-ref", "-q", "HEAD"]).await;
        let head = head.unwrap_or_default();
        branch = head
            .strip_prefix("refs/heads/")
            .unwrap_or("HEAD")
            .to_owned();
        if let Ok(rem) = look(project, &["remote"]).await {
            has_remote = !rem.trim().is_empty();
        }
        match git_changes(project, has_remote).await {
            Ok(found) => changes = found,
            Err(error) => git_failed = Some(format!("The changed files: not checked ({error})")),
        }
        if let Ok(numstat) = look(project, &["diff", "--numstat", "HEAD"]).await {
            for line in numstat.lines() {
                let mut parts = line.split_whitespace();
                if let (Some(a), Some(d)) = (parts.next(), parts.next()) {
                    insertions = insertions.saturating_add(a.parse::<u64>().unwrap_or(0));
                    deletions = deletions.saturating_add(d.parse::<u64>().unwrap_or(0));
                }
            }
        }
    }

    let gh_available = Command::from(command_with_git("gh"))
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success());

    let changed_files: Vec<_> = changes
        .uncommitted
        .iter()
        .map(|file| file.to_string_lossy().into_owned())
        .collect();
    let mut findings = find_secrets(project, is_git_repo, has_remote, changes).await;
    if let Some(failed) = git_failed {
        findings.add(&failed);
    }
    let secret_findings = findings.all();
    let secret_scan_clean = secret_findings.is_empty();

    let suggested_commit_message = if changed_files.is_empty() {
        format!("Update {project_name}")
    } else if changed_files.len() <= 3 {
        format!("Update {}", changed_files.join(", "))
    } else {
        format!("Update {} files", changed_files.len())
    };
    let suggested_pr_title = suggested_commit_message.clone();
    let suggested_pr_body = draft_pull_request(
        &suggested_pr_title,
        &changed_files,
        (insertions, deletions),
        findings.in_git.len(),
    );

    PreflightReport {
        project_name,
        suggested_slug,
        is_web_app,
        is_git_repo,
        branch,
        has_remote,
        gh_available,
        changed_files,
        insertions,
        deletions,
        secret_scan_clean,
        secret_findings,
        git_findings: findings.in_git,
        publish_findings: findings.to_publish,
        public_keys: findings.public_keys,
        suggested_commit_message,
        suggested_pr_title,
        suggested_pr_body,
    }
}

#[cfg(test)]
mod tests {
    use super::draft_pull_request;

    #[test]
    fn a_pull_request_names_its_files_in_the_order_of_reading() {
        let files = [
            "tests/price.rs",
            "src/price.rs",
            "ui/price.css",
            "Cargo.toml",
        ]
        .map(String::from);
        let text = draft_pull_request("Round prices down", &files, (40, 3), 0);
        assert_eq!(
            text,
            "Round prices down\n\n4 files changed, 40 lines added and 3 removed. Recodeing looked for keys and passwords in them \
             and found none.\n\n### Data and settings\n\n- `Cargo.toml`\n\n### The main code\n\n- `src/price.rs`\n\n\
             ### What people see\n\n- `ui/price.css`\n\n### Tests and documents\n\n- `tests/price.rs`\n"
        );
    }

    #[test]
    fn a_pull_request_does_not_hide_that_it_leaves_files_out_or_that_a_key_was_found() {
        let files: Vec<String> = (0..17).map(|n| format!("src/part_{n}.rs")).collect();
        let text = draft_pull_request("Split it", &files, (1, 0), 2);
        assert!(text.contains("- and 2 more\n"), "{text}");
        assert!(!text.contains("found none"), "{text}");
    }
}
