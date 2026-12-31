//! What the answers about branches are made of, written down for the tests of the page
//! (`tests/debugger-branches-answers.json`), as [`super::super::shapes`] does it for the others.

use super::super::shapes::Shapes;
use super::*;
use recode_core::ToolSpec;
use recode_debugger::trace::Kept;

/// What a branch does is what it is told.
const WORK: &str = r#"case $said in
    right) printf 'good\n' > a.txt; mkdir -p tests; printf 'x\n' > tests/total.rs
           printf 'x\000y' > picture.bin; says 'It works.' 5 ;;
    wrong) printf 'bad\n' > a.txt; says 'It works too.' 5 ;;
    fails) fails 'The model is overloaded.' 3 ;;
    waits) waits_for go; says 'Late.' 1 ;;
    esac"#;
/// Passes for a good file. One that is left alone takes its time.
const CHECK: &str = "echo looking; grep good a.txt || { grep -q bad a.txt || sleep 1000; false; }";

fn each(names: &[&str]) -> Value {
    let one = |name: &&str| json!({ "name": name, "instruction": name });
    names.iter().map(one).collect()
}

/// The branch does everything that a number is known of.
async fn is_busy(chat: &mut Recorded, branch: &Value) {
    let take = TakeId::parse(branch["take"].as_str().unwrap()).unwrap();
    let folder = recode_debugger::folder(&chat.store, &take).unwrap();
    let own = PathBuf::from(branch["folder"].as_str().unwrap());
    let trace = Trace::open(&folder, &take, &own).unwrap();
    let main = (
        std::mem::replace(&mut chat.take, take),
        std::mem::replace(&mut chat.trace, trace),
        std::mem::replace(&mut chat.sent, 0),
    );
    chat.usage = Usage {
        cache_read: Some(5),
        cache_write: Some(4),
        reasoning: Some(1),
        ..usage(10, 2)
    };
    chat.begin("go on");
    chat.asks(vec![call(
        "d1",
        "execute_command",
        json!({ "command": "npm test" }),
    )]);
    let since = chat.trace.now();
    chat.starts("d1");
    chat.trace.note(What::Command {
        id: format!("{}/d1", chat.turn.as_ref().unwrap().run).into(),
        place: "sandbox".into(),
        about: "".into(),
        since,
        at: None,
        exit: Some(1),
        cpu_us: Some(5_000),
        peak: Some(6),
    });
    chat.ends("d1", "failed", End::Failed);
    (chat.take, chat.trace, chat.sent) = main;
    chat.turn = None;
}

