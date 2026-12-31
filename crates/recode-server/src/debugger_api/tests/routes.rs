//! What the routes answer about a conversation that has been recorded.

use super::*;

const ROUTES: [&str; 15] = [
    "",
    "/window?from=0&until=1",
    "/events",
    "/events/1",
    "/events/1/change?path=a.txt",
    "/jump?to=next",
    "/find?of=c1",
    "/requests/1",
    "/requests/1/messages",
    "/trail/1",
    "/profile",
    "/findings",
    "/live",
    "/moment/1",
    "/moment/1/file?path=a.txt",
];

#[tokio::test]
async fn only_the_owner_gets_an_answer() {
    let chat = worked().await;
    let invitation =
        json!({ "label": "A friend", "role": "editor", "scope": "session", "ttl_secs": 600 });
    let invited = chat
        .client
        .post(format!("{}/api/shares", chat.origin))
        .bearer_auth("secret")
        .header("Origin", &chat.origin)
        .json(&invitation)
        .send()
        .await
        .unwrap();
    let invited: Value = invited.json().await.unwrap();
    let guest = invited["token"].as_str().unwrap();
    let take = chat.take.as_str();
    for route in ROUTES {
        for token in [None, Some("wrong"), Some(guest)] {
            let (status, said) = chat.asked(token, take, route).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{route} {token:?}: {said}");
        }
    }
}

