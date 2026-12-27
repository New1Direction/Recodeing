//! Adding a cloud project by its address. Git finds the repository in a folder here, not on GitHub.
#![cfg(all(unix, feature = "labs"))]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::Dashboard;
use serde_json::json;
use std::path::Path;
use std::process::Command;

const ADDRESS: &str = "https://me:not-a-real-token@github.com/owner/name";

fn git(folder: &Path, arguments: &[&str]) {
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    let done = Command::new("git")
        .args(who)
        .args(["-c", "commit.gpgsign=false"])
        .args(arguments)
        .current_dir(folder)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{arguments:?}: {said}");
}

#[tokio::test]
async fn a_project_is_added_by_its_address_and_the_login_in_it_is_not_kept() {
    let dash = Dashboard::with(|top, command| {
        let source = top.join("source/owner/name.git");
        std::fs::create_dir_all(&source).unwrap();
        git(&source, &["init", "-q"]);
        git(&source, &["commit", "-q", "--allow-empty", "-m", "first"]);
        let here = format!(
            "[url \"file://{}/\"]\n\tinsteadOf = https://me:not-a-real-token@github.com/\n",
            top.join("source").display()
        );
        std::fs::write(top.join(".gitconfig"), here).unwrap();
        command.env("RECODE_PROJECTS_DIR", top.join("projects"));
    })
    .await;
    let (status, said) = dash.call("labs", json!({"enabled": true})).await;
    assert_eq!(status, 200, "{said}");

    let asked = json!({"repo": ADDRESS, "switch_active": false});
    let (status, said) = dash.call("bots/cloud/projects", asked).await;
    assert_eq!(status, 200, "{said}");
    assert_eq!(said["bot"]["repos"], json!(["owner/name"]));
    let listed = dash.get("bots/cloud/projects").await;
    assert_eq!(listed["projects"][0]["repos"], json!(["owner/name"]));
    for answer in [said, listed] {
        assert!(!answer.to_string().contains("not-a-real-token"), "{answer}");
    }
}
