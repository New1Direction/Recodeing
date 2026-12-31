//! What a share link gives while the person's home folder is open. A small shell script stands in for the agent.

use crate::rbac::{ShareRole, ShareStore};
use crate::tests::{serve_test_state, temp_dirs, test_state};
use futures_util::{SinkExt as _, StreamExt as _};
use recode_core::{Gain, Message as UserMessage, ModelRef};
use recode_store::{NewTake, Store};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Message, http::header};

type Line =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Says what it is told, and writes down where it got it. It says a lot when it is asked to, and is slow to stop where the file
/// `agent.slow` is beside it.
const AGENT: &str = r#"#!/bin/sh
line() { printf '{"type":"system","subtype":"%s","session_id":"tk_1"%s}\n' "$1" "$2"; }
line init ',"protocol":"recode-line@v1"'
line idle
while IFS= read -r message; do
  printf '%s %s\n' "$PWD" "$message" >> "$0.got"
  case $message in *"go away"*) exit 0;; esac
  case $message in *"say a lot"*)
    much=$(head -c 200000 /dev/zero | tr '\0' m)
    for i in 1 2 3 4 5 6 7 8 9 10; do for k in 1 2 3 4 5 6 7 8 9 10; do line notice ",\"message\":\"$much\""; done; done;;
  esac
  line notice ",\"message\":\"heard in $(basename "$PWD")\""
  line turn_finished
  line idle
done
[ ! -e "$0.slow" ] || sleep 1
"#;

