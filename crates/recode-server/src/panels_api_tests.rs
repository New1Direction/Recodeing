use super::*;
use crate::tests::{spawn_test_server, temp_dirs, test_state};
use recode_core::{Gain, ModelRef};
use recode_press::{Kind, NewFile, PublishRequest};
use recode_store::{NewTake, Store as Runs};
use reqwest::Method;
use tempfile::TempDir;

struct Home {
    base: String,
    press: Press,
    _folder: TempDir,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Home {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn page(tag: &str) -> Vec<u8> {
    format!("<!DOCTYPE html><html><head>{tag}</head><body>hi</body></html>").into_bytes()
}

const AGENTS: &str = "<meta name=recode-panel content=agents>";
const AGENTS_AND_COSTS: &str = "<meta name=recode-panel content='agents costs'>";

impl Home {
    async fn new() -> Self {
        let folder = TempDir::new().unwrap();
        let mut state = Arc::try_unwrap(test_state("mock", None)).ok().unwrap();
        let dirs = temp_dirs(folder.path());
        let press = Press::open(&dirs.data).unwrap();
        let runs = Runs::open(dirs.db_file()).unwrap();
        let mut take = NewTake::new("/w/shop", "/w/shop", Gain::Hot, ModelRef::new("mock", "m"));
        take.title = Some("Fix the till".into());
        runs.create_take(&take).unwrap();
        state.dirs_override = Some(dirs);
        let (base, _, server) = spawn_test_server(state).await;
        Self {
            base,
            press,
            _folder: folder,
            server,
        }
    }

    /// A new page, or the next version of one.
    fn publish(&self, id: Option<&PressingId>, tag: &str) -> PressingId {
        let live = id.map(|id| self.press.get(id).unwrap().summary.version);
        let request = PublishRequest {
            id: id.cloned(),
            base_version: live,
            title: Some("What my agents do".into()),
            icon: None,
            kind: Kind::Page,
            label: String::new(),
            author: "an agent".into(),
            files: vec![NewFile {
                path: "index.html".into(),
                bytes: page(tag),
            }],
            remove: Vec::new(),
        };
        self.press.publish(request).unwrap().id
    }

    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> reqwest::Response {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("{}{path}", self.base);
        let mut request = client.request(method, url).bearer_auth("secret");
        if let Some(body) = body {
            request = request.header("Origin", &self.base).json(&body);
        }
        request.send().await.unwrap()
    }

    async fn get(&self, path: &str) -> Value {
        let answer = self.send(Method::GET, path, None).await;
        assert_eq!(answer.status(), StatusCode::OK, "{path}");
        answer.json().await.unwrap()
    }

    async fn change(&self, what: &str, body: Value) -> (StatusCode, Value) {
        let path = format!("/api/panels/{what}");
        let answer = self.send(Method::POST, &path, Some(body)).await;
        (answer.status(), answer.json().await.unwrap_or_default())
    }

    async fn data_of(&self, id: &PressingId) -> Value {
        self.get("/api/panels/data").await["panels"][id.as_str()].take()
    }
}

#[tokio::test]
async fn an_agents_page_is_offered_and_reads_nothing_until_the_person_adds_it() {
    let home = Home::new().await;
    home.publish(None, "");
    let id = home.publish(None, AGENTS);
    let list = home.get("/api/panels").await;
    assert_eq!(list["panels"], json!([]));
    assert_eq!(list["offers"].as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list["offers"][0]["id"], id.as_str());
    assert_eq!(list["offers"][0]["reads"][0]["name"], "agents");
    assert_eq!(home.data_of(&id).await, Value::Null);
    let file = home
        .send(Method::GET, &format!("/panel/{id}/1/"), None)
        .await;
    assert_eq!(file.status(), StatusCode::NOT_FOUND);

    let (status, list) = home
        .change("pin", json!({ "id": id, "allow": ["agents"] }))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["offers"], json!([]));
    assert_eq!(list["panels"][0]["url"], format!("/panel-frame/{id}/1/"));
    let data = home.data_of(&id).await;
    assert_eq!(data["agents"][0]["title"], "Fix the till");
    assert_eq!(data["agents"][0]["project"], "shop");
    // Nobody knows what it cost, and that is not nothing.
    assert_eq!(data["agents"][0]["cost_micro_usd"], Value::Null);
}

#[test]
fn a_conversation_without_a_title_goes_by_its_first_words() {
    let folder = TempDir::new().unwrap();
    let file = folder.path().join("recode.db");
    let runs = Runs::open(&file).unwrap();
    let new = NewTake::new("/w", "/w", Gain::Hot, ModelRef::new("mock", "m"));
    let spoken = runs.create_take(&new).unwrap().id;
    let words = format!("\n  Fix {}\nand more", "x".repeat(100));
    let message = recode_core::Message::user(words);
    runs.append_message(&spoken, &message).unwrap();
    let secret = runs.create_take(&new).unwrap().id;
    let message = recode_core::Message::user("Log in with password=hunter2secret");
    runs.append_message(&secret, &message).unwrap();
    runs.create_take(&new).unwrap();
    let mut all = monitor_snapshot(&file, 5).unwrap().unwrap();
    name_the_untitled(&file, &mut all).unwrap();
    let mut titles: Vec<_> = all.agents.into_iter().map(|agent| agent.title).collect();
    titles.sort();
    let long = format!("Fix {}…", "x".repeat(76));
    let closed = "Log in with password=[REDACTED:named_secret]".to_owned();
    assert_eq!(titles, [None, Some(long), Some(closed)]);
}

#[tokio::test]
async fn a_new_version_shows_at_once_and_gets_only_what_was_allowed_before() {
    let home = Home::new().await;
    let id = home.publish(None, AGENTS);
    home.change("pin", json!({ "id": id, "allow": ["agents"] }))
        .await;
    home.publish(Some(&id), AGENTS_AND_COSTS);
    let panel = home.get("/api/panels").await["panels"][0].take();
    assert_eq!(panel["version"], 2);
    assert_eq!(panel["waiting"][0]["name"], "costs");
    let data = home.data_of(&id).await;
    assert!(
        data["agents"].is_array() && data.get("costs").is_none(),
        "{data}"
    );
    assert_eq!(data["not_allowed"], json!(["costs"]));

    home.change("pin", json!({ "id": id, "allow": ["costs"] }))
        .await;
    let data = home.data_of(&id).await;
    assert!(
        data["agents"].is_array() && data["costs"].is_object(),
        "{data}"
    );
}

#[tokio::test]
async fn only_what_the_live_version_asks_for_can_be_allowed() {
    let home = Home::new().await;
    let id = home.publish(None, AGENTS);
    home.change(
        "pin",
        json!({ "id": id, "allow": ["agents", "costs", "keys"] }),
    )
    .await;
    // Allowed names are those that were shown, so a later version cannot use an earlier yes.
    home.publish(Some(&id), AGENTS_AND_COSTS);
    assert!(home.data_of(&id).await.get("costs").is_none());

    let plain = home.publish(None, "");
    let (status, answer) = home.change("pin", json!({ "id": plain })).await;
    assert_eq!(
        (status, &answer["error"]),
        (StatusCode::CONFLICT, &json!("not_a_panel"))
    );
}

#[tokio::test]
async fn the_last_change_is_undone_only_if_it_is_the_one_the_person_saw() {
    let home = Home::new().await;
    let id = home.publish(None, AGENTS);
    home.change("pin", json!({ "id": id, "allow": ["agents"] }))
        .await;
    let (status, _) = home.change("undo", json!({ "id": id, "version": 1 })).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "there is nothing before the first"
    );
    home.publish(Some(&id), AGENTS_AND_COSTS);
    let (status, _) = home.change("undo", json!({ "id": id, "version": 1 })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, list) = home.change("undo", json!({ "id": id, "version": 2 })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["panels"][0]["version"], 3);
    assert_eq!(list["panels"][0]["waiting"], json!([]));
}

