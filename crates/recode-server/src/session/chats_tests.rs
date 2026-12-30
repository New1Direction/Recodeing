//! What is done to several chats at once. A small shell script stands in for the agent.

use super::*;
use crate::rbac::ShareRole;
use crate::session::attach::{Joined, REPLACED, Refused};
use crate::tests::test_state;
use std::path::PathBuf;
use std::time::Duration;

/// Writes down how it was started and what it is handed, and says what the agent says. It never ends the turn of a
/// message that has the word `work` in it, unless it is told to stop. It is busy for a while after `slowly`, has another
/// message to go on with after `another`, ends with `last`, breaks off with `broken`, has no room for `full`, and never
/// comes to `later`. After `hold` it ends its turn when there is a file `.end`, and reads on when there is a file `.read`.
/// After `deaf` it reads nothing more once there is a file `.deaf`.
const AGENT: &str = r#"#!/bin/sh
take="new-$$"
for arg in "$@"; do
  [ "$last" = --resume ] && take=$arg
  last=$arg
done
echo "$take: $*" >> "$0.starts"
say() { printf '{"type":"%s","session_id":"%s"%s}\n' "$1" "$take" "$2"; }
tell() { say system ",\"subtype\":\"$1\"$2"; }
file() { until [ -e "$0.$1" ]; do sleep 0.01; done; }
tell init ',"protocol":"recode-line@v1"'
tell idle
at=0
while read -r line; do
  printf '%s\n' "$line" >> "$0.got"
  at=$((at + 1))
  case $line in
    *full*) tell input_error ",\"line\":$at"; continue ;;
    *later*) waits=1; tell pending ',"count":1'; continue ;;
    *'"user"'*)
      text=${line#*'"content":"'}
      tell pending ',"count":1'
      tell pending ',"count":0'
      say user ",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"${text%%'"'*}\"}]}" ;;
  esac
  case $line in
    *stop_turn*)
      [ "$waits" ] && waits= && tell pending ',"count":0'
      tell turn_finished ',"stop_reason":"cancelled"'
      tell idle ;;
    *work*) ;;
    *deaf*) file deaf; exec 0<&-; tell notice; exec sleep 5 ;;
    *hold*) file end; tell turn_finished; tell idle; tell notice; file read ;;
    *slowly*) sleep 1; say assistant ',"text":"at last"'; say result; exit 0 ;;
    *another*) tell pending ',"count":1'; tell turn_finished ;;
    *last*) say result; exit 0 ;;
    *broken*) sleep 1 > /dev/null & exit 1 ;;
    *'"user"'*) tell idle ;;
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

    /// A page on `chat`, and what it is told first. It had the connection `before`.
    async fn join(&self, chat: &Arc<Chat>, before: Option<&str>) -> (Joined, Value) {
        let wanted = json!({"chat": chat.id, "line": before, "rejoins": true});
        let wanted = serde_json::from_value(wanted).unwrap();
        let joined = chat.join(&self.state, ShareRole::Owner, &wanted).await;
        let joined = joined.unwrap_or_else(|refused| panic!("{refused:?}"));
        let ready = serde_json::from_str(&joined.first[0]).unwrap();
        (joined, ready)
    }

    /// What comes of `line` when it is sent on the connection `from`.
    async fn hand(&self, chat: &Arc<Chat>, from: Option<u64>, line: &str) -> Result<(), Refused> {
        chat.handle_ws_input(&self.state, from, line).await
    }

    async fn say(&self, chat: &Arc<Chat>, text: &str) {
        assert_eq!(
            self.hand(chat, None, &message(text)).await,
            Ok(()),
            "{text}"
        );
    }

    async fn stop(&self, chat: &Arc<Chat>) {
        let stop = r#"{"type":"stop_turn"}"#;
        assert_eq!(self.hand(chat, None, stop).await, Ok(()));
    }

    /// What the agents were handed, line by line.
    fn got(&self) -> Vec<String> {
        let got = std::fs::read_to_string(self.agent.with_extension("got"));
        got.unwrap().lines().map(str::to_owned).collect()
    }

    /// Lets an agent go on that holds until there is a file with this ending.
    fn go_on(&self, ending: &str) {
        std::fs::write(self.agent.with_extension(ending), "").unwrap();
    }

    /// The command line of every agent so far, the oldest first.
    fn starts(&self) -> Vec<String> {
        let starts = std::fs::read_to_string(self.agent.with_extension("starts"));
        starts.unwrap().lines().map(str::to_owned).collect()
    }
}