struct Shared {
    state: Arc<crate::Shared>,
    db: PathBuf,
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
        let db = top.join("recode.db");
        let state = Arc::try_unwrap(test_state("live", Some(db.clone())));
        let mut state = state.unwrap_or_else(|_| panic!("unique"));
        state.config.executable = agent.clone();
        state.project_dir = RwLock::new(home.join("app"));
        state.home_override = Some(home.clone());
        let dirs = temp_dirs(&top.join("recode"));
        let links = ShareStore::open(&dirs.data).unwrap();
        let link = links.create("guest", ShareRole::Participant, "session", 3600);
        state.dirs_override = Some(dirs);
        let (state, origin, _) = serve_test_state(state).await;
        Self {
            state,
            db,
            origin,
            home,
            agent,
            guest: link.unwrap().1,
            _dir: dir,
        }
    }

    async fn connect(&self, token: &str) -> Line {
        self.connect_to(token, "").await
    }

    async fn connect_to(&self, token: &str, chat: &str) -> Line {
        let address = format!("{}/session{chat}", self.origin.replace("http:", "ws:"));
        let mut request = address.into_client_request().unwrap();
        let headers = request.headers_mut();
        headers.insert(header::ORIGIN, self.origin.parse().unwrap());
        let protocol = format!("recode-v1.{token}").parse().unwrap();
        headers.insert(header::SEC_WEBSOCKET_PROTOCOL, protocol);
        tokio_tungstenite::connect_async(request).await.unwrap().0
    }

    async fn post(&self, route: &str, chat: Option<&str>, body: Value) -> Value {
        let (is_done, answer) = self.asks(route, chat, body).await;
        assert!(is_done, "{route}: {answer}");
        answer
    }

    /// Whether it was done, and the answer.
    async fn asks(&self, route: &str, chat: Option<&str>, body: Value) -> (bool, Value) {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = client.post(format!("{}{route}", self.origin));
        let mut request = request.bearer_auth("secret").header("Origin", &self.origin);
        if let Some(chat) = chat {
            request = request.header(crate::session::chats::CHAT_HEADER, chat);
        }
        let answer = request.json(&body).send().await.unwrap();
        (answer.status().is_success(), answer.json().await.unwrap())
    }

    /// A conversation in `folder` in which the owner said `text`.
    fn saved(&self, folder: &Path, text: &str) -> String {
        let store = Store::open(&self.db).unwrap();
        let folder = folder.display().to_string();
        let model = ModelRef::new("anthropic", "test-model");
        let take = NewTake::new(&folder, &folder, Gain::default(), model);
        let id = store.create_take(&take).unwrap().id;
        store.append_message(&id, &UserMessage::user(text)).unwrap();
        id.to_string()
    }

    /// The first thing that happens when another project is opened.
    fn is_now_in(&self, folder: &Path) {
        *self.state.project_dir.write().unwrap() = folder.to_owned();
    }

    async fn switch_to(&self, folder: &Path) {
        let folder = json!({"path": folder});
        self.post("/api/workspaces/switch", None, folder).await;
    }

    /// The owner says something in the chat that is open now, or in the one with that name. Its own name comes back.
    async fn owner_says(&self, chat: &str, text: &str, heard_in: &str) -> (Line, String) {
        let mut owner = self.connect_to("secret", chat).await;
        let ready = heard(&mut owner, "caught_up").await.remove(0);
        say(&mut owner, text).await;
        heard(&mut owner, heard_in).await;
        (owner, ready["chat"].as_str().unwrap().to_owned())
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
    let only: String = format!("{lines:?}").chars().take(4000).collect();
    assert!(in_time.is_ok(), "never: {last}, only {only}");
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

/// The folder that is open is the project already, while the chats of the home folder are still being closed.
#[tokio::test]
async fn a_guest_who_comes_while_the_home_folder_is_left_gets_nothing_of_it() {
    let shared = Shared::new().await;
    std::fs::write(shared.agent.with_extension("slow"), "").unwrap();
    shared.switch_to(&shared.home).await;
    let (_first, name) = shared
        .owner_says("", "for the owner alone", "heard in ada")
        .await;
    let beside = shared.post("/api/takes/new", Some(&name), json!({})).await;
    let second = format!("?chat={}", beside["chat"].as_str().unwrap());
    let (_second, _) = shared
        .owner_says(&second, "for the owner alone", "heard in ada")
        .await;

    let project = shared.home.join("app");
    let coming = async {
        let mut told = Vec::new();
        for chat in ["", &second].into_iter().cycle() {
            let mut guest = shared.connect_to(&shared.guest, chat).await;
            say(&mut guest, "from the guest").await;
            told.push(json!(heard(&mut guest, "heard in").await).to_string());
            if told.last().unwrap().contains("heard in app") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        told
    };
    let ((), told) = tokio::join!(shared.switch_to(&project), coming);

    let of_home = |told: &&String| told.contains("heard in ada");
    assert_eq!(told.iter().filter(of_home).count(), 0, "{told:?}");
    let got = shared.got();
    let by_guest = |line: &&str| line.contains("from the guest");
    for line in got.lines().filter(by_guest) {
        assert!(line.starts_with(&*project.to_string_lossy()), "{line}");
    }
    // Neither the end of the link nor the project: the page tries again.
    let tries_again = |told: &&String| !told.contains("link_ended") && !told.contains("heard in");
    assert!(
        told.iter().filter(tries_again).count() > 0,
        "nobody came while it was left: {told:?}"
    );
}

/// What waits for a guest is not sent once the owner is back in the project either.
#[tokio::test]
async fn a_guest_who_reads_slowly_gets_nothing_of_a_home_folder() {
    let shared = Shared::new().await;
    let mut guest = shared.connect(&shared.guest).await;
    heard(&mut guest, "caught_up").await;
    let (_owner, _) = shared.owner_says("", "say a lot", "heard in app").await;

    shared.switch_to(&shared.home).await;
    let (_owner, _) = shared
        .owner_says("", "for the owner alone", "heard in ada")
        .await;
    shared.switch_to(&shared.home.join("app")).await;

    let lines = heard(&mut guest, "heard in ada").await;
    let much = |line: &&Value| line.to_string().len() > 100_000;
    assert!(lines.iter().filter(much).count() > 0, "nothing had to wait");
    let told = json!(lines).to_string();
    assert!(
        !told.contains("heard in ada"),
        "the guest got what was said in the home folder"
    );
}

/// The owner opens or copies a chat of the home folder, and goes on in a project before that is done.
#[tokio::test]
async fn a_guest_gets_nothing_of_a_chat_that_was_loaded_in_the_home_folder() {
    // Whether the project is open before the chat's turn has come, or only while the agent before it is being stopped.
    for (copies, is_early) in [(false, true), (true, true), (false, false), (true, false)] {
        let shared = Shared::new().await;
        shared.switch_to(&shared.home).await;
        let take = shared.saved(&shared.home, "for the owner alone");
        let open = format!("/api/takes/{take}/resume");
        let route = if copies { "/api/takes/fork" } else { &open };
        if copies {
            shared.post(&open, None, json!({})).await;
        }
        std::fs::write(shared.agent.with_extension("slow"), "").unwrap();
        let chat = shared.state.live_manager.as_ref().unwrap().current();
        let held = chat.input_lock.lock().await;
        let project = shared.home.join("app");
        let leaves = async {
            tokio::time::sleep(Duration::from_millis(400)).await;
            if is_early {
                shared.is_now_in(&project);
            }
            drop(held);
            tokio::time::sleep(Duration::from_millis(300)).await;
            shared.is_now_in(&project);
        };
        let ((is_done, answer), ()) = tokio::join!(shared.asks(route, None, json!({})), leaves);
        assert!(!is_early || !is_done, "{route}: {answer}");

        let case = format!("copies {copies}, early {is_early}: {answer}");
        let mut guest = shared.connect(&shared.guest).await;
        let told = json!(heard(&mut guest, "caught_up").await).to_string();
        assert!(!told.contains("for the owner alone"), "{case}: {told}");

        // As soon as the project has a chat of its own, the guest is let in.
        shared.switch_to(&project).await;
        let mut guest = shared.connect(&shared.guest).await;
        say(&mut guest, "from the guest").await;
        let told = json!(heard(&mut guest, "heard in app").await).to_string();
        assert!(!told.contains("for the owner alone"), "{case}: {told}");
    }
}

/// The chat's agent has ended, so a message starts one. By then another folder is open.
#[tokio::test]
async fn a_message_of_a_guest_starts_no_agent_in_the_home_folder() {
    let shared = Shared::new().await;
    let mut guest = shared.connect(&shared.guest).await;
    heard(&mut guest, "caught_up").await;
    let chat = shared.state.live_manager.as_ref().unwrap().current();
    say(&mut guest, "go away").await;
    while !chat.inner.lock().await.child_ended {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let held = chat.input_lock.lock().await;
    say(&mut guest, "from the guest").await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    shared.is_now_in(&shared.home);
    drop(held);
    let mut owner = shared.connect("secret").await;
    heard(&mut owner, "caught_up").await;
    say(&mut owner, "from the owner").await;
    heard(&mut owner, "heard in ada").await;
    let got = shared.got();
    assert!(!got.contains("from the guest"), "{got}");
}
