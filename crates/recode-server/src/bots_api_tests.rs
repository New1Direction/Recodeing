//! HTTP tests for the bots API: flag off, auth, the conversation cursor, Needs you, memory,
//! schedules, triggers and the signed webhook. No controller runs here.

use super::BotsRuntime;
use crate::tests::{spawn_test_server, test_state};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::process::Command;
use std::sync::Arc;

struct Api {
    base: String,
    token: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
    project: std::path::PathBuf,
}

impl Api {
    async fn start(enabled: bool) -> Self {
        Self::start_in("demo", enabled).await
    }

    async fn start_in(mode: &str, enabled: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&project)
            .status()
            .unwrap();
        let mut state =
            Arc::try_unwrap(test_state(mode, None)).unwrap_or_else(|_| panic!("unique"));
        state.config.project = project.clone();
        state.project_dir = std::sync::RwLock::new(project.clone());
        if enabled {
            state.bots =
                Some(BotsRuntime::at(dir.path().join("bots"), "/bin/false".into()).unwrap());
        }
        let (base, token, server) = spawn_test_server(state).await;
        Self {
            base,
            token,
            client: reqwest::Client::new(),
            server,
            _dir: dir,
            project,
        }
    }

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        let res = self
            .client
            .get(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap();
        let status = res.status();
        (status, res.json().await.unwrap_or(Value::Null))
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let res = self
            .client
            .post(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .header("Origin", &self.base)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = res.status();
        (status, res.json().await.unwrap_or(Value::Null))
    }
}

#[tokio::test]
async fn bots_answer_404_when_the_flag_is_off() {
    let api = Api::start(false).await;
    let (status, body) = api.get("/api/bots/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], false);
    assert_eq!(body["reason"], "no_project");
    let (status, body) = api.get("/api/bots").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "bots_off");
    api.server.abort();
}

