//! What is done to several chats at once. A small shell script stands in for the agent.

use super::*;
use crate::tests::test_state;
use std::path::PathBuf;
use std::time::Duration;

/// Writes down how it was started, and says what the agent says. It never ends the turn of a message that has the
/// word `work` in it.
const AGENT: &str = r#"#!/bin/sh
take="new-$$"
for arg in "$@"; do
  [ "$last" = --resume ] && take=$arg
  last=$arg
done
echo "$take: $*" >> "$0.starts"
say() { printf '{"type":"%s","session_id":"%s"%s}\n' "$1" "$take" "$2"; }
say system ',"subtype":"init","protocol":"recode-line@v1"'
say system ',"subtype":"idle"'
while read -r line; do
  case $line in
    *work*) say user ;;
    *'"user"'*) say user; say system ',"subtype":"idle"' ;;
  esac
done
"#;

struct Dashboard {
    state: Arc<Shared>,
    chats: Arc<LiveSessionManager>,
    agent: PathBuf,
    _dir: tempfile::TempDir,
}

fn dashboard() -> Dashboard {
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("agent");
    std::fs::write(&agent, AGENT).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(&agent, mode).unwrap();
    let mut state = Arc::try_unwrap(test_state("live", None)).unwrap_or_else(|_| panic!("unique"));
    state.config.executable = agent.clone();
    state.project_dir = std::sync::RwLock::new(dir.path().to_owned());
    let chats = state.live_manager.clone().unwrap();
    Dashboard {
        state: Arc::new(state),
        chats,
        agent,
        _dir: dir,
    }
}

impl Dashboard {
    /// Open the conversation `take`, or an empty one, from the chat `from`.
    async fn open(&self, from: &Chat, take: Option<&str>) -> Arc<Chat> {
        let mut headers = HeaderMap::new();
        headers.insert(CHAT_HEADER, from.id.parse().unwrap());
        let saved = take.map(|take| (take.to_owned(), History::default()));
        let opened = self.chats.open_for(&self.state, &headers, saved).await;
        let opened = opened.unwrap_or_else(|_| panic!("not opened"));
        until("the agent is there", async || {
            opened.inner.lock().await.history.lines().len() == 1
        })
        .await;
        opened
    }

    async fn say(&self, chat: &Arc<Chat>, text: &str) {
        let line = json!({"type": "user", "message": {"role": "user", "content": text}});
        let sent = chat.handle_ws_input(&self.state, &line.to_string()).await;
        assert_eq!(sent, Ok(()), "{text}");
    }

    /// The command line of every agent so far, the oldest first.
    fn starts(&self) -> Vec<String> {
        let starts = std::fs::read_to_string(self.agent.with_extension("starts"));
        starts.unwrap().lines().map(str::to_owned).collect()
    }
}

async fn until(what: &str, mut holds: impl AsyncFnMut() -> bool) {
    for _ in 0..500 {
        if holds().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

async fn is_at_work(chat: &Chat) -> bool {
    chat.open_conversation().await.1
}

#[tokio::test]
async fn a_chat_opens_with_the_settings_of_the_one_it_is_opened_from() {
    let dash = dashboard();
    let first = dash.open(&dash.chats.current(), None).await;
    dash.say(&first, "work").await;
    let other = dash.open(&first, None).await;
    let switched = other.switch_model(&dash.state, "openai".into(), "other-model".into());
    switched.await.unwrap();
    dash.open(&other, Some("saved")).await;
    let starts = dash.starts();
    assert_eq!(starts.len(), 4, "{starts:?}");
    assert!(
        starts[1].contains("--model claude-sonnet-5-5"),
        "{starts:?}"
    );
    assert!(starts[3].starts_with("saved:"), "{starts:?}");
    assert!(
        starts[3].contains("--provider openai --model other-model"),
        "{starts:?}"
    );
    assert!(
        is_at_work(&first).await,
        "and nothing happened to the first"
    );
}

#[tokio::test]
async fn an_agent_near_the_end_of_what_it_may_take_or_say_gives_way_between_two_turns() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), Some("saved")).await;
    let is_idle = async || !is_at_work(&chat).await;
    type Spend = fn(&mut LiveChildState);
    let little: Spend = |_| {};
    let much_sent: Spend = |guard| guard.sent_bytes = crate::session_socket::MAX_INPUT_TOTAL - 30;
    let much_said: Spend = |guard| guard.heard = super::super::bus::MAX_EVENTS / 2 + 1;
    for (spend, new_agents) in [(little, 0), (much_sent, 1), (much_said, 1), (little, 0)] {
        let before = dash.starts().len();
        spend(&mut *chat.inner.lock().await);
        dash.say(&chat, "hello").await;
        until("it has answered", is_idle).await;
        let new = &dash.starts()[before..];
        assert_eq!(new.len(), new_agents, "{new:?}");
        // It goes on with the conversation.
        assert!(
            new.iter().all(|start| start.starts_with("saved:")),
            "{new:?}"
        );
    }
    let lines = chat.inner.lock().await.history.lines().to_vec();
    assert!(
        !lines.iter().any(|line| line.contains("restarted")),
        "{lines:?}"
    );

    // One at work is not cut off for it. The page gets its message back.
    dash.say(&chat, "work").await;
    let before = dash.starts().len();
    much_sent(&mut *chat.inner.lock().await);
    let line = json!({"type": "user", "message": {"role": "user", "content": "and this"}});
    let refused = chat.handle_ws_input(&dash.state, &line.to_string()).await;
    assert_eq!(refused.unwrap_err().0, "input_rejected");
    assert!(is_at_work(&chat).await);
    assert_eq!(dash.starts().len(), before);
}