/// A message as a page sends it. Its name is its text.
fn message(text: &str) -> String {
    let message = json!({"role": "user", "content": text});
    json!({"type": "user", "id": text, "message": message}).to_string()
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
    until("it is there again", async || dash.starts().len() == 3).await;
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
    let refused = chat
        .handle_ws_input(&dash.state, None, &line.to_string())
        .await;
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

/// Whether the dashboard itself said `what` in `chat`.
async fn said(chat: &Chat, what: &str) -> bool {
    times_said(chat, what).await > 0
}

async fn times_said(chat: &Chat, what: &str) -> usize {
    let guard = chat.inner.lock().await;
    let lines = guard.history.lines().iter();
    lines
        .filter(|line| line.contains(&format!("\"{what}\"")))
        .count()
}

/// Its agent said all that it has to say.
async fn has_ended(chat: &Chat) -> bool {
    chat.inner.lock().await.child.is_none()
}

#[tokio::test]
async fn a_lower_permission_level_holds_when_the_page_that_chose_it_is_gone() {
    let dash = dashboard();
    let first = dash.open(&dash.chats.current(), None).await;
    let second = dash.open(&first, None).await;
    dash.say(&first, "slowly").await;
    let ask = Some("ask".to_owned());
    let changed = dash
        .chats
        .update_session_flags(&dash.state, ask, false, true, false);
    dropped(changed).await;
    for chat in [&first, &second] {
        dash.join(chat, None).await;
        let guard = chat.inner.lock().await;
        assert!(guard.child.is_some());
        assert_eq!(guard.gate_mode.as_deref(), Some("ask"));
        assert!(guard.no_push);
    }
    until("each has an agent at that level", async || {
        let at_level = |start: &&String| start.contains("--gate ask --no-push");
        dash.starts().iter().filter(at_level).count() == 3
    })
    .await;
}

/// Drop `request` before it is done, as when the page that sent it is loaded again.
async fn dropped<T>(request: impl Future<Output = T>) {
    let in_time = tokio::time::timeout(Duration::from_millis(100), request).await;
    assert!(in_time.is_err(), "it was done too soon to test this");
}

#[tokio::test]
async fn a_change_that_was_asked_for_is_made_also_when_the_page_is_gone() {
    let dash = dashboard();
    let first = dash.open(&dash.chats.current(), None).await;
    let second = dash.open(&first, None).await;
    for chat in [&first, &second] {
        dash.say(chat, "slowly").await;
    }
    dropped(first.switch_model(&dash.state, "openai".into(), "other-model".into())).await;
    let (page, _) = dash.join(&first, None).await;
    assert!(page.first.iter().any(|line| line.contains("restarted")));
    assert!(!is_at_work(&first).await);
    until("the other model is there", async || {
        dash.starts().last().unwrap().contains("other-model")
    })
    .await;

    let before = dash.starts().len();
    dash.say(&first, "slowly").await;
    dropped(dash.chats.start_fresh_take(&dash.state)).await;
    until("the current chat begins again", async || {
        dash.starts().len() > before
    })
    .await;
    assert!(!dash.starts().last().unwrap().contains("--resume"));
}

#[tokio::test]
async fn what_an_agent_says_until_it_is_started_again_is_kept() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    dash.say(&chat, "slowly").await;
    let mut page = chat.inner.lock().await.bus.subscribe().unwrap().1;
    let switched = chat.switch_model(&dash.state, "openai".into(), "other-model".into());
    switched.await.unwrap();
    let mut told = Vec::new();
    while !told
        .last()
        .is_some_and(|line: &String| line.contains("\"restarted\""))
    {
        told.push(page.recv().await.unwrap());
    }
    let says = |what: &str| told.iter().any(|line| line.contains(what));
    assert!(says("at last"), "{told:?}");
    assert!(!says("\"result\""), "the session goes on: {told:?}");
}

#[tokio::test]
async fn a_chat_that_was_closed_gets_no_agent_again() {
    let dash = dashboard();
    let first = dash.chats.current();
    let second = dash.open(&first, None).await;
    assert!(second.close_if_unused().await);
    let switched = second.switch_model(&dash.state, "openai".into(), "other-model".into());
    assert!(switched.await.is_err());
    assert!(second.inner.lock().await.child.is_none());
}

#[tokio::test]
async fn a_chat_is_at_work_until_its_agent_waits_for_the_person() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    dash.say(&chat, "one, and another").await;
    until("the first turn is over", async || {
        said(&chat, "turn_finished").await
    })
    .await;
    assert!(is_at_work(&chat).await);
    assert!(!chat.close_if_unused().await);
    dash.stop(&chat).await;
    assert!(said(&chat, "stopping").await);
}