#[tokio::test]
async fn bots_turned_off_in_a_live_session_say_so_and_not_no_project() {
    let api = Api::start_in("live", false).await;
    let (status, body) = api.get("/api/bots/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], false);
    assert_eq!(body["reason"], "turned_off");
    api.server.abort();
}

#[tokio::test]
async fn writes_need_the_token_and_the_origin() {
    let api = Api::start(true).await;
    let no_origin = api
        .client
        .post(format!("{}/api/bots", api.base))
        .bearer_auth(&api.token)
        .json(&json!({"name": "x", "responsibility": "y"}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_origin.status(), StatusCode::FORBIDDEN);
    let no_token = api
        .client
        .get(format!("{}/api/bots", api.base))
        .send()
        .await
        .unwrap();
    assert_eq!(no_token.status(), StatusCode::FORBIDDEN);
    api.server.abort();
}

#[tokio::test]
async fn create_talk_remember_and_schedule() {
    let api = Api::start(true).await;
    let (status, bot) = api
        .post(
            "/api/bots",
            json!({"name": "Keeper", "responsibility": "Keep it healthy", "repos": ["acme/app"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{bot}");
    let id = bot["id"].as_str().unwrap().to_owned();
    assert_eq!(bot["project_path"], api.project.display().to_string());

    let (_, first) = api.get(&format!("/api/bots/{id}/events")).await;
    let cursor = first["cursor"].as_i64().unwrap();
    let (status, _) = api
        .post(
            &format!("/api/bots/{id}/events"),
            json!({"text": "Hello bot"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, next) = api
        .get(&format!("/api/bots/{id}/events?after={cursor}"))
        .await;
    let events = next["events"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "user_message");
    assert_eq!(next["queued_for_bot"], true);
    let (status, _) = api
        .post(&format!("/api/bots/{id}/events"), json!({"text": "   "}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (_, list) = api.get("/api/bots").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (_, inbox) = api.get("/api/bots/inbox").await;
    assert_eq!(inbox["needs_you"], 0);

    let (status, entry) = api
        .post(
            &format!("/api/bots/{id}/memory"),
            json!({"kind": "preference", "text": "Small patches"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{entry}");
    assert_eq!(entry["status"], "user_instruction");
    let mem = entry["id"].as_str().unwrap();
    // The note's source reopens as the message it was saved from.
    let (status, evidence) = api
        .get(&format!("/api/bots/{id}/memory/{mem}/sources"))
        .await;
    assert_eq!(status, StatusCode::OK, "{evidence}");
    assert_eq!(evidence["sources"][0]["kind"], "event");
    assert_eq!(
        evidence["sources"][0]["event"]["text"],
        "Remember: Small patches"
    );
    let (_, after) = api
        .post(
            &format!("/api/bots/{id}/memory/{mem}"),
            json!({"op": "correct", "text": "Very small patches"}),
        )
        .await;
    let entries = after["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|e| e["superseded_by"].is_string()));
    let (_, export) = api.get(&format!("/api/bots/{id}/memory/export")).await;
    assert_eq!(export["format"], "recode-bot-memory@v1");

    let (status, sched) = api
        .post(&format!("/api/bots/{id}/schedules"), json!({"label": "Morning", "spec": "weekdays 09:00", "timezone": "America/Denver", "prompt": "Check CI"}))
        .await;
    assert_eq!(status, StatusCode::OK, "{sched}");
    let (status, bad) = api
        .post(
            &format!("/api/bots/{id}/schedules"),
            json!({"label": "x", "spec": "hourly", "timezone": "UTC", "prompt": "p"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    let sid = sched["id"].as_str().unwrap();
    let (status, _) = api
        .post(
            &format!("/api/bots/{id}/schedules/{sid}"),
            json!({"op": "pause"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, auto) = api.get(&format!("/api/bots/{id}/automation")).await;
    assert_eq!(auto["schedules"][0]["paused"], true);

    let (status, _) = api
        .post(&format!("/api/bots/{id}"), json!({"state": "paused"}))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, got) = api.get(&format!("/api/bots/{id}")).await;
    assert_eq!(got["state"], "paused");
    api.server.abort();
}

#[tokio::test]
async fn webhook_needs_a_valid_signature_and_dedupes() {
    let api = Api::start(true).await;
    let (_, bot) = api
        .post(
            "/api/bots",
            json!({"name": "Hooked", "responsibility": "React to issues"}),
        )
        .await;
    let id = bot["id"].as_str().unwrap();
    // The secret is named by an environment variable. HOME is always set in tests.
    let (status, trigger) = api
        .post(
            &format!("/api/bots/{id}/triggers"),
            json!({"kind": "github_webhook", "secret_env": "HOME"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{trigger}");
    let tid = trigger["id"].as_str().unwrap();
    let body = json!({"action": "opened", "issue": {"number": 1, "title": "Bug", "body": "broken"}, "repository": {"full_name": "acme/app"}, "sender": {"type": "User"}}).to_string();
    let secret = std::env::var("HOME").unwrap();
    let key = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, secret.as_bytes());
    let good = format!(
        "sha256={}",
        hex::encode(aws_lc_rs::hmac::sign(&key, body.as_bytes()).as_ref())
    );
    let send = |sig: String| {
        api.client
            .post(format!("{}/api/bots/webhook/{tid}", api.base))
            .header("X-Hub-Signature-256", sig)
            .header("X-GitHub-Delivery", "abc-1")
            .header("X-GitHub-Event", "issues")
            .body(body.clone())
            .send()
    };
    let wrong = send("sha256=00".into()).await.unwrap();
    assert_eq!(wrong.status(), StatusCode::FORBIDDEN);
    let ok: Value = send(good.clone()).await.unwrap().json().await.unwrap();
    assert_eq!(ok["delivery"], "accepted");
    let dup: Value = send(good).await.unwrap().json().await.unwrap();
    assert_eq!(dup["delivery"], "duplicate");
    api.server.abort();
}

#[test]
fn bots_default_on_for_live_sessions_and_off_for_demo_or_explicit_opt_out() {
    assert!(super::enabled_for(None, true));
    assert!(!super::enabled_for(None, false));
    assert!(!super::enabled_for(Some("0"), true));
    assert!(!super::enabled_for(Some("off"), true));
    assert!(!super::enabled_for(Some("false"), true));
    assert!(super::enabled_for(Some("1"), false));
    assert!(super::enabled_for(Some("on"), false));
}
