//! The person's hooks at the four points of a turn, with real programs and a scripted model.
#![cfg(unix)]

use recode_agent::{Agent, AgentError, Update};
use recode_core::config::{GateSettings, Hook};
use recode_core::{Block, CancellationToken, Coded, Message, MessageKind, Part, Role};
use recode_llm::{MockProvider, MockStep};
use recode_store::Store;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Place {
    dir: tempfile::TempDir,
    project: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        Self { dir, project }
    }

    /// A script outside the project that first adds what it was told, one line each time, to `NAME.log`.
    fn hook(&self, event: &str, matcher: Option<&str>, name: &str, script: &str) -> Hook {
        let path = self.dir.path().join(name);
        let log = path.with_extension("log");
        std::fs::write(
            &path,
            format!(
                "tr -d '\\n' >> '{0}'; echo >> '{0}'\n{script}\n",
                log.display()
            ),
        )
        .unwrap();
        Hook {
            event: event.into(),
            matcher: matcher.map(str::to_owned),
            command: format!("sh '{}'", path.display()),
            timeout_ms: 10_000,
        }
    }

    fn told(&self, name: &str) -> Vec<Value> {
        let log = std::fs::read_to_string(self.dir.path().join(name).with_extension("log"));
        let log = log.unwrap_or_default();
        log.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn agent(&self, hooks: Vec<Hook>, steps: Vec<MockStep>) -> (Agent, Arc<MockProvider>) {
        let provider = Arc::new(MockProvider::with_steps("mock", steps));
        let mut agent =
            Agent::new(provider.clone(), "model", &self.project, &self.project).unwrap();
        let settings = GateSettings {
            mode: recode_core::config::GateMode::Free,
            hooks,
            ..GateSettings::default()
        };
        agent.set_gate_settings(settings).unwrap();
        (agent, provider)
    }
}

async fn turn(agent: &mut Agent, prompt: &str) -> (Result<(), AgentError>, Vec<String>) {
    let mut notices = Vec::new();
    let result = agent
        .turn(prompt, |update| {
            if let Update::Notice(text) = update {
                notices.push(text.to_owned());
            }
        })
        .await;
    (result, notices)
}

fn result_text(message: &Message) -> String {
    let Block::ToolResult { parts, .. } = &message.blocks[0] else {
        panic!("{message:?}");
    };
    let texts = parts.iter().map(|part| match part {
        Part::Text { text } => text.as_str(),
        Part::Image { .. } => "",
    });
    texts.collect::<Vec<_>>().join("\n")
}

#[tokio::test]
async fn a_prompt_hook_can_keep_a_message_from_being_sent() {
    let place = Place::new();
    let hook = place.hook("UserPromptSubmit", None, "prompt", "grep -q SECRET-PLAN \"$0.log\" && { echo 'not that one' >&2; : > \"$0.log\"; exit 2; }; exit 0");
    let (mut agent, provider) = place.agent(vec![hook], vec![MockStep::text("Hello.")]);
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = agent.attach_store(store.clone(), None).await.unwrap();

    let (result, _) = turn(&mut agent, "SECRET-PLAN").await;
    let error = result.unwrap_err();
    assert_eq!(error.code(), "hook_blocked");
    assert!(error.to_string().contains("not that one"), "{error}");
    // Nothing was sent, and nothing was saved: the conversation goes on as if it had not been typed.
    assert_eq!(provider.request_count(), 0);
    assert!(store.messages(&take).unwrap().is_empty() && store.runs(&take).unwrap().is_empty());

    let (result, _) = turn(
        &mut agent,
        "OPENAI_API_KEY=sk-abcdefghijklmnopqrstuvwx hello",
    )
    .await;
    result.unwrap();
    assert_eq!(provider.request_count(), 1);
    let told = place.told("prompt");
    let prompt = told.last().unwrap()["prompt"].as_str().unwrap();
    assert!(
        prompt.ends_with(" hello") && !prompt.contains("abcdefgh"),
        "{prompt}"
    );
}