#[tokio::test]
async fn a_stop_that_comes_after_the_end_of_an_agent_starts_no_other() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    dash.say(&chat, "the last one").await;
    until("it has ended", async || has_ended(&chat).await).await;
    let stop = json!({"type": "stop_turn"}).to_string();
    let refused = chat.handle_ws_input(&dash.state, None, &stop).await;
    assert_eq!(refused.unwrap_err().0, "input_rejected");
    assert!(has_ended(&chat).await);
    dash.say(&chat, "work").await;
    assert!(!has_ended(&chat).await, "a message starts one");
}

/// It says that its turn is over while the next message is on its way to it.
#[tokio::test]
async fn an_agent_is_at_work_until_it_has_read_every_message() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    dash.say(&chat, "hold").await;
    dash.say(&chat, "work").await;
    dash.go_on("end");
    until("the first turn is over", async || {
        said(&chat, "notice").await
    })
    .await;
    assert!(is_at_work(&chat).await);
    assert_eq!(times_said(&chat, "idle").await, 1, "only as it started");
    let (page, _) = dash.join(&chat, None).await;
    let caught_up = page.first.last().unwrap();
    assert!(caught_up.contains(r#""working":true"#), "{caught_up}");

    // Two people stop it at the same time. What is sent after that is not stopped.
    dash.stop(&chat).await;
    dash.say(&chat, "work after that").await;
    dash.stop(&chat).await;
    assert_eq!(times_said(&chat, "stopping").await, 1);
    dash.go_on("read");
    until("it has read all", async || {
        times_said(&chat, "user").await == 3
    })
    .await;
    let told = |at: usize, what: &str| dash.got()[at].contains(what);
    assert!(told(2, "stop_turn") && told(3, "after that"));
    assert!(is_at_work(&chat).await);
    dash.stop(&chat).await;
    until("it waits for the person", async || !is_at_work(&chat).await).await;
    assert_eq!(times_said(&chat, "stopping").await, 2);
}

/// So much is said in `chat` that nothing from before is kept any more.
async fn goes_on_for_long(chat: &Chat) {
    for at in 0..1000 {
        let line = json!({"type": "system", "subtype": "tool_started", "call_id": at});
        chat.inner.lock().await.record(line.to_string()).await;
    }
}

/// The messages that a page is told of after everything else, the newest first, and those that it is told were taken. It
/// has the lines up to `seen`.
async fn told(dash: &Dashboard, chat: &Arc<Chat>, seen: Option<u64>) -> (Vec<Value>, Value) {
    let wanted = json!({"chat": chat.id, "seen": seen});
    let wanted = serde_json::from_value(wanted).unwrap();
    let joined = chat.join(&dash.state, ShareRole::Owner, &wanted).await;
    let first = joined.unwrap_or_else(|refused| panic!("{refused:?}")).first;
    let last = first.iter().rev();
    let last = last.map(|line| serde_json::from_str::<Value>(line).unwrap());
    let mut last = last.take_while(|line| line["type"] == "dashboard");
    let caught_up = last.next().unwrap();
    let sent = last.filter(|line| line["subtype"] == "sent");
    let names = sent.map(|line| line["id"].clone()).collect();
    (names, caught_up["taken"].clone())
}

/// Only the newest thousand lines are kept, and what was said of a message that waits may not be among them any more. The
/// page would take it for lost.
#[tokio::test]
async fn a_page_that_opens_in_a_long_turn_is_told_what_waits_for_its_end() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    dash.say(&chat, "hold").await;
    until("it has read it", async || said(&chat, "user").await).await;
    dash.say(&chat, "then the docs").await;
    let docs = vec![json!("then the docs")];
    let all_lines = told(&dash, &chat, None).await;
    assert_eq!(all_lines, (docs.clone(), Value::Null), "once");

    goes_on_for_long(&chat).await;
    assert_eq!(told(&dash, &chat, None).await, (docs, json!(["hold"])));
    // A page that was away for a moment has seen that it waits. What it sent since then, and is not named, never arrived.
    let last = chat.inner.lock().await.history.last();
    let nothing_new = told(&dash, &chat, Some(last)).await;
    assert_eq!(nothing_new, (vec![], json!(["hold"])));

    dash.go_on("end");
    dash.go_on("read");
    until("it is done", async || !is_at_work(&chat).await).await;
    let both = json!(["hold", "then the docs"]);
    assert_eq!(told(&dash, &chat, None).await, (vec![], both));
}

