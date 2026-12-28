//! The finish line of a Walk Away run does not push a credential.

use recode_server::walkaway::FinishLineRequest;
use recode_server::walkaway::git::execute_finish_line;
use std::fs;
use std::path::Path;
use std::process::Command;

const BRANCH: &str = "recode/add-page";

fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(folder)
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?}: {error}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Commit what is in `work` and push it. What `gh` then says does not matter here.
fn finish(work: &Path) -> String {
    finish_with(work, "It is there.")
}

/// [`finish`], with this text of the pull request.
fn finish_with(work: &Path, text: &str) -> String {
    let request = FinishLineRequest::default();
    let [message, title, body] = ["Add the page", "Add the page", text].map(String::from);
    let result = execute_finish_line(work, work, BRANCH, None, message, title, body, &request);
    result.err().unwrap_or_default()
}

#[test]
fn a_run_that_wrote_a_key_is_committed_and_not_pushed() {
    let top = tempfile::tempdir().unwrap();
    let (work, bare) = (top.path().join("work"), top.path().join("origin.git"));
    git(top.path(), &["init", "-q", "-b", BRANCH, "work"]);
    git(top.path(), &["init", "-q", "--bare", "origin.git"]);
    git(&work, &["config", "commit.gpgsign", "false"]);
    let address = bare.to_str().unwrap();
    git(&work, &["remote", "add", "origin", address]);
    let there = || {
        git(
            &bare,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        )
    };
    let here = || git(&work, &["rev-parse", "HEAD"]);

    fs::write(work.join("page.html"), "<h1>Page</h1>\n").unwrap();
    finish(&work);
    let clean = format!("refs/heads/{BRANCH} {}", here());
    assert_eq!(there(), clean);

    let follows = git(&work, &["rev-parse", "--abbrev-ref", "@{upstream}"]);
    assert_eq!(follows, format!("origin/{BRANCH}"));

    let key = format!("sk-ant-api03-{}", "A".repeat(48));
    let (before, change) = (here(), "<h1>The page</h1>\n");
    fs::write(work.join("page.html"), change).unwrap();
    let error = finish_with(&work, &format!("It uses {key}."));
    assert!(error.contains("the text of the pull request"), "{error}");
    assert!(!error.contains(&key), "{error}");
    assert_eq!((there(), here()), (clean.clone(), before));

    fs::write(work.join("config.js"), format!("const k = '{key}';\n")).unwrap();
    let error = finish(&work);
    assert!(error.starts_with("committed locally"), "{error}");
    assert!(error.contains("nothing was pushed"), "{error}");
    assert!(error.contains("config.js"), "{error}");
    assert!(!error.contains(&key), "{error}");
    assert_eq!(git(&work, &["status", "--porcelain"]), "");
    assert_eq!(there(), clean);
}