#[tokio::test]
async fn a_panel_can_be_taken_off_or_not_offered_again() {
    let home = Home::new().await;
    let id = home.publish(None, AGENTS);
    home.change("pin", json!({ "id": id, "allow": ["agents"] }))
        .await;
    let (_, list) = home.change("unpin", json!({ "id": id })).await;
    assert_eq!(list["panels"], json!([]));
    assert_eq!(list["offers"].as_array().unwrap().len(), 1);
    assert_eq!(home.data_of(&id).await, Value::Null);
    let (_, list) = home.change("hide", json!({ "id": id })).await;
    assert_eq!(list["offers"], json!([]));
}

#[tokio::test]
async fn a_panel_can_reach_nothing_but_its_own_files() {
    let home = Home::new().await;
    let id = home.publish(None, AGENTS);
    home.change("pin", json!({ "id": id, "allow": ["agents"] }))
        .await;
    let own = format!("{}/panel/{id}/", home.base);
    let policy_of = |answer: &reqwest::Response| {
        let policy = &answer.headers()["content-security-policy"];
        policy.to_str().unwrap().to_owned()
    };
    let file = home
        .send(Method::GET, &format!("/panel/{id}/1/?theme=light"), None)
        .await;
    let policy = policy_of(&file);
    assert!(
        policy.starts_with("sandbox allow-scripts; default-src 'none';"),
        "{policy}"
    );
    assert!(
        !policy.contains("https:") && !policy.contains("popups"),
        "{policy}"
    );
    assert!(policy.contains(&format!("connect-src {own};")), "{policy}");
    assert!(
        file.text()
            .await
            .unwrap()
            .contains("<html data-theme=\"light\">")
    );

    let around = home
        .send(Method::GET, &format!("/panel-frame/{id}/1/"), None)
        .await;
    let policy = policy_of(&around);
    assert!(policy.contains(&format!("frame-src {own};")), "{policy}");
    assert!(!policy.contains("script-src"), "{policy}");

    for path in [
        "..%2f1%2findex.html",
        "a%2f..%2findex.html",
        "nothing.js",
        ".secret",
    ] {
        let answer = home
            .send(Method::GET, &format!("/panel/{id}/1/{path}"), None)
            .await;
        assert_ne!(answer.status(), StatusCode::OK, "{path}");
    }
}

