//! Agents side by side in a folder without a repository: each has a copy of its own, and what it did comes back.

use crate::Place;
#[cfg(feature = "labs")]
use crate::changes::fill;
use crate::changes::{file, in_folder, lines, names, notes, swap, turn};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Said when an `.env` is in the folder.
const NOT_IN_IT: &str = "Not in the copy: 1 file with a name for keys or passwords.";

fn path_in(value: &Value, name: &str) -> PathBuf {
    PathBuf::from(
        value[name]
            .as_str()
            .unwrap_or_else(|| panic!("no {name} in {value}")),
    )
}

/// A thread that has ended. The agent of a demo changes nothing.
async fn ended_thread(place: &Place, request: Value) -> Value {
    let started = place.post("/api/threads", request).await;
    let id = started["thread"]["id"].clone();
    for _ in 0..200 {
        let list = place.get("/api/threads").await;
        let threads = list["threads"].as_array().unwrap();
        let thread = threads.iter().find(|thread| thread["id"] == id).unwrap();
        if thread["status"] != "running" {
            return thread.clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the thread did not end");
}

/// What an agent does in its copy, and the person in the folder meanwhile.
fn both_work(copy: &Path, folder: &Path) {
    assert_eq!(
        in_folder(copy),
        [".git", "list.txt", "old.txt"],
        "what a program made is not copied"
    );
    swap(&copy.join("list.txt"), "line 2\n", "LINE TWO\n");
    fs::write(copy.join("new.txt"), "new\n").unwrap();
    fs::remove_file(copy.join("old.txt")).unwrap();
    swap(&folder.join("list.txt"), "line 30\n", "MINE\n");
}

/// The work of both is in the folder, and the panel shows that of the agent.
async fn both_are_there(place: &Place, folder: &Path) {
    let list = fs::read_to_string(folder.join("list.txt")).unwrap();
    assert!(
        list.contains("LINE TWO\n") && list.contains("MINE\n"),
        "{list}"
    );
    let changes = place.get("/api/changes").await;
    assert_eq!(names(&changes), ["list.txt", "new.txt", "old.txt"]);
    let diff = lines(file(&changes, "list.txt"));
    assert!(
        diff.contains("+LINE TWO") && !diff.contains("+MINE"),
        "{diff}"
    );
    assert!(
        !in_folder(folder).contains(&".git".to_owned()),
        "no repository in the folder"
    );
}

#[tokio::test]
#[ignore = "folders without Git are not copied for now (recode_tools::folder_copies)"]
async fn what_an_agent_committed_in_its_copy_is_part_of_its_work() {
    let (place, folder) = notes().await;
    let asked = json!({ "prompt": "Change things", "isolated_worktree": true });
    let thread = ended_thread(&place, asked).await;
    let copy = path_in(&thread, "worktree_path");
    both_work(&copy, &folder);
    for args in [&["add", "list.txt"][..], &["commit", "-q", "-m", "one"]] {
        let git = std::process::Command::new("git")
            .args(["-c", "user.name=A", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(&copy)
            .status();
        assert!(git.unwrap().success(), "{args:?}");
    }
    let id = thread["id"].as_str().unwrap();
    let all = place.get(&format!("/api/changes?worktree_id={id}")).await;
    assert_eq!(names(&all), ["list.txt", "new.txt", "old.txt"]);
    let numbers = |name| (&file(&all, name)["added"], &file(&all, name)["removed"]);
    assert_eq!(numbers("list.txt"), (&json!(1), &json!(1)));
    assert_eq!(numbers("new.txt"), (&json!(1), &json!(0)));
    assert!(
        lines(file(&all, "list.txt")).contains("+LINE TWO\n"),
        "{all}"
    );
    assert_eq!(file(&all, "old.txt")["status"], "D");
}

#[tokio::test]
#[ignore = "folders without Git are not copied for now (recode_tools::folder_copies)"]
async fn a_background_agent_works_in_its_own_copy_and_its_result_comes_back() {
    let (place, folder) = notes().await;
    fs::write(folder.join(".env"), "KEY=1\n").unwrap();
    let thread = ended_thread(
        &place,
        json!({ "prompt": "Change things", "isolated_worktree": true }),
    )
    .await;
    assert_eq!(thread["isolated_worktree"], true, "{thread}");
    assert_eq!(thread["copy_note"], NOT_IN_IT, "{thread}");
    let copy = path_in(&thread, "worktree_path");
    assert_ne!(copy, folder);
    both_work(&copy, &folder);
    let id = thread["id"].as_str().unwrap();

    let seen = place.get(&format!("/api/threads/{id}/diff")).await;
    assert!(
        seen["diff"].as_str().unwrap().contains("+LINE TWO"),
        "{seen}"
    );
    let list = place.get("/api/threads").await;
    assert_eq!(list["threads"][0]["in_folder"], true, "{list}");
    let pull_request = format!("/api/threads/{id}/pr");
    let (status, refused) = place.try_post(&pull_request, json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["code"], "no_pull_request", "{refused}");
    let merged = place
        .post(&format!("/api/threads/{id}/merge"), json!({}))
        .await;

    assert_eq!(merged["into"], "notes", "{merged}");
    both_are_there(&place, &folder).await;
    assert!(!copy.exists(), "the copy is gone");
    let shown = file(&place.get("/api/changes").await, "list.txt")["shown"].clone();
    let back = json!({ "path": "list.txt", "shown": shown });
    place.post("/api/changes/revert-file", back).await;
    let list = fs::read_to_string(folder.join("list.txt")).unwrap();
    assert!(
        list.contains("line 2\n") && list.contains("MINE\n"),
        "{list}"
    );
}

#[tokio::test]
#[ignore = "folders without Git are not copied for now (recode_tools::folder_copies)"]
async fn a_result_that_does_not_fit_leaves_the_folder_as_it_is() {
    let (place, folder) = notes().await;
    let thread = ended_thread(
        &place,
        json!({ "prompt": "Change things", "isolated_worktree": true }),
    )
    .await;
    let copy = path_in(&thread, "worktree_path");
    swap(&copy.join("list.txt"), "line 2\n", "LINE TWO\n");
    swap(&folder.join("list.txt"), "line 2\n", "MINE\n");
    let before = fs::read_to_string(folder.join("list.txt")).unwrap();

    let id = thread["id"].as_str().unwrap();
    let (status, refused) = place
        .try_post(&format!("/api/threads/{id}/merge"), json!({}))
        .await;

    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(fs::read_to_string(folder.join("list.txt")).unwrap(), before);
    assert!(copy.join("list.txt").exists(), "the work is still there");
    assert_eq!(names(&place.get("/api/changes").await), [""; 0]);
}

#[tokio::test]
#[ignore = "folders without Git are not copied for now (recode_tools::folder_copies)"]
async fn the_workers_of_a_swarm_have_a_copy_each() {
    let (place, folder) = notes().await;
    let made = place
        .post("/api/swarms", json!({ "goal": "Change things" }))
        .await;
    let id = made["swarm"]["id"].as_str().unwrap().to_owned();
    let add =
        json!({ "action": "add", "name": "page", "brief": "Build", "workspace": "share", "n": 2 });
    let added = place.post(&format!("/api/swarms/{id}/action"), add).await;
    let members = added["swarm"]["members"].as_array().unwrap();
    let copies: Vec<PathBuf> = members
        .iter()
        .filter(|member| member["name"] != "coordinator")
        .map(|member| path_in(member, "worktree_path"))
        .collect();
    assert_eq!(copies.len(), 2);
    assert_ne!(copies[0], copies[1]);
    both_work(&copies[0], &folder);

    let merge = format!("/api/swarms/{id}/members/page-1/merge");
    let merged = place.post(&merge, json!({})).await;

    assert_eq!(merged["ok"], true, "{merged}");
    both_are_there(&place, &folder).await;
}

#[tokio::test]
#[ignore = "folders without Git are not copied for now (recode_tools::folder_copies)"]
async fn a_bake_off_makes_no_repository_in_the_folder() {
    let (place, folder) = notes().await;
    fs::write(folder.join(".env"), "KEY=1\n").unwrap();
    let started = place
        .post("/api/bakeoff", json!({ "prompt": "Change things" }))
        .await;
    let bakeoff = &started["bakeoff"];
    assert_eq!(bakeoff["note"], NOT_IN_IT, "{started}");
    let copy = path_in(&bakeoff["variant_a"], "worktree_dir");
    both_work(&copy, &folder);
    // The winner changed another line of the same file, which a bake-off asks about.
    let id = bakeoff["id"].as_str().unwrap();
    let apply = format!("/api/bakeoff/{id}/apply");
    swap(&folder.join("list.txt"), "MINE\n", "line 30\n");
    let applied = place.post(&apply, json!({ "winner": "a" })).await;

    assert_eq!(applied["applied"], true, "{applied}");
    let changes = place.get("/api/changes").await;
    assert_eq!(names(&changes), ["list.txt", "new.txt", "old.txt"]);
    assert!(!in_folder(&folder).contains(&".git".to_owned()));

    // The checkpoint from before needs nothing of what the variants were made from.
    fs::remove_dir_all(place.data.join("copies")).unwrap();
    let before = json!({ "checkpoint_id": applied["safety_checkpoint"] });
    let went = place.post("/api/changes/rewind", before).await;
    assert_eq!(went["rewind"]["restored"], 2, "{went}");
    let list = fs::read_to_string(folder.join("list.txt")).unwrap();
    assert!(list.contains("line 2\n"), "{list}");
    assert_eq!(fs::read_to_string(folder.join("old.txt")).unwrap(), "old\n");
}

/// Walk Away is behind the labs switch.
#[cfg(feature = "labs")]
#[tokio::test]
#[ignore = "folders without Git are not copied for now (recode_tools::folder_copies)"]
async fn a_run_that_you_walked_away_from_comes_into_the_folder() {
    let place = Place::open_with("notes", true).await;
    let folder = place.home.join("notes");
    fill(&folder);
    fs::write(folder.join(".env"), "KEY=1\n").unwrap();
    let fixture = json!({ "scenario": "quick_edit", "total_steps": 1, "step_delay_ms": 1 });
    let launch = json!({
        "prompt": "Change things", "provider": "fixture", "model": "fixture-http",
        "egress_profile": "offline", "spend_cap_micro_usd": 100_000, "fixture": fixture,
    });
    let (status, launched) = place.try_post("/api/walkaway/launch", launch).await;
    assert_eq!(status, StatusCode::CREATED, "{launched}");
    assert_eq!(launched["note"], NOT_IN_IT, "{launched}");
    let id = launched["runs"][0]["id"].as_str().unwrap();
    let route = format!("/api/walkaway/runs/{id}");
    let mut run = Value::Null;
    for _ in 0..200 {
        run = place.get(&route).await["run"].take();
        if run["state"] == "COMPLETED" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(run["state"], "COMPLETED", "{run}");
    assert_eq!(run["in_folder"], true, "the page offers no push: {run}");
    let copy = path_in(&run, "worktree_path");
    assert_ne!(copy, folder);
    swap(&copy.join("list.txt"), "line 2\n", "LINE TWO\n");
    swap(&folder.join("list.txt"), "line 30\n", "MINE\n");

    let finished = place.post(&format!("{route}/finish"), json!({})).await;

    assert_eq!(finished["pushed"], false, "{finished}");
    assert_eq!(
        finished["status_message"],
        "The changes are in your folder now."
    );
    let list = fs::read_to_string(folder.join("list.txt")).unwrap();
    assert!(
        list.contains("LINE TWO\n") && list.contains("MINE\n"),
        "{list}"
    );
    let changes = place.get("/api/changes").await;
    assert!(names(&changes).contains(&"list.txt"), "{changes}");
    assert!(!in_folder(&folder).contains(&".git".to_owned()));
}

/// What a copy's result could do to the files of such a folder is not settled yet, so nobody gets a copy.
#[tokio::test]
async fn agents_side_by_side_are_refused_and_one_works_in_the_folder_itself() {
    let (place, folder) = notes().await;
    let before = in_folder(&folder);
    let asked = json!({ "prompt": "Change things" });
    let made = json!({ "goal": "Change things" });
    let made = place.post("/api/swarms", made).await;
    let swarm = made["swarm"]["id"].as_str().unwrap();
    let action = format!("/api/swarms/{swarm}/action");
    let add =
        json!({ "action": "add", "name": "page", "brief": "Build", "workspace": "share", "n": 2 });
    let own_copy = json!({ "prompt": "Change things", "isolated_worktree": true });
    for (route, body) in [
        ("/api/threads", own_copy),
        ("/api/bakeoff", asked),
        (&action, add),
    ] {
        let (status, refused) = place.try_post(route, body).await;
        assert!(!status.is_success(), "{route}: {refused}");
        is_refused_for_now(&refused);
    }
    assert_eq!(in_folder(&folder), before, "nothing is left there");
    assert!(!place.data.join("copies").exists());

    let in_it = json!({ "prompt": "Change things", "isolated_worktree": false });
    let started = ended_thread(&place, in_it).await;
    assert_eq!(path_in(&started, "worktree_path"), folder);
    assert_eq!(started["isolated_worktree"], false);
}

/// It says why, and what works instead.
fn is_refused_for_now(refused: &Value) {
    let said = refused.to_string();
    assert!(
        said.contains("only in a project with Git for now"),
        "{said}"
    );
    assert!(
        said.to_lowercase().contains("one agent at a time"),
        "{said}"
    );
}

#[cfg(feature = "labs")]
#[tokio::test]
async fn nobody_walks_away_from_a_folder_without_git() {
    let place = Place::open_with("notes", true).await;
    let folder = place.home.join("notes");
    fill(&folder);
    let before = in_folder(&folder);
    let launch = json!({
        "prompt": "Change things", "provider": "fixture", "model": "fixture-http",
        "egress_profile": "offline", "spend_cap_micro_usd": 100_000,
    });
    let (status, refused) = place.try_post("/api/walkaway/launch", launch).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    is_refused_for_now(&refused);
    assert_eq!(in_folder(&folder), before, "nothing is left there");
}

#[tokio::test]
async fn a_folder_that_cannot_be_copied_takes_one_agent_at_a_time() {
    let place = Place::open("").await;
    let isolated = json!({ "prompt": "Change things", "isolated_worktree": true });
    let (status, refused) = place.try_post("/api/threads", isolated).await;
    assert!(status.is_client_error(), "{refused}");
    let said = refused["error"].as_str().unwrap();
    assert!(
        said.contains("home folder") && said.contains("one agent at a time"),
        "{said}"
    );
    assert!(!said.to_lowercase().contains("git"), "{said}");

    let (_, refused) = place
        .try_post("/api/bakeoff", json!({ "prompt": "Change things" }))
        .await;
    let said = refused["message"].as_str().unwrap();
    assert!(
        said.contains("home folder") && !said.to_lowercase().contains("git"),
        "{said}"
    );
    assert!(!place.home.join(".git").exists());

    let in_it = json!({ "prompt": "Change things", "isolated_worktree": false });
    let started = place.post("/api/threads", in_it).await;
    assert_eq!(path_in(&started["thread"], "worktree_path"), place.home);
}

#[tokio::test]
async fn nothing_asks_for_a_repository() {
    let (place, folder) = notes().await;
    let request = json!({ "prompt": "Change things", "isolated_worktree": false });
    ended_thread(&place, request).await;
    turn(&place, &folder, || {
        swap(&folder.join("list.txt"), "line 2\n", "LINE TWO\n");
    });
    no_answer_asks_for_a_repository(&place).await;
}

#[tokio::test]
#[ignore = "folders without Git are not copied for now (recode_tools::folder_copies)"]
async fn nothing_asks_for_a_repository_when_one_is_kept_for_the_folder() {
    let (place, folder) = notes().await;
    let request = json!({ "prompt": "Change things", "isolated_worktree": true });
    let thread = ended_thread(&place, request).await;
    swap(
        &path_in(&thread, "worktree_path").join("list.txt"),
        "line 2\n",
        "LINE TWO\n",
    );
    let id = thread["id"].as_str().unwrap();
    place
        .post(&format!("/api/threads/{id}/merge"), json!({}))
        .await;
    assert_eq!(
        in_folder(&folder),
        ["list.txt", "node_modules", "old.txt"],
        "nothing is left over"
    );
    no_answer_asks_for_a_repository(&place).await;
}

/// An agent changed `list.txt`. The harness looks through every answer.
async fn no_answer_asks_for_a_repository(place: &Place) {
    for route in [
        "/api/bakeoff",
        "/api/changes",
        "/api/changes/pr-status",
        "/api/changes/tour/ranges",
        "/api/cli/status",
        "/api/context/suggest?q=list",
        "/api/files",
        "/api/graph",
        "/api/librarian/repos",
        "/api/sandbox",
        "/api/ship/preflight",
        "/api/threads",
        "/api/toolbox",
        "/api/workspaces",
    ] {
        place.ask(route).await;
    }
    let tour = json!({ "range": "working" });
    let (status, tour) = place.try_post("/api/changes/tour", tour).await;
    assert_eq!(status, StatusCode::OK, "{tour}");
    assert_eq!(tour["steps"][0]["path"], "list.txt", "{tour}");
    for route in ["commit", "push", "review"] {
        let body = json!({ "message": "Mine" });
        place.try_post(&format!("/api/changes/{route}"), body).await;
    }
}
