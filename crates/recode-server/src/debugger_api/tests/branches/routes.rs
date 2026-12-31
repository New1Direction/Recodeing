//! Who gets an answer, what a page is told while branches work, and what is said when something cannot be written.

use super::*;

#[tokio::test]
async fn only_the_owner_gets_near_the_branches_and_only_in_the_open_project() {
    let chat = went().await;
    chat.agent("says '' 1");
    let event = chat.event_of("c3").await;
    let id = chat.begins(event, json!({})).await;
    chat.ended(&id).await;
    let invitation =
        json!({ "label": "A friend", "role": "editor", "scope": "session", "ttl_secs": 600 });
    let (_, invited) = chat.posts("/api/shares", &invitation).await;
    let guest = invited["token"].as_str().unwrap();
    let take = chat.take.as_str();
    let of_chat = |rest: &str| format!("/api/debugger/threads/{take}/{rest}");
    let of_group = |rest: &str| format!("/api/debugger/branches/{id}{rest}");
    let routes = [
        ("GET", of_chat(&format!("fork/{event}"))),
        ("GET", of_chat("branches")),
        ("GET", of_chat("branches/live")),
        ("POST", of_chat("branches")),
        ("POST", of_group("/stop")),
        ("POST", of_group("/again")),
        ("DELETE", of_group("")),
        ("GET", of_group("/1/changes")),
        ("GET", of_group("/1/change?path=a.txt")),
        ("GET", of_group("/1/apply")),
        ("POST", of_group("/1/apply")),
    ];
    let ask = async |method: &str, route: &str, token: Option<&str>, origin: Option<&str>| {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let body = match route.rsplit('/').next().unwrap() {
            "branches" => json!({
                "event": event, "files": "then", "ceiling_micro_usd": 9, "is_agreed": true,
                "branches": [{ "instruction": "x" }],
            }),
            "again" => json!({ "branch": null, "how": "afresh", "is_agreed": true }),
            _ => json!({}),
        };
        let mut ask = chat
            .client
            .request(method, format!("{}{route}", chat.origin))
            .json(&body);
        if let Some(token) = token {
            ask = ask.bearer_auth(token);
        }
        if let Some(origin) = origin {
            ask = ask.header("Origin", origin);
        }
        ask.send().await.unwrap().status()
    };
    let own = Some(chat.origin.as_str());
    for (method, route) in &routes {
        for token in [None, Some("wrong"), Some(guest)] {
            let status = ask(method, route, token, own).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {route} {token:?}");
        }
        if *method != "GET" {
            for origin in [None, Some("http://example.com")] {
                let status = ask(method, route, Some("secret"), origin).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{method} {route} {origin:?}");
            }
        }
    }
    assert_eq!(chat.marked("started").lines().count(), 1);

    let other = chat.at("other");
    fs::create_dir(&other).unwrap();
    *chat.state.project_dir.write().unwrap() = other;
    for (method, route) in &routes {
        let status = ask(method, route, Some("secret"), own).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {route}");
    }
    assert_eq!(
        chat.asks_of("..%2Fbg_1", "stop", json!({})).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn the_chat_of_a_branch_opens_like_any_other_and_nothing_goes_back_in_it() {
    let mut chat = went().await;
    chat.agent("waits_for go; says 'done' 1");
    let event = chat.event_of("c3").await;
    let id = chat.begins(event, json!({})).await;
    let working = |group: &Value| states(group) == ["working"];
    let group = chat.until(&id, "it works", working).await;
    let take = group["branches"][0]["take"].as_str().unwrap().to_owned();

    // The agent's own process records what it does, as this test does here.
    let main = std::mem::replace(&mut chat.take, TakeId::parse(&take).unwrap());
    let folder = recode_debugger::folder(&chat.store, &chat.take).unwrap();
    let own = PathBuf::from(group["branches"][0]["folder"].as_str().unwrap());
    let trace = Trace::open(&folder, &chat.take, &own).unwrap();
    let trace = std::mem::replace(&mut chat.trace, trace);
    chat.sent = 0;
    chat.begin("go on");
    for name in ["d1", "d2"] {
        chat.asks(vec![call(
            name,
            "execute_command",
            json!({ "command": "npm test" }),
        )]);
        chat.runs(name, |_| {}, "failed", End::Failed);
    }
    chat.asks(vec![call("d3", "read_file", json!({ "path": "a.txt" }))]);
    chat.starts("d3");
    let (branch, _) = (std::mem::replace(&mut chat.take, main), trace);
    let reads = |group: &Value| group["branches"][0]["doing"]["label"] == "a.txt";
    let group = chat.until(&id, "it reads", reads).await;
    let doing = json!({ "kind": "tool", "name": "read_file", "label": "a.txt" });
    assert_eq!(group["branches"][0]["doing"], doing);
    let totals = json!({
        "input": 300, "output": 60, "cache_read": null, "cache_write": null, "reasoning": null, "requests": 3,
        "calls": 3, "failures": 2, "repeated": 1, "cost_micro_usd": 21, "peak_bytes": null, "cpu_ms": null,
    });
    assert_eq!(group["branches"][0]["totals"], totals);
    assert_eq!(group["spent_micro_usd"], 21);

    let (status, said) = chat.asked(Some("secret"), branch.as_str(), "").await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(said["is_branch"], true, "{said}");
    assert_eq!(chat.get("").await["is_branch"], false);
    for route in ["/events", "/profile", "/findings", "/window?from=0&until=1"] {
        let (status, said) = chat.asked(Some("secret"), branch.as_str(), route).await;
        assert_eq!(status, StatusCode::OK, "{route}: {said}");
    }
    for route in ["/moment/1", "/moment/1/file?path=a.txt", "/fork/1"] {
        let (status, said) = chat.asked(Some("secret"), branch.as_str(), route).await;
        assert_eq!(
            (status, &said["error"]),
            (StatusCode::CONFLICT, &json!("of_a_branch")),
            "{route}"
        );
    }
    let body = json!({
        "event": 1, "files": "now", "ceiling_micro_usd": 9, "is_agreed": true, "branches": [{ "instruction": "x" }],
    });
    for (route, body) in [("moment/1/restore", json!({})), ("branches", body)] {
        let (status, said) = chat
            .posts(&format!("/api/debugger/threads/{branch}/{route}"), &body)
            .await;
        assert_eq!(
            (status, &said["error"]),
            (StatusCode::CONFLICT, &json!("of_a_branch")),
            "{route}"
        );
    }
    chat.mark("go");
    let group = chat.ended(&id).await;
    // What the chat says counts, and not what its agent said last.
    assert_eq!(group["branches"][0]["totals"]["requests"], 3);
    assert_eq!(group["spent_micro_usd"], 21);
    // Also when it is over, and for another project as little as before.
    assert_eq!(
        chat.asked(Some("secret"), branch.as_str(), "").await.0,
        StatusCode::OK
    );
    let other = chat.at("other");
    fs::create_dir(&other).unwrap();
    *chat.state.project_dir.write().unwrap() = other;
    assert_eq!(
        chat.asked(Some("secret"), branch.as_str(), "").await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_page_is_told_of_the_groups_that_changed() {
    let chat = went().await;
    chat.agent("waits_for go; says 'done' 1");
    let event = chat.event_of("c3").await;
    let quiet = chat.begins(event, json!({ "branches": many(1) })).await;
    chat.until(&quiet, "it works", |_| chat.agents() == 1).await;
    let mut page = Page::of(&chat, "branches/live").await;
    let first = page.next().await;
    assert_eq!(first["groups"].as_array().unwrap().len(), 1, "{first}");
    let begun = tokio::time::Instant::now();
    let id = chat
        .begins(event, json!({ "branches": many(12), "at_once": 3 }))
        .await;
    chat.mark("go");
    let (mut count, mut last, mut quiet_ended) = (0, Value::Null, false);
    while !quiet_ended || last["state"] != "done" {
        let news = page.next().await;
        count += 1;
        let groups = news["groups"].as_array().unwrap();
        assert!(!groups.is_empty());
        for group in groups {
            match group["id"] == json!(id) {
                true => last = group.clone(),
                false => quiet_ended |= group["state"] == "done",
            }
        }
    }
    assert_eq!(states(&last), ["done"; 12]);
    assert_eq!(last, chat.group(&id).await);
    let most = begun.elapsed().as_secs_f64() * 4.0 + 1.0;
    assert!(
        f64::from(count) <= most,
        "{count} messages in {:?}",
        begun.elapsed()
    );
    // A chat without branches says so at once.
    let other = new_take(&chat.store, &chat.project);
    let address = format!("/api/debugger/threads/{other}/branches/live");
    let mut page = Page::at(&chat, &address).await;
    assert_eq!(page.next().await, json!({ "groups": [] }));
}

/// Takes the right to write in `folder` away, or gives it back.
pub(super) fn close(folder: &Path, is_closed: bool) {
    let mode = if is_closed { 0o500 } else { 0o700 };
    fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
}

#[tokio::test]
async fn what_cannot_be_written_ends_with_a_sentence() {
    let chat = went().await;
    chat.agent("[ $n = 1 ] && [ -e \"$marks/close\" ] && chmod 500 ../..; says 'done' 1");
    let event = chat.event_of("c3").await;

    // No group.
    fs::create_dir(chat.data().join("branches")).unwrap();
    close(&chat.data().join("branches"), true);
    let (status, said) = chat.branches(event, json!({})).await;
    close(&chat.data().join("branches"), false);
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::INTERNAL_SERVER_ERROR, &json!("branch_failed")),
        "{said}"
    );
    assert!(said["message"].as_str().unwrap().ends_with('.'), "{said}");
    assert_eq!(chat.groups().await.len(), 0);

    // No store.
    let id = chat.begins(event, json!({})).await;
    assert_eq!(chat.ended(&id).await["state"], "done");
    let stores = fs::read_dir(chat.data().join("checkpoints")).unwrap();
    let mut stores = stores
        .map(|it| it.unwrap().path())
        .filter(|path| path.is_dir());
    let store = stores.next().unwrap();
    close(&store, true);
    let id = chat.begins(event, json!({ "branches": many(2) })).await;
    let group = chat.ended(&id).await;
    close(&store, false);
    assert_eq!(
        (&group["state"], states(&group)),
        (&json!("failed"), vec!["failed"; 2]),
        "{group}"
    );
    assert!(group["error"].as_str().unwrap().len() > 20, "{group}");
    assert_eq!(group["spent_micro_usd"], 0);

    // After the first branch nothing can be written down any more, so the second one does not begin.
    chat.mark("close");
    let before = chat.marked("started").lines().count();
    let id = chat
        .begins(event, json!({ "branches": many(2), "at_once": 1 }))
        .await;
    let group = chat.ended(&id).await;
    assert_eq!(group["branches"][1]["state"], "failed", "{group}");
    assert!(
        group["branches"][1]["error"]
            .as_str()
            .unwrap()
            .contains("written down"),
        "{group}"
    );
    assert_eq!(chat.marked("started").lines().count(), before + 1);
    assert_eq!(
        chat.group(&id).await,
        group,
        "it is known here for as long as the dashboard goes on"
    );
    close(&chat.folder_of(&id), false);
}
