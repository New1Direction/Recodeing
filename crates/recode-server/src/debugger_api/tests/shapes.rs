//! What the answers are made of, written down for the tests of the page (`tests/debugger-answers.json`): the server that
//! they make up says nothing that this one does not say. After a change of an answer, run this test with `RECODE_BLESS=1`.

use super::stream::Page;
use super::*;
use recode_core::{SystemPart, ToolSpec};
use recode_debugger::trace::{Cause, Kept};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// What was found at each place of the answers, by the route.
#[derive(Default)]
pub(super) struct Shapes(BTreeMap<String, BTreeMap<String, BTreeSet<&'static str>>>);

/// What a call or a provider decides, and not this server.
const FREE: [&str; 3] = [".input.value", ".settings", ".difference.settings[]"];

impl Shapes {
    pub(super) fn add(&mut self, route: &str, value: &Value) {
        self.look(route, "", value);
    }

    /// An event and a group of branches are the same everywhere, so what they are made of stands once, as if they were
    /// routes.
    fn look(&mut self, route: &str, place: &str, value: &Value) {
        let has = |name: &str| value.get(name).is_some();
        let own = match value {
            _ if has("lane") && has("row") => Some("event"),
            _ if has("branches") && has("ceiling_micro_usd") => Some("group"),
            _ => None,
        };
        let word = match value {
            Value::Null => "null",
            _ if FREE.contains(&place) => "any",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => own.unwrap_or("object"),
        };
        let places = self.0.entry(route.to_owned()).or_default();
        places.entry(place.to_owned()).or_default().insert(word);
        match value {
            Value::Array(all) if word == "array" => {
                for one in all {
                    self.look(route, &format!("{place}[]"), one);
                }
            }
            Value::Object(all) if word != "any" => {
                let (route, place) = own.map_or((route, place), |own| (own, ""));
                for (name, one) in all {
                    self.look(route, &format!("{place}.{name}"), one);
                }
            }
            _ => {}
        }
    }

    /// As JSON, with the words for each place in one text.
    fn told(self) -> String {
        let words =
            |(place, words): (String, BTreeSet<_>)| (place, Vec::from_iter(words).join("|"));
        let routes = self.0.into_iter();
        let routes = routes.map(|(name, places)| (name, places.into_iter().map(words).collect()));
        let routes: BTreeMap<String, BTreeMap<String, String>> = routes.collect();
        serde_json::to_string_pretty(&routes).unwrap() + "\n"
    }

    /// Fails when this is not what the tests of the page have in `file`.
    pub(super) fn are_known(self, file: &str) {
        let found = self.told();
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join(file);
        if std::env::var("RECODE_BLESS").is_ok_and(|value| value == "1") {
            fs::write(&path, &found).unwrap();
        }
        let known = fs::read_to_string(&path).unwrap_or_default();
        let news: Vec<_> = found.lines().filter(|line| !known.contains(line)).collect();
        assert!(known == found, "the answers have changed: {news:#?}");
    }
}

/// The helper of the call `call` asks a model twice. The second time the instructions, the tools and the settings are
/// others, and of the two messages before one is gone and one is shorter.
fn helps(chat: &Recorded, call: &str) {
    let run = chat.turn.as_ref().unwrap().run.to_string();
    let helper = chat
        .trace
        .helper(&format!("{run}/{call}"), "code", "mock/two", "Look at it");
    let kept = |text: Vec<u8>| {
        let name = digest(&text);
        let at = helper.keep(&name, &text);
        Kept(name.into(), text.len() as u64, at)
    };
    let added = |message: &Message| {
        let Kept(name, bytes, at) = kept(serde_json::to_vec(message).unwrap());
        let id = message.id.to_string();
        Added(name, id.into(), bytes, Sort::of(message), at)
    };
    let (task, long) = (Message::user("Look at it"), Message::user("A long text"));
    let mut short = long.clone();
    short.blocks = vec![Block::text("A text")];
    for (step, messages) in [(1, [task, long]), (2, [short, Message::user("And this")])] {
        let system = [SystemPart::stable(format!("Rule {step}"))];
        let name = format!("tool_{step}");
        let tools = [ToolSpec::builtin(
            &name,
            "Does it.",
            json!({}),
            Effect::ReadOnly,
        )];
        let id = format!("{run}.{step}@{}", helper.by());
        helper.note(What::Request {
            id: (&id).into(),
            run: (&run).into(),
            step,
            model: "mock/two".into(),
            hash: "h".into(),
            rest: Rest {
                digest: format!("rest {step}").into(),
                system: Some(kept(serde_json::to_vec(&system).unwrap())),
                parts: vec!["core".into()],
                tools: Some(kept(serde_json::to_vec(&tools).unwrap())),
                settings: Some(json!({ "model": "two", "effort": step })),
            },
            same: 0,
            added: messages.iter().map(added).collect(),
            window: Some(1_000),
            most: Some(900),
        });
        let failed = What::RequestFailed {
            id: (&id).into(),
            code: "overloaded".into(),
            cost: None,
        };
        let reply = What::Reply {
            id: (&id).into(),
            usage: Usage {
                cache_read: Some(5),
                cache_write: Some(4),
                reasoning: Some(1),
                ..usage(10, 2)
            },
            cost: Some(3),
            stop: "end_turn".into(),
            message: None,
            label: "I looked.".into(),
        };
        helper.note(if step == 1 { reply } else { failed });
    }
    helper.note(What::HelperEnd {
        state: End::Failed,
        code: Some("overloaded".into()),
    });
}

/// So many helpers that not each of them is told of.
fn many_help(chat: &Recorded, call: &str) {
    let run = chat.turn.as_ref().unwrap().run.to_string();
    for _ in 0..102 {
        let helper = chat
            .trace
            .helper(&format!("{run}/{call}"), "code", "mock/two", "Look at it");
        let id = format!("{run}.1@{}", helper.by());
        helper.note(What::Request {
            id: (&id).into(),
            run: (&run).into(),
            step: 1,
            model: "mock/two".into(),
            hash: "h".into(),
            rest: Rest {
                digest: "rest".into(),
                system: None,
                parts: Vec::new(),
                tools: None,
                settings: None,
            },
            same: 0,
            added: Vec::new(),
            window: None,
            most: None,
        });
        helper.note(What::Reply {
            id: (&id).into(),
            usage: usage(10, 2),
            cost: Some(3),
            stop: "end_turn".into(),
            message: None,
            label: "Nothing.".into(),
        });
        helper.note(What::HelperEnd {
            state: End::Done,
            code: None,
        });
    }
}

/// A chat with one of everything.
async fn everything() -> Recorded {
    let make = |project: &Path| {
        fs::write(project.join("a.txt"), "one\ntwo\n").unwrap();
        fs::write(project.join(".env"), "TOKEN=was\n").unwrap();
        git(
            project,
            "git init -q -b main; git add a.txt; git commit -qm one",
        );
    };
    let mut chat = Recorded::of("project", make).await;
    let named = chat.store.set_title(&chat.take, "The total is wrong");
    named.unwrap();
    let wait = || std::thread::sleep(Duration::from_millis(3));
    let read = || json!({ "path": "a.txt" });
    let test = || json!({ "command": "npm test" });
    chat.begin("fix the total");
    // Two calls at the same time, of which one does again what the other did.
    chat.asks(vec![
        Block::Thinking {
            text: "First the file.".into(),
        },
        Block::text("I look first."),
        call("c1", "read_file", read()),
        call("c2", "read_file", read()),
    ]);
    chat.starts("c1");
    chat.starts("c2");
    wait();
    for id in ["c1", "c2"] {
        chat.ends(id, "one\ntwo\n", End::Done);
    }
    // One that is asked about, and that changes files.
    chat.asks(vec![call(
        "c3",
        "execute_command",
        json!({ "command": "sh change.sh" }),
    )]);
    chat.starts("c3");
    let id = format!("{}/c3", chat.turn.as_ref().unwrap().run);
    chat.trace.note(What::Asked {
        id: (&id).into(),
        about: "sh change.sh".into(),
    });
    wait();
    chat.trace.note(What::Answered {
        id: (&id).into(),
        yes: true,
        by: Cause::Person,
    });
    let since = chat.trace.now();
    chat.write("a.txt", "one\n2\n");
    chat.write("new.txt", "new\n");
    chat.write(".env", "TOKEN=is\n");
    wait();
    chat.trace.note(What::Command {
        id: (&id).into(),
        place: "online".into(),
        about: "".into(),
        since,
        at: None,
        exit: Some(0),
        cpu_us: Some(5),
        peak: Some(6),
    });
    chat.ends("c3", "done", End::Done);
    // A check that fails again and again, and a helper.
    for id in ["c4", "c5"] {
        chat.asks(vec![call(id, "execute_command", test())]);
        chat.runs(id, |_| wait(), "a.txt: 1 test failed", End::Failed);
    }
    chat.asks(vec![call(
        "c6",
        "delegate_investigation",
        json!({ "task": "Look at it" }),
    )]);
    chat.runs(
        "c6",
        |chat| helps(chat, "c6"),
        "It did not work.",
        End::Failed,
    );
    // The check is all right in the end.
    chat.asks(vec![call("c7", "execute_command", test())]);
    chat.runs("c7", |_| wait(), "ok", End::Done);
    chat.asks(vec![Block::text("Now it is right.")]);
    chat.end();
    chat
}

#[tokio::test]
async fn the_answers_are_what_the_tests_of_the_page_expect() {
    let mut chat = everything().await;
    let events = chat.get("/events?limit=500").await;
    let events = events["events"].as_array().unwrap();
    let of = |kind: &str| -> Vec<i64> {
        let those = events.iter().filter(|event| event["kind"] == kind);
        those.map(|event| event["id"].as_i64().unwrap()).collect()
    };
    let (all, requests, tools) = (1..=events.len() as i64, of("request"), of("tool"));
    let mut asked: Vec<(&str, String)> = vec![
        ("", "".into()),
        ("/window", "/window?most=500".into()),
        ("/window", "/window?most=1".into()),
        ("/events", "/events?limit=2".into()),
        ("/events", "/events?limit=500".into()),
        ("/jump", "/jump?from=2&to=next".into()),
        ("/jump", "/jump?from=1&to=previous".into()),
        ("/find", "/find?of=c1".into()),
        ("/find", "/find?of=c99".into()),
        ("/profile", "/profile".into()),
        ("/findings", "/findings".into()),
    ];
    asked.extend(all.clone().map(|id| ("/events/*", format!("/events/{id}"))));
    asked.extend(all.clone().map(|id| ("/trail/*", format!("/trail/{id}"))));
    asked.extend(all.map(|id| ("/moment/*", format!("/moment/{id}"))));
    for id in &requests {
        asked.push(("/requests/*", format!("/requests/{id}")));
        asked.push(("/requests/*/messages", format!("/requests/{id}/messages")));
    }
    let changing = tools[2];
    // The files belong to the look at the project after the call.
    let told = chat.get(&format!("/events/{changing}")).await;
    let look = told["files"][0]["event"].as_i64().unwrap();
    for name in ["a.txt", "new.txt", ".env"] {
        let to = format!("/events/{look}/change?path={name}");
        asked.push(("/events/*/change", to));
        let to = format!("/moment/{changing}/file?path={name}");
        asked.push(("/moment/*/file", to));
    }

    let mut found = Shapes::default();
    for (name, rest) in asked {
        let mut said = chat.get(&rest).await;
        while said["is_behind"] == json!(true) {
            said = chat.get(&rest).await;
        }
        found.add(name, &said);
    }
    // Another chat in which somebody said the same.
    let (other, project) = (new_take(&chat.store, &chat.project), chat.project.clone());
    chat.within(other.clone(), &project, |chat| {
        chat.begin(events[0]["label"].as_str().unwrap());
        chat.asks(vec![Block::text("I know what it is.")]);
        chat.end();
    });
    chat.get_of(other.as_str(), "").await;
    let rest = format!("/requests/{}?against=3&of={other}", requests[0]);
    let said = chat.get(&rest).await;
    assert_eq!(said["difference"]["alike"], json!([[0, 0]]), "{said}");
    found.add("/requests/*", &said);
    // And one with very many helpers.
    let busy = new_take(&chat.store, &chat.project);
    chat.within(busy.clone(), &project, |chat| {
        chat.begin("ask everybody");
        let task = json!({ "tasks": ["Look at it"] });
        chat.asks(vec![call("m1", "delegate_investigations", task)]);
        chat.runs("m1", |chat| many_help(chat, "m1"), "Nothing.", End::Failed);
        chat.end();
    });
    let said = chat.get_of(busy.as_str(), "/profile").await;
    let more = &said["profile"]["more_agents"];
    assert_eq!((&more["agents"], &more["cost"]), (&json!(3), &json!(9)));
    found.add("/profile", &said);
    // Somebody else changes a file, so going back is refused at first.
    chat.write("a.txt", "mine\n");
    let moment = format!("/api/debugger/threads/{}/moment/{changing}", chat.take);
    let address = format!("{moment}/restore");
    let (_, refused) = chat.posts(&address, &json!({})).await;
    found.add("/moment/*/restore 409", &refused);
    let anyway = json!({ "anyway": refused["anyway"] });
    let (status, went) = chat.posts(&address, &anyway).await;
    assert_eq!(status, StatusCode::OK, "{went}");
    found.add("/moment/*/restore", &went);

    // It goes on, and a page follows it.
    let mut page = Page::of(&chat, "live").await;
    let manager = chat.state.live_manager.as_ref().unwrap();
    manager.set_turn_running_for_test(true).await;
    chat.begin("and now the other one");
    chat.asks(vec![Block::text("There is no other one.")]);
    let refused = chat.get(&format!("/moment/{changing}")).await;
    assert_ne!(refused["why_not"], Value::Null);
    found.add("/moment/*", &refused);
    chat.end();
    loop {
        let news = page.next().await;
        found.add("/live", &news);
        if news["changed"] != Value::Null && news["is_open"] == false {
            break;
        }
    }

    found.are_known("debugger-answers.json");
}