#[tokio::test]
async fn the_answers_about_branches_are_what_the_tests_of_the_page_expect() {
    if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
        eprintln!("skipped: this host cannot confine commands");
        return;
    }
    let mut found = Shapes::default();
    // A call of this chat wrote into a file with a private name.
    let mut chat = worked().await;
    chat.agent(WORK);
    chat.write(".gitignore", "node_modules\n");
    chat.write(
        "package.json",
        r#"{ "scripts": { "test": "node --test" } }"#,
    );
    fs::create_dir(chat.project.join("node_modules")).unwrap();
    chat.write("node_modules/x.js", "x\n");
    let event = chat.event_of("c3").await;
    for id in [1, event] {
        found.add("/fork/*", &chat.get(&format!("/fork/{id}")).await);
    }
    chat.write(".env", "TOKEN=another one\n");
    found.add("/fork/*", &chat.get(&format!("/fork/{event}")).await);
    let (status, refused) = chat.branches(event, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    found.add("POST /branches 409", &refused);
    let mut at_home = Recorded::of("home", |_| {}).await;
    let tools = [ToolSpec::builtin(
        "patch",
        "Changes files.",
        json!({}),
        Effect::NonIdempotentEffect,
    )];
    let tools = serde_json::to_vec(&tools).unwrap();
    let place = at_home.trace.keep(&digest(&tools), &tools);
    at_home.rest.tools = Some(Kept(digest(&tools).into(), tools.len() as u64, place));
    at_home.rest.settings = Some(json!({ "model": "one", "effort": "high" }));
    at_home.begin("what is here?");
    at_home.asks(vec![Block::text("Nothing.")]);
    at_home.end();
    let told = at_home.get("/fork/1").await;
    assert_eq!(
        (&told["tools"], &told["effort"]),
        (&json!(["patch"]), &json!("high"))
    );
    found.add("/fork/*", &told);

    // One after the other: one that passes, one that does not, one that fails, and one that is stopped.
    let mut branches = each(&["right", "wrong", "fails", "waits", "fails"]);
    branches[0]["effort"] = json!("high");
    branches[0]["without"] = json!(["patch"]);
    let more = json!({ "with_gaps": true, "at_once": 1, "check": CHECK, "branches": branches });
    let (status, begun) = chat.branches(event, more).await;
    assert_eq!(status, StatusCode::CREATED, "{begun}");
    found.add("POST /branches", &begun);
    let id = begun["id"].as_str().unwrap().to_owned();
    let fourth = |group: &Value| states(group)[3] == "working";
    let group = chat.until(&id, "the fourth works", fourth).await;
    is_busy(&mut chat, &group["branches"][3]).await;
    let counts = |group: &Value| group["branches"][3]["totals"]["peak_bytes"] == 6;
    chat.until(&id, "its numbers are known", counts).await;
    let mut page = Page::of(&chat, "branches/live").await;
    found.add("/branches/live", &page.next().await);
    chat.state.debugger.branches.is_short_of(Some("memory"));
    let (_, stopped) = chat.asks_of(&id, "stop", json!({ "branch": 4 })).await;
    found.add("POST /branches/*/stop", &stopped);
    let waits = |group: &Value| group["waits"] == "memory";
    let group = chat.until(&id, "it waits for memory", waits).await;
    found.add("/branches", &json!({ "groups": [group] }));
    chat.state.debugger.branches.is_short_of(None);
    chat.ended(&id).await;

    // The fourth begins again, and its check is stopped.
    let again = json!({ "branch": 4, "how": "afresh", "is_agreed": true });
    let (status, group) = chat.asks_of(&id, "again", again).await;
    assert_eq!(status, StatusCode::OK, "{group}");
    found.add("POST /branches/*/again", &group);
    chat.mark("go");
    let checks = |group: &Value| states(group)[3] == "checking";
    chat.until(&id, "the fourth is checked", checks).await;
    chat.asks_of(&id, "stop", json!({})).await;
    let group = chat.ended(&id).await;
    assert_ne!(group["branches"][3]["verdict"]["why"], Value::Null);

    // What they made.
    for rest in ["1/changes", "1/changes?against=2"] {
        let (_, said) = chat.of_branch(&id, rest).await;
        found.add("/branches/*/*/changes", &said);
    }
    for rest in ["1/change?path=a.txt", "1/change?path=.env"] {
        let (_, said) = chat.of_branch(&id, rest).await;
        found.add("/branches/*/*/change", &said);
    }

    // The first is brought in after the chat went on, and somebody else changed a file.
    chat.works("c4", "printf 'more\\n' > later.txt").await;
    chat.write("a.txt", "mine\n");
    let manager = chat.state.live_manager.as_ref().unwrap();
    for is_at_work in [true, false] {
        manager.set_turn_running_for_test(is_at_work).await;
        let (_, told) = chat.of_branch(&id, "1/apply").await;
        assert_eq!(told["why_not"].is_string(), is_at_work, "{told}");
        found.add("/branches/*/*/apply", &told);
    }
    let body = json!({ "with_back": true, "paths": ["a.txt", "tests/total.rs", "b.txt"] });
    let (status, refused) = chat.asks_of(&id, "1/apply", body.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    found.add("POST /branches/*/*/apply 409", &refused);
    let mut body = body;
    body["anyway"] = refused["anyway"].clone();
    let (status, brought) = chat.asks_of(&id, "1/apply", body).await;
    assert_eq!(status, StatusCode::OK, "{brought}");
    found.add("POST /branches/*/*/apply", &brought);
    found.add("/branches", &json!({ "groups": chat.groups().await }));

    // A group that cannot begin says why.
    let mut stores = fs::read_dir(chat.data().join("checkpoints")).unwrap();
    let store = stores.next().unwrap().unwrap().path();
    super::routes::close(&store, true);
    let (_, begun) = chat.branches(event, json!({ "with_gaps": true })).await;
    let failed = chat.ended(begun["id"].as_str().unwrap()).await;
    super::routes::close(&store, false);
    assert_ne!(failed["error"], Value::Null, "{failed}");
    found.add("/branches", &json!({ "groups": [failed] }));

    let (status, deleted) = chat.deletes(&id).await;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    found.add("DELETE /branches/*", &deleted);
    found.are_known("debugger-branches-answers.json");
}