#[tokio::test]
async fn a_page_elsewhere_can_change_nothing() {
    let home = Home::new().await;
    let id = home.publish(None, AGENTS);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{}/api/panels/pin", home.base);
    let body = json!({ "id": id, "allow": ["agents"] });
    let request = || client.post(&url).json(&body);
    for request in [
        request().bearer_auth("secret"),
        request().bearer_auth("secret").header("Origin", "null"),
        request().header("Origin", &home.base),
    ] {
        assert_eq!(
            request.send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let data = client.get(format!("{}/api/panels/data", home.base));
    assert_eq!(data.send().await.unwrap().status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_reported_mistake_is_kept_without_its_secrets_and_a_panel_can_show_it() {
    let home = Home::new().await;
    let id = home.publish(None, "<meta name=recode-panel content=corrections>");
    home.change("pin", json!({ "id": id, "allow": ["corrections"] }))
        .await;
    let key = format!("sk-ant-api03-{}", "a1B2".repeat(20));
    let report = |note: String| json!({ "note": note, "reply": "All tests pass." });
    let sent = home.send(
        Method::POST,
        "/api/corrections",
        Some(report(format!("It ran nothing. {key}"))),
    );
    assert_eq!(sent.await.status(), StatusCode::OK);
    let data = home.data_of(&id).await;
    let note = data["corrections"][0]["note"].as_str().unwrap();
    assert!(
        note.starts_with("It ran nothing.") && !note.contains(&key),
        "{note}"
    );

    for note in [String::new(), "x".repeat(1_001)] {
        let sent = home
            .send(Method::POST, "/api/corrections", Some(report(note)))
            .await;
        assert_eq!(sent.status(), StatusCode::BAD_REQUEST);
    }
    let kept = home.get("/api/corrections").await["corrections"][0]["id"].take();
    let path = format!("/api/corrections/{}", kept.as_str().unwrap());
    let left: Value = home
        .send(Method::DELETE, &path, Some(json!({})))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(left["corrections"], json!([]));
}

#[test]
fn what_was_slow_to_read_is_used_again_for_a_while_and_what_was_quick_is_not() {
    let ms = Duration::from_millis;
    assert_eq!(rest_after(ms(49)), Duration::ZERO);
    assert_eq!(rest_after(ms(350)), ms(7_000));
    assert_eq!(rest_after(ms(60_000)), LONGEST_REST);
}