#[tokio::test]
async fn only_chats_of_the_open_project_can_be_looked_at() {
    let chat = worked().await;
    let other = chat.dir.path().canonicalize().unwrap().join("other");
    fs::create_dir(&other).unwrap();
    let others = new_take(&chat.store, &other);
    let unknown = TakeId::new();
    for take in [
        others.as_str(),
        unknown.as_str(),
        "tk_",
        "..%2F..",
        &chat.take.as_str()[..9],
    ] {
        for route in ROUTES {
            let (status, said) = chat.asked(Some("secret"), take, route).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{take}{route}: {said}");
            assert_eq!(said["error"], "take_not_found", "{take}{route}");
        }
    }
    // One that was looked at is closed to whoever opens another project then.
    chat.get("").await;
    *chat.state.project_dir.write().unwrap() = other;
    let (status, _) = chat.asked(Some("secret"), chat.take.as_str(), "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, said) = chat.asked(Some("secret"), others.as_str(), "").await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(said["summary"]["events"], 0);
}

#[tokio::test]
async fn a_dashboard_that_saves_nothing_says_so() {
    let mut state = Arc::try_unwrap(test_state("live", None)).ok().unwrap();
    state.project_dir = std::sync::RwLock::new(std::env::temp_dir());
    let (_, origin, server) = serve_test_state(state).await;
    let address = format!("{origin}/api/debugger/threads/{}", TakeId::new());
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let answer = client
        .get(address)
        .bearer_auth("secret")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let said: Value = answer.json().await.unwrap();
    assert_eq!(said["error"], "not_saved");
    server.abort();
}

#[tokio::test]
async fn the_timeline_has_every_event_in_few_words() {
    let chat = worked().await;
    let thread = chat.get("").await;
    assert_eq!(thread["take"], chat.take.as_str());
    assert_eq!(thread["root"], chat.project.to_str().unwrap());
    let summary = &thread["summary"];
    assert_eq!(summary["turns"], 1);
    assert!(summary["events"].as_u64().unwrap() >= 9, "{summary}");
    assert!(thread["now"].as_u64().unwrap() > 1_700_000_000_000_000);
    assert!(thread["disk"]["recording"].as_u64().unwrap() > 0);

    let window = chat.get("/window").await;
    assert_eq!(window["events"], summary["events"]);
    let shown = window["shown"].as_array().unwrap();
    assert_eq!(shown.len(), summary["events"].as_u64().unwrap() as usize);
    let call = chat.event_of("c2").await;
    let slim = shown.iter().find(|event| event[0] == call).unwrap();
    let (kind, state, name, label) = (&slim[1], &slim[5], &slim[9], &slim[10]);
    assert_eq!(
        json!([kind, state, name, label]),
        json!([3, 1, "execute_command", "sh change.sh"])
    );
    // The page finds the call's row in the chat by its id.
    assert_eq!(slim[13], "c2");
    assert_eq!(slim.as_array().unwrap().len(), 14);

    // With one event for each row, the others are summed up.
    let window = chat
        .get(&format!("/window?from=0&until={}&most=1", u64::MAX / 4))
        .await;
    let crowds = window["crowds"].as_array().unwrap();
    let counted: u64 = crowds.iter().map(|crowd| crowd[4].as_u64().unwrap()).sum();
    let shown = window["shown"].as_array().unwrap().len() as u64;
    assert_eq!(
        counted + shown,
        summary["events"].as_u64().unwrap(),
        "{window}"
    );
}

#[tokio::test]
async fn a_label_that_is_cut_for_the_timeline_says_so() {
    let mut chat = Recorded::new().await;
    chat.begin("Run it.");
    let long = format!("sh change.sh {}", "word ".repeat(18).trim_end());
    let run = |id, command: &str| call(id, "execute_command", json!({ "command": command }));
    chat.asks(vec![run("c1", &long), run("c2", "sh change.sh")]);
    chat.runs("c1", |_| {}, "done", End::Done);
    chat.runs("c2", |_| {}, "done", End::Done);
    let slim = async |call| {
        let id = chat.event_of(call).await;
        let window = chat.get("/window").await;
        let shown = window["shown"].as_array().unwrap();
        let slim = shown.iter().find(|event| event[0] == id).unwrap();
        slim[10].as_str().unwrap().to_owned()
    };
    assert_eq!(slim("c1").await, format!("{}…", &long[..72]));
    assert_eq!(slim("c2").await, "sh change.sh");
    // Everywhere else it is whole.
    let id = chat.event_of("c1").await;
    let about = chat.get(&format!("/events/{id}")).await;
    assert_eq!(about["event"]["label"], long);
}

#[tokio::test]
async fn events_are_listed_and_found_by_what_they_are() {
    let chat = worked().await;
    let list = async |filter: Value, more: &str| {
        let filter = filter
            .to_string()
            .replace('"', "%22")
            .replace('{', "%7B")
            .replace('}', "%7D");
        chat.get(&format!("/events?filter={filter}{more}")).await
    };
    let names = |list: &Value| -> Vec<String> {
        let events = list["events"].as_array().unwrap().iter();
        events
            .map(|event| event["label"].as_str().unwrap().to_owned())
            .collect()
    };
    let calls = list(json!({"kinds": ["tool"]}), "").await;
    assert_eq!(names(&calls), ["a.txt", "sh change.sh", "npm test"]);
    assert_eq!(calls["next"], Value::Null);
    let first = list(json!({"kinds": ["tool"]}), "&limit=1").await;
    assert_eq!(names(&first), ["a.txt"]);
    let after = format!("&limit=9&after={}", first["next"]);
    let rest = list(json!({"kinds": ["tool"]}), &after).await;
    assert_eq!(names(&rest), ["sh change.sh", "npm test"]);
    let before = format!("&limit=1&before={}", chat.event_of("c3").await);
    let last = list(json!({"kinds": ["tool"]}), &before).await;
    assert_eq!(names(&last), ["sh change.sh"]);
    let before = format!("&limit=9&before={}", last["next"]);
    let rest = list(json!({"kinds": ["tool"]}), &before).await;
    assert_eq!(names(&rest), ["a.txt"]);
    assert_eq!(rest["next"], Value::Null);

    let failed = chat
        .get("/jump?to=previous&filter=%7B%22states%22:[%22failed%22]%7D")
        .await;
    assert_eq!(failed["id"], chat.event_of("c3").await);
    let first = chat.get("/jump?to=here&time=0").await;
    assert_eq!(first, Value::Null);
    let last = chat.get("/jump?to=here").await;
    assert!(last["id"].as_i64().unwrap() > 0);
    // From the end, the last one counts too, and from the beginning the first.
    let count = chat.get("").await["summary"]["events"].as_i64().unwrap();
    for from in [String::new(), format!("&from={}", count + 1)] {
        let found = chat.get(&format!("/jump?to=previous{from}")).await;
        assert_eq!(found["id"], count, "{from}");
    }
    for from in ["", "&from=0", "&time=0"] {
        let found = chat.get(&format!("/jump?to=next{from}")).await;
        assert_eq!(found["id"], 1, "{from}");
    }
    assert_eq!(chat.get("/jump?to=previous&time=0").await, Value::Null);
    // The turn went on after the call that failed, and the command says the same as its call.
    let failed = chat.event_of("c3").await;
    for from in ["next_failure", "previous_failure", "next_failure&from=1"] {
        let found = chat.get(&format!("/jump?to={from}")).await;
        assert_eq!(found["id"], failed, "{from}");
    }
    for from in ["next_failure&from", "previous_failure&from"] {
        let found = chat.get(&format!("/jump?to={from}={failed}")).await;
        assert_eq!(found, Value::Null, "{from}");
    }
    assert_eq!(chat.get("/find?of=nothing").await, Value::Null);

    let take = chat.take.as_str();
    for wrong in [
        "/events?filter=%7B%22kinds%22:7%7D",
        "/events?filter=no",
        "/jump?to=sideways",
    ] {
        let (status, said) = chat.asked(Some("secret"), take, wrong).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}: {said}");
    }
    // A letter that no text of the chat has, and no id.
    let nothing = "/events?filter=%7B%22text%22:%22look%5Cu0000%22%7D";
    assert_eq!(chat.get(nothing).await["events"], json!([]));
    let (status, said) = chat.asked(Some("secret"), "tk_%00", "").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{said}");
    for none in [
        "/events/999",
        "/trail/999",
        "/requests/999",
        "/requests/1",
        "/events/999/change?path=a",
    ] {
        let (status, said) = chat.asked(Some("secret"), take, none).await;
        assert_eq!(
            (status, &said["error"]),
            (StatusCode::NOT_FOUND, &json!("event_not_found")),
            "{none}"
        );
    }
}

