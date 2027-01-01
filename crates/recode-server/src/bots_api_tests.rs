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

#[tokio::test]
async fn pull_request_linear_and_slack_triggers_store_names_never_secrets() {
    let api = Api::start(true).await;
    let (_, lone) = api
        .post(
            "/api/bots",
            json!({"name": "Lone", "responsibility": "No repository"}),
        )
        .await;
    let lone = lone["id"].as_str().unwrap();
    let (status, refused) = api
        .post(
            &format!("/api/bots/{lone}/triggers"),
            json!({"kind": "github_pr_followup"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");

    let (_, bot) = api
        .post(
            "/api/bots",
            json!({"name": "Helper", "responsibility": "Fix what people ask",
                   "repos": ["acme/app"]}),
        )
        .await;
    let id = bot["id"].as_str().unwrap();
    let triggers = format!("/api/bots/{id}/triggers");
    let (status, follow) = api
        .post(&triggers, json!({"kind": "github_pr_followup"}))
        .await;
    assert_eq!(status, StatusCode::OK, "{follow}");
    assert_eq!(follow["config"]["repo"], "acme/app");
    let (status, linear) = api
        .post(
            &triggers,
            json!({"kind": "linear_issues", "secret_env": "LINEAR_API_KEY",
                   "assignee": "me", "label": "", "comment_on_pr": true}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{linear}");
    assert_eq!(linear["config"]["secret_env"], "LINEAR_API_KEY");
    assert_eq!(linear["config"]["label"], Value::Null);
    let (status, slack) = api
        .post(
            &triggers,
            json!({"kind": "slack_mentions", "secret_env": "SLACK_BOT_TOKEN",
                   "channel": "C0123ABCD"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{slack}");
    assert_eq!(slack["poll_every_ms"], 60_000);
    for bad in [
        json!({"kind": "linear_issues", "secret_env": "lin_api_0123456789"}),
        json!({"kind": "linear_issues", "secret_env": "LINEAR_API_KEY"}),
        json!({"kind": "slack_mentions", "secret_env": "xoxb-123", "channel": "C0123ABCD"}),
        json!({"kind": "slack_mentions", "secret_env": "SLACK_BOT_TOKEN", "channel": "#general"}),
    ] {
        let (status, body) = api.post(&triggers, bad.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad} -> {body}");
    }
    let (status, twice) = api
        .post(&triggers, json!({"kind": "github_pr_followup"}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "one per bot: {twice}");
    let (_, auto) = api.get(&format!("/api/bots/{id}/automation")).await;
    assert_eq!(auto["triggers"].as_array().unwrap().len(), 3);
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

#[cfg(unix)]
#[tokio::test]
async fn fastdb_shadow_mirror_is_off_by_default_and_mirrors_when_enabled() {
    use recode_bots::mirror::{MirrorConfig, MirrorSync};

    // 1. Default off: no bots.fastdb file is created and status reports fastdb.enabled=false.
    let dir_off = tempfile::tempdir().unwrap();
    let rt_off = BotsRuntime::at_with_mirror(
        dir_off.path().join("bots"),
        "/bin/false".into(),
        MirrorConfig::default(),
    )
    .unwrap();
    assert!(rt_off.fastdb.is_none());
    assert!(!dir_off.path().join("bots").join("bots.fastdb").exists());

    // 2. Opt-in enabled: HTTP event writes mirror into bots.fastdb and parity passes.
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&project)
        .status()
        .unwrap();
    let rt = BotsRuntime::at_with_mirror(
        dir.path().join("bots"),
        "/bin/false".into(),
        MirrorConfig {
            enabled: true,
            sync: MirrorSync::Normal,
        },
    )
    .unwrap();
    let mirror = rt.fastdb.clone().expect("mirror should open when enabled");
    let mut state = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    state.config.project = project.clone();
    state.project_dir = std::sync::RwLock::new(project.clone());
    state.bots = Some(rt.clone());
    let (base, token, server) = spawn_test_server(state).await;
    let api = Api {
        base,
        token,
        client: reqwest::Client::new(),
        server,
        _dir: dir,
        project,
    };

    let (status, bot) = api
        .post(
            "/api/bots",
            json!({"name": "MirrorBot", "responsibility": "Verify shadow mirror", "repos": ["acme/app"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{bot}");
    let id = bot["id"].as_str().unwrap().to_owned();

    let (status, _) = api
        .post(
            &format!("/api/bots/{id}/events"),
            json!({"text": "Hello fastDB shadow"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, st) = api.get("/api/bots/status").await;
    assert_eq!(status, StatusCode::OK, "{st}");
    assert_eq!(st["fastdb"]["enabled"], true);
    assert_eq!(st["fastdb"]["state"], "active");
    assert_eq!(st["fastdb"]["sync"], "normal");
    assert_eq!(st["fastdb"]["metrics"]["lag_events"], 0);
    assert!(st["fastdb"]["metrics"]["events_mirrored"].as_u64().unwrap() >= 1);

    let conn = rt.open().unwrap();
    let parity = mirror.verify_parity(&conn).unwrap();
    assert!(parity.ok, "parity mismatches: {:?}", parity.mismatches);
    assert!(parity.events_checked >= 1);
    api.server.abort();
}
