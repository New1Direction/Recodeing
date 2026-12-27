//! A rewind to a checkpoint, the undo and redo of a turn, and the turns of other programs: one at a time.

use super::Project;
use recode_ext::turn_undo::TurnUndoGuard;
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::time::Duration;

/// Long enough for something that must not happen to show.
const A_MOMENT: Duration = Duration::from_millis(700);

impl Project {
    /// A turn of another `recode` in this project. It is at work until this is dropped.
    fn turn_elsewhere(&self) -> TurnUndoGuard {
        TurnUndoGuard::capture(&self.root(), &self.dir.path().join("data/undo"), "a turn")
    }

    /// `apply` or `redo`, as the work receipt asks for it.
    fn undo_request(&self, route: &str) -> reqwest::RequestBuilder {
        reqwest::Client::new()
            .post(format!("{}/api/undo/{route}", self.base))
            .header("Origin", &self.base)
            .bearer_auth(&self.token)
            .json(&json!({}))
    }

    async fn undo_turn(&self, route: &str) -> (StatusCode, Value) {
        let reply = self.undo_request(route).send().await.unwrap();
        (reply.status(), reply.json().await.unwrap())
    }
}

#[tokio::test]
async fn an_undo_waits_for_a_rewind_that_is_under_way() {
    let project = Project::open().await;
    let saved = project.checkpoint("good").await;
    let turn = project.turn_elsewhere();
    project.write("a.txt", "the turn's\n");
    drop(turn);
    let (rewind, held) = project.held_rewind(&saved).await;

    let request = project.undo_request("apply");
    let undo = tokio::spawn(async move { request.send().await.unwrap().status() });
    tokio::time::sleep(A_MOMENT).await;
    assert!(!undo.is_finished(), "one at a time");
    assert_eq!(project.read("a.txt").unwrap(), "the turn's\n");
    drop(held);
    let (status, body) = rewind.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    undo.await.unwrap();
    // Both go to the same text, whatever the undo makes of a file that is there already.
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
}

#[tokio::test]
async fn a_rewind_is_refused_while_another_program_is_at_work_in_the_project() {
    let project = Project::open().await;
    let saved = project.checkpoint("good").await;
    let turn = project.turn_elsewhere();
    project.write("a.txt", "being written\n");
    let body = json!({ "checkpoint_id": saved });
    let (status, answer) = project.post("rewind", body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["error"], "turn_running");
    assert_eq!(project.read("a.txt").unwrap(), "being written\n");
    let left = project.view().await["checkpoints"].clone();
    assert_eq!(left.as_array().unwrap().len(), 1, "no copy stays: {left}");
    drop(turn);
    project.rewind(&saved).await;
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
}

#[tokio::test]
async fn undo_and_redo_wait_until_every_agent_is_done() {
    let project = Project::open().await;
    let turn = project.turn_elsewhere();
    project.write("a.txt", "the turn's\n");
    drop(turn);

    let elsewhere = project.turn_elsewhere();
    let (status, body) = project.undo_turn("apply").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(project.read("a.txt").unwrap(), "the turn's\n");
    drop(elsewhere);

    let (status, body) = project.undo_turn("apply").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
    let elsewhere = project.turn_elsewhere();
    let (status, body) = project.undo_turn("redo").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
    drop(elsewhere);
}

/// The chat of this dashboard, which says itself that it is at work.
#[tokio::test]
async fn undo_and_redo_are_refused_while_the_chat_here_is_at_work() {
    let project = Project::open_in("live", true).await;
    let turn = project.turn_elsewhere();
    project.write("a.txt", "the turn's\n");
    drop(turn);
    for route in ["apply", "redo"] {
        let (status, body) = project.undo_turn(route).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"], "turn_running");
    }
    assert_eq!(project.read("a.txt").unwrap(), "the turn's\n");
}