#[tokio::test]
async fn what_an_agent_will_not_take_is_not_said_to_wait_for_it() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    dash.say(&chat, "hold").await;
    until("it has read it", async || said(&chat, "user").await).await;
    dash.say(&chat, "later").await;
    dash.stop(&chat).await;
    dash.say(&chat, "work").await;
    goes_on_for_long(&chat).await;
    dash.go_on("end");
    dash.go_on("read");
    until("it has read all", async || said(&chat, "user").await).await;
    let stopped = told(&dash, &chat, None).await;
    assert_eq!(stopped, (vec![], json!(["hold", "work"])));

    dash.say(&chat, "later, too").await;
    dash.say(&chat, "broken").await;
    until("it has ended", async || has_ended(&chat).await).await;
    let ended = told(&dash, &chat, None).await;
    assert_eq!(ended, (vec![], json!(["hold", "work", "broken"])));
}

#[tokio::test]
async fn a_message_is_named_by_its_line_in_the_input_of_the_agent() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    let input_line = async |text: &str| {
        let guard = chat.inner.lock().await;
        let mut lines = guard.history.lines().iter().rev();
        let sent = lines.find(|line| line.contains(&format!(r#""id":"{text}""#)));
        serde_json::from_str::<Value>(sent.unwrap()).unwrap()["input_line"].clone()
    };
    dash.say(&chat, "one").await;
    assert_eq!(input_line("one").await, 1);
    until("it is done", async || !is_at_work(&chat).await).await;
    // The person was in another chat: the agent is told so in a line of its own before the message.
    let mut back: Value = serde_json::from_str(&message("work")).unwrap();
    back["came_back"] = true.into();
    assert_eq!(dash.hand(&chat, None, &back.to_string()).await, Ok(()));
    dash.say(&chat, "full").await;
    assert_eq!(input_line("full").await, 4);
    until("it is refused", async || said(&chat, "input_error").await).await;
    let guard = chat.inner.lock().await;
    let refused = guard.history.lines().last().unwrap();
    assert!(refused.contains(r#""line":4"#), "{refused}");
    drop(guard);
    dash.stop(&chat).await;
    until("no message is left", async || !is_at_work(&chat).await).await;

    let switched = chat.switch_model(&dash.state, "openai".into(), "other-model".into());
    switched.await.unwrap();
    dash.say(&chat, "two").await;
    assert_eq!(input_line("two").await, 1, "another agent counts anew");
}

/// What is sent after the end of an agent is for the next one. It must not be taken for something that the one before did
/// not run.
#[tokio::test]
async fn an_agent_is_gone_once_the_conversation_says_so() {
    let dash = dashboard();
    for (message, end) in [("the last one", "closed"), ("broken", "error")] {
        let chat = dash.open(&dash.chats.current(), None).await;
        dash.say(&chat, message).await;
        until("it has ended", async || has_ended(&chat).await).await;
        assert!(said(&chat, end).await, "{message}");
    }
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
    until("it is at work", async || said(&open[0], "user").await).await;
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
    assert!(
        open[2]
            .handle_ws_input(&dash.state, None, &line)
            .await
            .is_err()
    );
    assert_eq!(dash.starts().len(), before);
    drop(page);
}

#[tokio::test]
async fn a_conversation_that_is_asked_for_twice_at_once_gets_one_agent() {
    let dash = dashboard();
    let first = dash.chats.current();
    let open = || dash.open(&first, Some("saved"));
    // Neither gets on before both have begun.
    let held = first.inner.lock().await;
    let begin = async {
        tokio::task::yield_now().await;
        drop(held);
    };
    let (one, two, ()) = tokio::join!(open(), open(), begin);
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

/// Nobody knows yet that it is gone, and it has not read what it was handed last.
#[tokio::test]
async fn a_new_agent_has_no_message_and_no_stop_of_the_one_before() {
    for lost in [message("lost"), r#"{"type":"stop_turn"}"#.to_owned()] {
        let dash = dashboard();
        let chat = dash.open(&dash.chats.current(), None).await;
        dash.say(&chat, "deaf").await;
        dash.say(&chat, "one more").await;
        dash.go_on("deaf");
        until("it reads no more", async || {
            times_said(&chat, "notice").await == 1
        })
        .await;
        let sent = dash.hand(&chat, None, &lost).await;
        assert_eq!(sent.unwrap_err().0, "error");
        dash.say(&chat, "work").await;
        until("another one is there", async || dash.starts().len() == 2).await;
        dash.stop(&chat).await;
        until("it has stopped", async || !is_at_work(&chat).await).await;
    }
}

/// A page is loaded again, or its connection drops, while an undo holds back what it sent. What it is not told of it puts
/// back into the message box, so that must not run.
#[tokio::test]
async fn a_message_reaches_the_agent_or_goes_back_to_a_page_that_came_back() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    let (mut before, ready) = dash.join(&chat, None).await;
    let line = ready["line"].as_str().expect("the name of its connection");
    let (one, two, three) = (message("one"), message("two"), message("three"));
    let undo = dash.state.files_gate.alone().await;
    let from = Some(before.sub_id);
    let sends = async {
        let one = chat.handle_ws_input(&dash.state, from, &one).await;
        (one, chat.handle_ws_input(&dash.state, from, &two).await)
    };
    let ends = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(undo);
    };
    let ((one, two), (after, _), ()) = tokio::join!(sends, dash.join(&chat, Some(line)), ends);
    assert_eq!(one, Ok(()));
    let is_told = |what: &str| after.first.iter().any(|line| line.contains(what));
    assert!(is_told(r#""subtype":"sent""#), "{:?}", after.first);
    assert_eq!(two, Err(REPLACED), "it is not told of this one");
    assert!(!said(&chat, "two").await);

    while before.rx.recv().await.is_some() {}
    // The page can go on, and others are not touched by it.
    let (other, _) = dash.join(&chat, Some("not the name of one")).await;
    for page in [&after, &other] {
        let sent = chat.handle_ws_input(&dash.state, Some(page.sub_id), &three);
        assert_eq!(sent.await, Ok(()));
    }
}

/// The page puts back into the box what it sent before, when it cannot get back to its chat.
#[tokio::test]
async fn a_line_that_was_left_is_refused_also_when_the_agent_does_not_start() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    let (before, ready) = dash.join(&chat, None).await;
    dash.say(&chat, "the last one").await;
    until("it has ended", async || has_ended(&chat).await).await;
    let away = dash.agent.with_extension("away");
    std::fs::rename(&dash.agent, &away).unwrap();
    let wanted = json!({"chat": chat.id, "line": ready["line"]});
    let wanted = serde_json::from_value(wanted).unwrap();
    let joined = chat.join(&dash.state, ShareRole::Owner, &wanted).await;
    assert_eq!(joined.map(|_| ()).unwrap_err().0, "error");
    std::fs::rename(&away, &dash.agent).unwrap();
    let sent = dash
        .hand(&chat, Some(before.sub_id), &message("work"))
        .await;
    assert_eq!(sent, Err(REPLACED));
}

/// It was written for the project before, and waits while that is left.
#[tokio::test]
async fn a_message_does_not_reach_the_agent_of_another_project() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    let (mut before, _) = dash.join(&chat, None).await;
    let held = chat.input_lock.lock().await;
    let sends = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        dash.hand(&chat, Some(before.sub_id), &message("work"))
            .await
    };
    let goes_on = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(held);
    };
    let opens = dash.chats.start_fresh_take(&dash.state);
    let ((), sent, ()) = tokio::join!(opens, sends, goes_on);
    assert_eq!(sent, Err(REPLACED));
    assert!(!is_at_work(&chat).await);
    // The page is told, and connects anew.
    while !before.rx.recv().await.unwrap().contains("\"replaced\"") {}
    let (after, _) = dash.join(&chat, None).await;
    let sent = dash.hand(&chat, Some(after.sub_id), &message("work")).await;
    assert_eq!(sent, Ok(()));
}

/// Not every program that speaks with the dashboard knows that a page does.
#[tokio::test]
async fn a_client_that_does_not_connect_anew_goes_on_in_another_project() {
    let dash = dashboard();
    let chat = dash.open(&dash.chats.current(), None).await;
    let wanted = serde_json::from_value(json!({"chat": chat.id})).unwrap();
    let joined = chat.join(&dash.state, ShareRole::Owner, &wanted).await;
    let line = joined.map(|joined| joined.sub_id).unwrap();
    dash.chats.start_fresh_take(&dash.state).await;
    let sent = dash.hand(&chat, Some(line), &message("work")).await;
    assert_eq!(sent, Ok(()));
}

#[tokio::test]
async fn another_project_leaves_no_chat_of_the_one_before() {
    let dash = dashboard();
    let first = dash.open(&dash.chats.current(), None).await;
    dash.say(&first, "work").await;
    let (_, mut page) = first.inner.lock().await.bus.subscribe().unwrap();
    let second = dash.open(&first, Some("saved")).await;
    dash.chats.start_fresh_take(&dash.state).await;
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