#[tokio::test]
async fn a_call_is_told_with_what_it_was_part_of_and_what_it_changed() {
    let chat = worked().await;
    let call = chat.event_of("c2").await;
    let said = chat.get(&format!("/events/{call}")).await;
    assert_eq!(said["event"]["name"], "execute_command");
    assert_eq!(said["input"]["value"], json!({"command": "sh change.sh"}));
    assert_eq!(said["output"]["text"], "done");
    assert_eq!(said["output"]["is_error"], false);
    let led = said["led"].as_array().unwrap();
    // The request that asked for it, and the turn.
    assert_eq!(
        led.iter()
            .map(|event| event["kind"].clone())
            .collect::<Vec<_>>(),
        ["request", "turn", "message"]
    );
    assert_eq!(led[1]["label"], "fix the total");
    let files = said["files"].as_array().unwrap();
    let files: Vec<_> = files
        .iter()
        .map(|file| json!([file["path"], file["what"]]))
        .collect();
    assert_eq!(
        json!(files),
        json!([
            [".env", "added"],
            ["a.txt", "changed"],
            ["b.txt", "deleted"],
            ["new.txt", "added"],
            ["run.sh", "permissions"],
        ])
    );
    assert_eq!(said["files_count"], 5);
    assert!(!said.to_string().contains("not for the page"));

    let turn = led[1]["id"].as_i64().unwrap();
    let said = chat.get(&format!("/events/{turn}")).await;
    assert_eq!(said["files_count"], 5);
    assert_eq!(said["files"][0]["times"], 1);
    let request = said["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["kind"] == "request");
    let request = request.unwrap()["id"].as_i64().unwrap();
    let said = chat.get(&format!("/events/{request}")).await;
    assert_eq!(said["request"]["cost"], 7);
    assert_eq!(said["message"][0]["text"], "I look first.");
}

#[tokio::test]
async fn long_texts_come_whole_only_when_asked_for() {
    let mut chat = Recorded::new().await;
    chat.begin("read all of it");
    let long = "é".repeat(50_000);
    chat.asks(vec![call(
        "c1",
        "read_file",
        json!({"path": "a.txt", "why": long}),
    )]);
    chat.runs("c1", |_| {}, &long, End::Done);
    chat.end();
    let id = chat.event_of("c1").await;
    let said = chat.get(&format!("/events/{id}")).await;
    assert_eq!(said["output"]["bytes"], 100_000);
    let text = said["output"]["text"].as_str().unwrap();
    assert!(text.len() <= 64 * 1024 && text.len() > 64 * 1024 - 4);
    assert_eq!(said["input"]["value"], Value::Null);
    assert!(
        said["input"]["text"]
            .as_str()
            .unwrap()
            .starts_with("{\"path\":\"a.txt\"")
    );
    let said = chat.get(&format!("/events/{id}?whole=true")).await;
    assert_eq!(said["output"]["text"].as_str().unwrap(), long);
    assert_eq!(said["input"]["value"]["why"].as_str().unwrap(), long);
}

#[tokio::test]
async fn a_change_is_shown_as_the_changes_panel_shows_it() {
    let chat = worked().await;
    let call = chat.event_of("c2").await;
    let said = chat.get(&format!("/events/{call}")).await;
    let change = said["files"][0]["event"].as_i64().unwrap();
    let of = async |path: &str| {
        chat.get(&format!("/events/{change}/change?path={path}"))
            .await
    };
    let lines = |said: &Value| -> Vec<String> {
        let hunks = said["file"]["hunks"].as_array().unwrap().iter();
        let lines = hunks.flat_map(|hunk| hunk["lines"].as_array().unwrap());
        lines
            .map(|line| line.as_str().unwrap().to_owned())
            .collect()
    };
    let said = of("a.txt").await;
    assert_eq!(lines(&said), [" one", "-two", "+2", " three"]);
    assert_eq!(said["is_whole"], true);
    // Nothing of it can be taken back from here.
    assert_eq!(said["file"]["shown"], Value::Null);
    assert_eq!(lines(&of("b.txt").await), ["-to be deleted"]);
    assert_eq!(lines(&of("new.txt").await), ["+new"]);
    assert_eq!(said["why"], Value::Null);
    let said = of(".env").await;
    assert_eq!(
        (&said["unknown"], &said["file"]),
        (&json!("private"), &Value::Null)
    );
    let why = said["why"].as_str().unwrap();
    assert!(why.contains("can hold credentials"), "{why}");
    let said = of("run.sh").await;
    assert_eq!(said["modes"], json!([0o644, 0o755]));
    let gone = format!("/events/{change}/change?path=other.txt");
    let (status, _) = chat.asked(Some("secret"), chat.take.as_str(), &gone).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_credential_is_left_out_wherever_it_was_said() {
    let mut chat = Recorded::new().await;
    // Made up, in the form of a real one.
    let secret = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
    chat.begin("use the key");
    let command = json!({"command": format!("curl -H 'Authorization: token {secret}' x")});
    chat.asks(vec![call("c1", "execute_command", command)]);
    let settings = format!("name = one\nkey = {secret}\n");
    let work = |chat: &Recorded| chat.write("settings.txt", &settings);
    chat.runs("c1", work, &format!("it is {secret}"), End::Done);
    chat.asks(vec![Block::text(format!("I used {secret}."))]);
    chat.end();
    let id = chat.event_of("c1").await;
    let said = chat.get(&format!("/events/{id}")).await;
    let change = said["files"][0]["event"].as_i64().unwrap();
    let file = chat
        .get(&format!("/events/{change}/change?path=settings.txt"))
        .await;
    assert_eq!(file["is_whole"], false);
    assert!(file.to_string().contains("+name = one"), "{file}");
    let requests = chat
        .get("/events?filter=%7B%22kinds%22:[%22request%22]%7D")
        .await;
    let last = requests["events"][1]["id"].as_i64().unwrap();
    for rest in [
        String::new(),
        "/events".to_owned(),
        format!("/events/{id}?whole=true"),
        format!("/events/{last}?whole=true"),
        format!("/events/{change}/change?path=settings.txt"),
        format!("/requests/{last}"),
        format!("/requests/{last}/messages"),
        format!("/requests/{last}/messages?whole=true&from=1&limit=5"),
        format!("/trail/{id}"),
        "/findings".to_owned(),
        "/profile".to_owned(),
    ] {
        let said = chat.get(&rest).await.to_string();
        assert!(!said.contains(&secret), "{rest}: {said}");
    }
}

#[tokio::test]
async fn a_request_is_told_with_what_it_carried_and_what_was_new_in_it() {
    let chat = worked().await;
    let requests = chat
        .get("/events?filter=%7B%22kinds%22:[%22request%22]%7D")
        .await;
    let ids: Vec<i64> = requests["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids.len(), 4);
    let first = chat.get(&format!("/requests/{}", ids[0])).await;
    assert_eq!(
        (&first["messages"], &first["against"]),
        (&json!(1), &Value::Null)
    );
    let second = chat.get(&format!("/requests/{}", ids[1])).await;
    assert_eq!(second["is_recorded"], true);
    assert_eq!(second["messages"], 3);
    assert_eq!(second["against"]["id"], ids[0]);
    assert_eq!(second["difference"]["added"].as_array().unwrap().len(), 2);
    let whole = chat
        .get(&format!("/requests/{}?against={}", ids[3], ids[0]))
        .await;
    assert_eq!(whole["difference"]["added"].as_array().unwrap().len(), 6);

    let page = chat
        .get(&format!("/requests/{}/messages?from=1&limit=1", ids[1]))
        .await;
    assert_eq!(page["count"], 3);
    let messages = page["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["place"], 1);
    assert!(messages[0].to_string().contains("I look first."));
}

#[tokio::test]
async fn a_failure_is_traced_and_found_and_the_time_is_accounted_for() {
    let chat = worked().await;
    let failed = chat.event_of("c3").await;
    let trail = chat.get(&format!("/trail/{failed}")).await;
    let led = trail["led"].as_array().unwrap();
    assert_eq!(led.last().unwrap()["label"], "fix the total");
    // What changed before it in the turn, by a call that ended well.
    let suspects = &trail["suspects"];
    assert_eq!(suspects["has_passed"], false);
    assert_eq!(suspects["count"], 5, "{suspects}");

    let mut findings = chat.get("/findings").await;
    while findings["is_behind"] == json!(true) {
        findings = chat.get("/findings").await;
    }
    let wrong: Vec<_> = findings["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| (it["event"].clone(), it["wrong"].clone()))
        .collect();
    assert_eq!(wrong, [(json!(failed), json!("check"))], "{findings}");
    assert_eq!(findings["events"][0]["id"], failed);

    let told = chat.get("/profile").await;
    let profile = &told["profile"];
    assert_eq!(profile["totals"]["cost"], 28);
    let steps = profile["path"]["steps"].as_array().unwrap();
    let named = told["steps"].as_array().unwrap();
    for step in steps {
        assert!(
            named.iter().any(|event| event[0] == step["event"]),
            "{step}"
        );
    }
    let (from, until) = (
        told["now"].as_u64().unwrap() + 1,
        told["now"].as_u64().unwrap() + 2,
    );
    let later = chat
        .get(&format!("/profile?from={from}&until={until}"))
        .await;
    assert_eq!(later["profile"]["busy"], 0);
}