#[tokio::test]
async fn a_change_of_the_permission_level_reaches_every_chat() {
    let dash = dashboard();
    let first = dash.open(&dash.chats.current(), None).await;
    let second = dash.open(&first, None).await;
    dash.say(&first, "work").await;
    let before = dash.starts().len();
    let ask = Some("ask".to_owned());
    let changed = dash
        .chats
        .update_session_flags(&dash.state, ask, false, true, false);
    changed.await.unwrap();
    until("all of them are there again", async || {
        dash.starts().len() == before + 3
    })
    .await;
    let again = &dash.starts()[before..];
    assert!(
        again
            .iter()
            .all(|start| start.contains("--gate ask --no-push")),
        "{again:?}"
    );
    let told = async |chat: &Chat| {
        let guard = chat.inner.lock().await;
        guard
            .history
            .lines()
            .iter()
            .any(|line| line.contains("restarted"))
    };
    assert!(!is_at_work(&first).await);
    assert!(told(&first).await, "its turn was ended, and it says so");
    assert!(!told(&second).await);
}

#[tokio::test]
async fn idle_chats_that_no_page_shows_are_closed_when_there_are_many() {
    let dash = dashboard();
    let mut open = vec![dash.chats.current()];
    for _ in 1..KEPT_OPEN {
        let next = dash.open(&open[0], None).await;
        open.push(next);
    }
    dash.say(&open[0], "work").await;
    let page = open[1].inner.lock().await.bus.subscribe().unwrap();
    for _ in 0..2 {
        let next = dash.open(&open[0], None).await;
        open.push(next);
    }
    until("two are closed", async || {
        dash.chats.all().len() == KEPT_OPEN
    })
    .await;
    let is_open = |at: usize| dash.chats.open_one(&open[at].id).is_some();
    let closed: Vec<usize> = (0..open.len()).filter(|at| !is_open(*at)).collect();
    assert_eq!(closed, [2, 3], "one is at work, and one is on a page");
    // Whoever still has a closed one learns it, and wakes nothing.
    let line = json!({"type": "user", "message": {"role": "user", "content": "hi"}}).to_string();
    let before = dash.starts().len();
    assert!(open[2].handle_ws_input(&dash.state, &line).await.is_err());
    assert_eq!(dash.starts().len(), before);
    drop(page);
}

#[tokio::test]
async fn a_conversation_that_is_asked_for_twice_at_once_gets_one_agent() {
    let dash = dashboard();
    let first = dash.chats.current();
    let open = || dash.open(&first, Some("saved"));
    let (one, two) = tokio::join!(open(), open());
    assert_eq!(one.id, two.id);
    assert_ne!(one.id, first.id);
    // From a client that names no chat, too, which has that one from then on.
    let third = dash.open(&first, None).await;
    let saved = Some(("saved".to_owned(), History::default()));
    let opened = dash
        .chats
        .open_for(&dash.state, &HeaderMap::new(), saved)
        .await;
    assert_eq!(opened.unwrap_or_else(|_| panic!("not opened")).id, one.id);
    assert_eq!(dash.chats.current().id, one.id);
    assert!(dash.chats.open_one(&third.id).is_some());
    let of_it = dash
        .starts()
        .iter()
        .filter(|start| start.starts_with("saved:"))
        .count();
    assert_eq!(of_it, 1);
}

#[tokio::test]
async fn another_project_leaves_no_chat_of_the_one_before() {
    let dash = dashboard();
    let first = dash.open(&dash.chats.current(), None).await;
    dash.say(&first, "work").await;
    let (_, mut page) = first.inner.lock().await.bus.subscribe().unwrap();
    let second = dash.open(&first, Some("saved")).await;
    dash.chats.start_fresh_take(&dash.state).await.unwrap();
    assert_eq!(dash.chats.all().len(), 1);
    assert!(dash.chats.open_one(&first.id).is_none());
    assert!(
        first.inner.lock().await.child.is_none(),
        "its agent has ended"
    );
    while page.recv().await.is_some() {}
    let conversation = second.open_conversation().await;
    assert_ne!(conversation.0.as_deref(), Some("saved"));
    assert_eq!(dash.chats.current().id, second.id);
}

#[tokio::test]
async fn files_are_not_put_back_while_any_chat_is_at_work() {
    let dash = dashboard();
    let first = dash.open(&dash.chats.current(), None).await;
    dash.open(&first, None).await;
    assert!(dash.state.refuse_during_a_turn("undoing").await.is_ok());
    dash.say(&first, "work").await;
    assert!(dash.state.refuse_during_a_turn("undoing").await.is_err());
}

#[tokio::test]
async fn a_request_that_names_a_chat_reaches_that_one_or_none() {
    let dash = dashboard();
    let first = dash.chats.current();
    let second = dash.open(&first, None).await;
    let asked_for = |name: &str| {
        let mut headers = HeaderMap::new();
        headers.insert(CHAT_HEADER, name.parse().unwrap());
        asked_for(&dash.state, &headers).map(|chat| chat.id.clone())
    };
    assert_eq!(asked_for(&first.id), Some(first.id.clone()));
    assert_eq!(asked_for("chat-000000000000"), None);
    let unnamed = self::asked_for(&dash.state, &HeaderMap::new()).unwrap();
    assert_eq!(unnamed.id, second.id, "the one opened last");
}