#[tokio::test]
async fn what_a_prompt_hook_adds_follows_the_message_and_is_not_the_persons() {
    let place = Place::new();
    let script = r#"echo '{"additionalContext":"Today is a release day."}'"#;
    let hook = place.hook("UserPromptSubmit", None, "prompt", script);
    let (mut agent, provider) = place.agent(vec![hook], vec![MockStep::text("Hello.")]);
    turn(&mut agent, "hi").await.0.unwrap();
    let sent = &provider.requests()[0].messages;
    assert_eq!((sent.len(), sent[0].text().as_str()), (2, "hi"));
    assert!(sent[1].text().contains("Today is a release day."));
    assert_eq!(
        (sent[1].role, sent[1].meta.kind),
        (Role::User, MessageKind::Harness)
    );
}

#[tokio::test]
async fn a_message_sent_during_the_turn_passes_the_prompt_hooks_too() {
    let place = Place::new();
    std::fs::write(place.project.join("a.txt"), "a\n").unwrap();
    let hook = place.hook(
        "UserPromptSubmit",
        None,
        "prompt",
        "tail -n 1 \"$0.log\" | grep -q bad && { echo no >&2; exit 2; }; exit 0",
    );
    let steps = vec![
        MockStep::tool("read_file", json!({"path": "a.txt"})),
        MockStep::text("ok"),
    ];
    let (mut agent, provider) = place.agent(vec![hook], steps);
    let mut waiting = vec!["bad one".to_owned(), "good one".to_owned()].into_iter();
    let mut notices = Vec::new();
    let (choices, _keep) = tokio::sync::mpsc::channel(1);
    let note = |update: Update<'_>| {
        if let Update::Notice(text) = update {
            notices.push(text.to_owned());
        }
    };
    agent
        .turn_observed_with_steering(
            "go",
            (note, |_| {}, |_| {}),
            (choices, None),
            || waiting.next(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let texts: Vec<_> = provider.requests()[1]
        .messages
        .iter()
        .map(Message::text)
        .collect();
    assert!(
        texts.iter().any(|text| text == "good one")
            && !texts.iter().any(|text| text.contains("bad one")),
        "{texts:?}"
    );
    assert!(
        notices.iter().any(|text| text.contains("not sent")),
        "{notices:?}"
    );
}

#[tokio::test]
async fn an_after_tool_hook_sees_the_result_and_answers_the_model() {
    let place = Place::new();
    let objection = "echo 'line 1 is too long' >&2; exit 2";
    let hooks = vec![
        place.hook(
            "PostToolUse",
            Some("write_file"),
            "added",
            r#"echo '{"additionalContext":"formatted"}'"#,
        ),
        place.hook("PostToolUse", Some("write_file"), "objects", objection),
        place.hook("PostToolUse", Some("read_file"), "other", ""),
    ];
    let steps = vec![
        MockStep::tool("write_file", json!({"path": "new.txt", "content": "x\n"})),
        MockStep::text("done"),
    ];
    let (mut agent, provider) = place.agent(hooks, steps);
    turn(&mut agent, "go").await.0.unwrap();
    assert!(
        place.project.join("new.txt").exists(),
        "the tool has already run"
    );
    let told = place.told("added");
    assert_eq!(told.len(), 1);
    assert_eq!(
        (&told[0]["tool_name"], &told[0]["tool_input"]["path"]),
        (&json!("write_file"), &json!("new.txt"))
    );
    assert_eq!(told[0]["tool_response"]["is_error"], false);
    assert!(place.told("other").is_empty());
    let requests = provider.requests();
    let text = result_text(requests[1].messages.last().unwrap());
    assert!(
        text.contains("formatted") && text.contains("line 1 is too long"),
        "{text}"
    );
}

/// A call that was refused never ran, so nothing follows it.
#[tokio::test]
async fn an_after_tool_hook_does_not_run_for_a_call_that_did_not() {
    let place = Place::new();
    let hooks = vec![
        place.hook(
            "PreToolUse",
            Some("write_file"),
            "before",
            "echo no >&2; exit 2",
        ),
        place.hook("PostToolUse", None, "after", ""),
    ];
    std::fs::write(place.project.join("old.txt"), "old\n").unwrap();
    let steps = vec![
        MockStep::tool("write_file", json!({"path": "new.txt", "content": "x\n"})),
        MockStep::tool("no_such_tool", json!({})),
        MockStep::tool(
            "patch",
            json!({"files": [{"path": "old.txt", "delete": true}], "dry_run": false}),
        ),
        MockStep::text("done"),
    ];
    let (mut agent, _) = place.agent(hooks, steps);
    turn(&mut agent, "go").await.0.unwrap();
    assert!(!place.project.join("new.txt").exists() && place.project.join("old.txt").exists());
    assert!(place.told("after").is_empty(), "{:?}", place.told("after"));
}

/// The model has not seen what a formatter did to its file, so it may not write over it unread.
#[tokio::test]
async fn a_file_that_a_hook_changed_must_be_read_again() {
    let place = Place::new();
    let script = "echo '// added by a hook' >> \"$RECODE_PROJECT_DIR/new.txt\"";
    let hook = place.hook("PostToolUse", Some("write_file"), "format", script);
    let write =
        |text: &str| MockStep::tool("write_file", json!({"path": "new.txt", "content": text}));
    let steps = vec![write("one\n"), write("two\n"), MockStep::text("done")];
    let (mut agent, _) = place.agent(vec![hook], steps);
    turn(&mut agent, "go").await.0.unwrap();
    let text = std::fs::read_to_string(place.project.join("new.txt")).unwrap();
    assert_eq!(text, "one\n// added by a hook\n");
    assert_eq!(place.told("format").len(), 1);
}

#[tokio::test]
async fn what_a_before_tool_hook_says_reaches_the_model_and_its_troubles_the_person() {
    let place = Place::new();
    std::fs::write(place.project.join("a.txt"), "a\n").unwrap();
    let hooks = vec![
        place.hook(
            "PreToolUse",
            None,
            "context",
            r#"echo '{"additionalContext":"a.txt is generated"}'"#,
        ),
        place.hook("PreToolUse", None, "broken", "echo oops >&2; exit 1"),
    ];
    let steps = vec![
        MockStep::tool("read_file", json!({"path": "a.txt"})),
        MockStep::text("done"),
    ];
    let (mut agent, provider) = place.agent(hooks, steps);
    let (result, notices) = turn(&mut agent, "go").await;
    result.unwrap();
    let requests = provider.requests();
    assert!(result_text(requests[1].messages.last().unwrap()).contains("a.txt is generated"));
    assert!(
        notices.iter().any(|text| text.contains("oops")),
        "{notices:?}"
    );
}

#[tokio::test]
async fn a_stop_hook_sends_the_agent_back_to_work() {
    let place = Place::new();
    let script = "tail -n 1 \"$0.log\" | grep -q '\"stop_hook_active\":true' && exit 0; echo 'the tests fail' >&2; exit 2";
    let hook = place.hook("Stop", None, "stop", script);
    let steps = vec![MockStep::text("Finished."), MockStep::text("Fixed.")];
    let (mut agent, provider) = place.agent(vec![hook], steps);
    turn(&mut agent, "go").await.0.unwrap();
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let last = requests[1].messages.last().unwrap();
    assert!(last.text().contains("the tests fail"), "{}", last.text());
    assert_eq!(last.meta.kind, MessageKind::Harness);
    let active: Vec<_> = place
        .told("stop")
        .iter()
        .map(|told| told["stop_hook_active"].clone())
        .collect();
    assert_eq!(active, [json!(false), json!(true)]);
}

/// A hook that always objects must not spend without end.
#[tokio::test]
async fn a_stop_hook_that_never_gives_in_is_overruled() {
    let place = Place::new();
    let hook = place.hook("Stop", None, "stop", "echo more >&2; exit 2");
    let steps = (0..20).map(|_| MockStep::text("Finished.")).collect();
    let (mut agent, provider) = place.agent(vec![hook], steps);
    let (result, notices) = turn(&mut agent, "go").await;
    result.unwrap();
    assert_eq!(provider.request_count(), 6);
    assert!(notices.last().unwrap().contains("5 times"), "{notices:?}");
    // The next turn counts from the start.
    turn(&mut agent, "again").await.0.unwrap();
    assert_eq!(provider.request_count(), 12);
}

/// Cancelling does not wait for a hook, and a turn that is cut off does not ask whether it may end.
#[tokio::test]
async fn cancelling_does_not_wait_for_a_hook() {
    let place = Place::new();
    std::fs::write(place.project.join("a.txt"), "a\n").unwrap();
    let hooks = vec![
        place.hook("PostToolUse", None, "slow", "sleep 9"),
        place.hook("Stop", None, "stop", ""),
    ];
    let steps = vec![
        MockStep::tool("read_file", json!({"path": "a.txt"})),
        MockStep::text("done"),
    ];
    let (mut agent, provider) = place.agent(hooks, steps);
    let cancel = CancellationToken::new();
    let (choices, _keep) = tokio::sync::mpsc::channel(1);
    let started = Instant::now();
    let stop = cancel.clone();
    let log = place.dir.path().join("slow.log");
    tokio::spawn(async move {
        while !log.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        stop.cancel();
    });
    let result = agent
        .turn_observed_with_steering(
            "go",
            (|_| {}, |_| {}, |_| {}),
            (choices, None),
            || None,
            cancel,
        )
        .await;
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(provider.request_count(), 1);
    assert!(place.told("stop").is_empty());
}

/// The hook is asked while the person presses stop, and says yes. Nothing begins after that, also not a tool
/// that needs no command and no worker.
#[tokio::test]
async fn a_yes_that_comes_after_the_stop_starts_nothing() {
    let place = Place::new();
    let file = place.project.join("a.txt");
    let (asked, go) = (place.dir.path().join("asked"), place.dir.path().join("go"));
    std::fs::write(&file, "saved\n").unwrap();
    let script = format!(
        "tail -1 \"${{0}}.log\" | grep -q restore || exit 0; touch '{}'; while [ ! -e '{}' ]; do sleep 0.02; done",
        asked.display(),
        go.display()
    );
    let hooks = vec![place.hook("PreToolUse", Some("checkpoint"), "slow", &script)];
    let steps = vec![
        MockStep::tool(
            "checkpoint",
            json!({"action": "save", "name": "base", "paths": ["a.txt"]}),
        ),
        MockStep::text("Saved."),
        MockStep::tool("checkpoint", json!({"action": "restore", "name": "base"})),
        MockStep::text("Restored."),
    ];
    let (mut agent, provider) = place.agent(hooks, steps);
    turn(&mut agent, "save it").await.0.unwrap();
    std::fs::write(&file, "changed since\n").unwrap();

    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    tokio::spawn(async move {
        while !asked.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        stop.cancel();
        std::fs::write(go, "").unwrap();
    });
    let (choices, _keep) = tokio::sync::mpsc::channel(1);
    let result = agent
        .turn_observed_with_steering(
            "go back",
            (|_| {}, |_| {}, |_| {}),
            (choices, None),
            || None,
            cancel,
        )
        .await;
    assert!(result.is_err());
    assert_eq!(place.told("slow").len(), 2); // it was asked about both
    assert_eq!(provider.request_count(), 3);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "changed since\n");
}
