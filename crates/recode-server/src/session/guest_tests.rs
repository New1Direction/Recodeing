//! What a share link gives while the person's home folder is open. A small shell script stands in for the agent.

use crate::rbac::{ShareRole, ShareStore};
use crate::tests::{serve_test_state, temp_dirs, test_state};
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Message, http::header};

type Line =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Says what it is told, and writes down where it got it.
const AGENT: &str = r#"#!/bin/sh
line() { printf '{"type":"system","subtype":"%s","session_id":"tk_1"%s}\n' "$1" "$2"; }
line init ',"protocol":"recode-line@v1"'
line idle
while IFS= read -r message; do
  printf '%s %s\n' "$PWD" "$message" >> "$0.got"
  line notice ",\"message\":\"heard in $(basename "$PWD")\""
  line turn_finished
  line idle
done
"#;

struct Shared {
    origin: String,
    home: PathBuf,
    agent: PathBuf,
    /// Lets somebody into the chat, but not to change what the agent may do.
    guest: String,
    _dir: tempfile::TempDir,
}

impl Shared {
    /// A dashboard with the folder `app` of a made-up home folder open.
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        let (home, agent) = (top.join("ada"), top.join("agent"));
        std::fs::create_dir_all(home.join("app")).unwrap();
        std::fs::write(&agent, AGENT).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(&agent, mode).unwrap();
        let state = Arc::try_unwrap(test_state("live", None));
        let mut state = state.unwrap_or_else(|_| panic!("unique"));
        state.config.executable = agent.clone();
        state.project_dir = RwLock::new(home.join("app"));
        state.home_override = Some(home.clone());
        let dirs = temp_dirs(&top.join("recode"));
        let links = ShareStore::open(&dirs.data).unwrap();
        let link = links.create("guest", ShareRole::Participant, "session", 3600);
        state.dirs_override = Some(dirs);
        let (_, origin, _) = serve_test_state(state).await;
        Self {
            origin,
            home,
            agent,
            guest: link.unwrap().1,
            _dir: dir,
        }
    }

    async fn connect(&self, token: &str) -> Line {
        let address = format!("{}/session", self.origin.replace("http:", "ws:"));
        let mut request = address.into_client_request().unwrap();
        let headers = request.headers_mut();
        headers.insert(header::ORIGIN, self.origin.parse().unwrap());
        let protocol = format!("recode-v1.{token}").parse().unwrap();
        headers.insert(header::SEC_WEBSOCKET_PROTOCOL, protocol);
        tokio_tungstenite::connect_async(request).await.unwrap().0
    }

    async fn switch_to(&self, folder: &Path) {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = client.post(format!("{}/api/workspaces/switch", self.origin));
        let request = request.bearer_auth("secret").header("Origin", &self.origin);
        let answer = request.json(&json!({"path": folder})).send().await.unwrap();
        assert_eq!(answer.status(), 200);
    }

    fn got(&self) -> String {
        std::fs::read_to_string(self.agent.with_extension("got")).unwrap_or_default()
    }
}

async fn say(page: &mut Line, text: &str) {
    let line = json!({"type": "user", "message": {"content": text}}).to_string();
    // A link that has ended takes nothing.
    let _ = page.send(Message::Text(line.into())).await;
}

/// All that comes until `last` does, or the connection ends.
async fn heard(page: &mut Line, last: &str) -> Vec<Value> {
    let mut lines = Vec::new();
    let all = async {
        while let Some(Ok(message)) = page.next().await {
            let Message::Text(line) = message else {
                continue;
            };
            let is_last = line.contains(last);
            lines.push(serde_json::from_str(&line).unwrap());
            if is_last {
                break;
            }
        }
    };
    let in_time = tokio::time::timeout(Duration::from_secs(10), all).await;
    assert!(in_time.is_ok(), "never: {last}, only {lines:?}");
    lines
}

fn is_told_that_it_ended(lines: &[Value]) -> bool {
    let last = lines.last().unwrap();
    last["subtype"] == "closed" && last["link_ended"] == true
}

#[tokio::test]
async fn a_share_link_gives_nothing_of_a_home_folder() {
    let shared = Shared::new().await;
    let mut guest = shared.connect(&shared.guest).await;
    heard(&mut guest, "caught_up").await;
    say(&mut guest, "in the project").await;
    heard(&mut guest, "heard in app").await;

    // The connection that the guest had, when the owner goes on in the home folder.
    shared.switch_to(&shared.home).await;
    let mut owner = shared.connect("secret").await;
    heard(&mut owner, "caught_up").await;
    say(&mut owner, "for the owner alone").await;
    heard(&mut owner, "heard in ada").await;
    say(&mut guest, "from the guest").await;
    let lines = heard(&mut guest, "link_ended").await;
    assert!(is_told_that_it_ended(&lines), "{lines:?}");
    let told = json!(lines).to_string();
    assert!(!told.contains("heard in ada"), "{told}");
    assert!(!told.contains("for the owner alone"), "{told}");

    // A new one.
    let mut again = shared.connect(&shared.guest).await;
    say(&mut again, "from the guest").await;
    let lines = heard(&mut again, "link_ended").await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(is_told_that_it_ended(&lines), "{lines:?}");
    assert!(!shared.got().contains("from the guest"), "{}", shared.got());

    // In a project it lets the guest in, as before.
    shared.switch_to(&shared.home.join("app")).await;
    let mut back = shared.connect(&shared.guest).await;
    heard(&mut back, "caught_up").await;
    say(&mut back, "from the guest").await;
    heard(&mut back, "heard in app").await;
}
