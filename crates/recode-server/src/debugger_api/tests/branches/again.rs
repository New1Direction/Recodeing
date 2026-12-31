//! What is left when a dashboard ends or its files are damaged, and how branches go on then.

use super::*;
use std::io::{BufRead as _, BufReader, Lines};
use std::process::{Child, ChildStdout, Stdio};

/// Where the process below finds its project and says that it is a test's.
const OF_A_TEST: &str = "RECODE_TEST_DASHBOARD";

/// A dashboard in a process of its own, for a test that kills it. It does nothing when no test started it.
#[tokio::test]
#[ignore = "another test starts it"]
async fn a_dashboard_for_another_test() {
    let Some(root) = std::env::var_os(OF_A_TEST).map(PathBuf::from) else {
        return;
    };
    let (_state, origin, _server) =
        dashboard(&root, &root.canonicalize().unwrap().join("project")).await;
    println!("\n{OF_A_TEST} {origin}");
    // Nobody is left behind when the test itself ends early.
    tokio::time::sleep(PATIENCE * 2).await;
}

/// A dashboard on the same data in another process.
pub(super) struct Other {
    pub(super) process: Child,
    pub(super) origin: String,
    /// Stays open: what it starts says something too, and fails when nobody can hear it.
    _said: Lines<BufReader<ChildStdout>>,
}

impl Drop for Other {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Other {
    pub(super) fn of(chat: &Recorded) -> Self {
        let own = std::env::current_exe().unwrap();
        let name = "debugger_api::tests::branches::again::a_dashboard_for_another_test";
        let mut process = Command::new(own)
            .args(["--exact", name, "--ignored", "--nocapture"])
            .env(OF_A_TEST, chat.dir.path())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let origin = lines.find_map(|line| {
            let line = line.unwrap();
            line.strip_prefix(OF_A_TEST).map(|it| it.trim().to_owned())
        });
        Self {
            origin: origin.expect("it says where it is"),
            process,
            _said: lines,
        }
    }
}

#[tokio::test]
async fn a_killed_dashboard_leaves_no_agent_and_its_branches_go_on_in_another() {
    let mut chat = went().await;
    chat.agent(
        r#"[ -e "$marks/go" ] || { starts_child; printf 'half\n' > half-$n; : > "$marks/at work $n"; waits_for never; }
        printf 'whole\n' > whole-$n; says 'done' 5"#,
    );
    let event = chat.event_of("c3").await;
    let mut other = Other::of(&chat);
    let own = std::mem::replace(&mut chat.origin, other.origin.clone());
    let id = chat
        .begins(event, json!({ "branches": many(3), "at_once": 2 }))
        .await;
    let at_work = |n: u32| chat.at("marks").join(format!("at work {n}")).exists();
    chat.until(&id, "two work", |_| at_work(1) && at_work(2))
        .await;
    assert_eq!(chat.processes().len(), 4, "{:#?}", chat.processes());
    chat.spends(&chat.group(&id).await["branches"][0], Some(7));

    // This one sees the group and leaves it alone.
    chat.origin = own;
    let group = chat.group(&id).await;
    assert_eq!(states(&group), ["working", "working", "waiting"], "{group}");
    let again = json!({ "branch": null, "how": "afresh", "is_agreed": true });
    for (what, body) in [("stop", json!({ "branch": null })), ("again", again)] {
        let (status, said) = chat.asks_of(&id, what, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{what}: {said}");
        assert_eq!(said["error"], "still_working", "{what}");
    }
    assert_eq!(chat.deletes(&id).await.0, StatusCode::CONFLICT);
    assert_eq!(chat.processes().len(), 4);

    let killed = Command::new("kill")
        .args(["-9", &other.process.id().to_string()])
        .status();
    assert!(killed.unwrap().success());
    other.process.wait().unwrap();
    let begun = tokio::time::Instant::now();
    while !chat.processes().is_empty() {
        assert!(begun.elapsed() < PATIENCE, "{:#?}", chat.processes());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let is_over = |group: &Value| group["state"] != "working";
    let group = chat.until(&id, "nobody works on it", is_over).await;
    assert_eq!(states(&group), ["interrupted"; 3], "{group}");
    assert_eq!(group["state"], "interrupted");
    // What the chats say, although nobody saw how the two ended.
    assert_eq!(group["spent_micro_usd"], 7);
    assert_eq!(group["has_unknown_cost"], false);
    assert_eq!(
        chat.marked("started").lines().count(),
        2,
        "nothing begins by itself"
    );

    // Two have a folder and a chat to go on with, and the third one has not begun.
    chat.mark("go");
    let more = json!({ "branch": null, "how": "go_on", "ceiling_micro_usd": 5_000_000, "is_agreed": true });
    let (status, said) = chat.asks_of(&id, "again", more).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let after = chat.ended(&id).await;
    assert_eq!(states(&after), ["done"; 3], "{after}");
    for n in [0, 1] {
        assert_eq!(after["branches"][n]["take"], group["branches"][n]["take"]);
        let told = chat.marked(&format!("arguments of {}", n + 1));
        assert!(
            told.contains("--prompt=Go on from where you stopped.\n"),
            "{told}"
        );
        let paths = json!([format!("half-{}", n + 1), format!("whole-{}", n + 1)]);
        assert_eq!(after["branches"][n]["files"]["paths"], paths);
    }
    assert!(chat.marked("arguments of 3").contains("--prompt=try 3\n"));
    assert_eq!(after["branches"][2]["files"]["paths"], json!(["whole-3"]));
    // The chat of the first one knows what that costs, and has no other request.
    assert_eq!(after["spent_micro_usd"], 7 + 2 * 5);
    assert_eq!(chat.processes(), [""; 0]);
}

impl Recorded {
    pub(super) async fn deletes(&self, id: &str) -> (StatusCode, Value) {
        let address = format!("{}/api/debugger/branches/{id}", self.origin);
        let ask = self.client.delete(address).bearer_auth("secret");
        let answer = ask.header("Origin", &self.origin).send().await.unwrap();
        (answer.status(), answer.json().await.unwrap_or_default())
    }

    /// Ends the dashboard as somebody who asks for it does, and starts another one.
    async fn restarts(&mut self) {
        self.state.debugger.close().await;
        self.server.abort();
        let (state, origin, server) = dashboard(self.dir.path(), &self.project).await;
        (self.state, self.origin, self.server) = (state, origin, server);
    }
}

fn cut_in_half(file: &Path) {
    let whole = fs::read(file).unwrap();
    fs::write(file, &whole[..whole.len() / 2]).unwrap();
}

#[tokio::test]
async fn what_the_end_of_the_dashboard_interrupted_can_begin_afresh_also_with_a_damaged_file() {
    let mut chat = went().await;
    chat.agent("[ -e \"$marks/go\" ] || waits_for never; says 'done' 5");
    let event = chat.event_of("c3").await;
    let whole = chat
        .begins(
            event,
            json!({ "branches": many(1), "ceiling_micro_usd": 10 }),
        )
        .await;
    chat.until(&whole, "it works", |_| chat.agents() == 1).await;
    let id = chat
        .begins(event, json!({ "branches": many(3), "at_once": 1 }))
        .await;
    chat.until(&id, "it works", |_| chat.agents() == 2).await;
    chat.spends(&chat.group(&whole).await["branches"][0], None);
    chat.restarts().await;
    assert_eq!(chat.processes(), [""; 0]);
    for id in [&whole, &id] {
        let group = chat.group(id).await;
        assert_eq!(group["state"], "interrupted", "{group}");
        assert_eq!(group["error"], Value::Null);
    }

    cut_in_half(&chat.folder_of(&id).join("group.json"));
    let groups = chat.groups().await;
    assert_eq!(groups.len(), 2);
    let group = chat.group(&id).await;
    assert_eq!(states(&group).len(), 3, "{group}");
    assert_eq!(group["state"], "interrupted");
    assert!(
        group["error"].as_str().unwrap().contains("damaged"),
        "{group}"
    );
    chat.mark("go");
    let first = group["branches"][0]["take"].clone();
    let again =
        json!({ "branch": null, "how": "afresh", "ceiling_micro_usd": null, "is_agreed": true });
    let (status, said) = chat.asks_of(&id, "again", again.clone()).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let group = chat.ended(&id).await;
    assert_eq!(states(&group), ["done"; 3], "{group}");
    assert_eq!(group["error"], Value::Null);
    assert_ne!(group["branches"][0]["take"], first);
    let told = chat.marked("arguments of 1");
    assert!(told.contains("--prompt=try 1\n"), "{told}");

    // Nobody knows what the other one cost, so all of its limit counts as spent, and nothing can begin.
    assert_eq!(chat.group(&whole).await["spent_micro_usd"], 10);
    let (status, said) = chat.asks_of(&whole, "again", again).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::CONFLICT, &json!("limit_too_low")),
        "{said}"
    );
    assert_eq!(chat.group(&whole).await["state"], "interrupted");
    let unasked = json!({ "branch": 1, "how": "afresh", "ceiling_micro_usd": 1_000 });
    let (status, said) = chat.asks_of(&whole, "again", unasked).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::BAD_REQUEST, &json!("not_agreed"))
    );
}

#[tokio::test]
async fn a_file_that_nobody_can_read_hides_no_other_group() {
    let chat = went().await;
    chat.agent("says 'done' 5");
    let event = chat.event_of("c3").await;
    let mut ids = Vec::new();
    for _ in 0..4 {
        let id = chat.begins(event, json!({})).await;
        chat.ended(&id).await;
        ids.push(id);
    }
    for name in ["group.json", "group.before.json"] {
        cut_in_half(&chat.folder_of(&ids[1]).join(name));
        fs::write(chat.folder_of(&ids[2]).join(name), "\u{0}{").unwrap();
    }
    fs::create_dir(chat.data().join("branches/bg_none")).unwrap();
    fs::create_dir(chat.data().join("branches/something else")).unwrap();
    let groups = chat.groups().await;
    let shown: Vec<&str> = groups
        .iter()
        .map(|group| group["id"].as_str().unwrap())
        .collect();
    // The newest first. Of one nobody can say what it belongs to.
    assert_eq!(shown, [&ids[3], &ids[1], &ids[0]]);
    let damaged = &groups[1];
    assert_eq!(
        (&damaged["state"], &damaged["branches"]),
        (&json!("failed"), &json!([]))
    );
    assert!(damaged["error"].as_str().unwrap().contains("damaged"));
    let again = json!({ "branch": null, "how": "afresh", "is_agreed": true });
    assert_eq!(
        chat.asks_of(&ids[1], "again", again).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(chat.deletes(&ids[1]).await.0, StatusCode::OK);
    assert_eq!(chat.groups().await.len(), 2);
}

#[tokio::test]
async fn a_chat_with_a_cost_that_nobody_knows_cannot_go_on_but_begins_afresh() {
    let chat = went().await;
    chat.agent("[ -e \"$marks/go\" ] || waits_for never; says 'done' 5");
    let event = chat.event_of("c3").await;
    let id = chat.begins(event, json!({ "branches": many(2) })).await;
    chat.until(&id, "they work", |_| chat.agents() == 2).await;
    let group = chat.group(&id).await;
    chat.spends(&group["branches"][0], None);
    chat.asks_of(&id, "stop", json!({ "branch": null })).await;
    chat.ended(&id).await;
    chat.mark("go");
    for branch in [json!(1), Value::Null] {
        let body = json!({ "branch": branch, "how": "go_on", "is_agreed": true, "ceiling_micro_usd": 9_000_000 });
        let (status, said) = chat.asks_of(&id, "again", body).await;
        assert_eq!(
            (status, &said["error"]),
            (StatusCode::CONFLICT, &json!("cannot_go_on")),
            "{said}"
        );
    }
    assert_eq!(
        states(&chat.group(&id).await),
        ["stopped"; 2],
        "nothing of a refusal stays"
    );
    let folder = group["branches"][0]["folder"].as_str().unwrap();
    fs::write(Path::new(folder).join("old.txt"), "").unwrap();
    let body =
        json!({ "branch": 1, "how": "afresh", "is_agreed": true, "ceiling_micro_usd": 9_000_000 });
    assert_eq!(chat.asks_of(&id, "again", body).await.0, StatusCode::OK);
    let body = json!({ "branch": 2, "how": "go_on", "is_agreed": true });
    assert_eq!(chat.asks_of(&id, "again", body).await.0, StatusCode::OK);
    let after = chat.ended(&id).await;
    assert_eq!(states(&after), ["done"; 2], "{after}");
    assert_ne!(after["branches"][0]["take"], group["branches"][0]["take"]);
    assert_eq!(after["branches"][1]["take"], group["branches"][1]["take"]);
    assert_eq!(
        after["branches"][0]["files"]["changed"], 0,
        "nothing of the first try is there"
    );
    // One that is done has nothing to go on with, and can begin afresh.
    let body = json!({ "branch": 1, "how": "go_on", "is_agreed": true });
    assert_eq!(
        chat.asks_of(&id, "again", body).await.0,
        StatusCode::CONFLICT
    );
    let body = json!({ "branch": 1, "how": "afresh", "is_agreed": true });
    assert_eq!(chat.asks_of(&id, "again", body).await.0, StatusCode::OK);
    assert_eq!(states(&chat.ended(&id).await), ["done"; 2]);
}

#[tokio::test]
async fn a_deleted_group_leaves_only_its_chats() {
    let chat = went().await;
    chat.agent("printf 'x\\n' > made; [ $n = 2 ] && waits_for never; says 'done' 5");
    let event = chat.event_of("c3").await;
    let other = chat.begins(event, json!({})).await;
    chat.ended(&other).await;
    let id = chat.begins(event, json!({ "branches": many(2) })).await;
    chat.until(&id, "one works", |group| {
        states(group) == ["done", "working"]
    })
    .await;
    let (status, said) = chat.deletes(&id).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::CONFLICT, &json!("still_working"))
    );
    chat.asks_of(&id, "stop", json!({ "branch": 2 })).await;
    let group = chat.ended(&id).await;
    let store = fs::read_dir(chat.data().join("checkpoints")).unwrap();
    let mut stores = store
        .map(|it| it.unwrap().path())
        .filter(|path| path.is_dir());
    let store = stores.next().unwrap();
    let refs = || {
        git(
            &store,
            "git --git-dir=. for-each-ref --format='%(refname)' refs/branches",
        )
    };
    let of = |id: &str, names: &[&str]| -> String {
        names
            .iter()
            .map(|name| format!("refs/branches/{id}/{name}\n"))
            .collect()
    };
    let (ours, others) = (of(&id, &["1", "2", "start"]), of(&other, &["1", "start"]));
    for part in [&ours, &others] {
        assert!(refs().contains(part.as_str()), "{}", refs());
    }
    let (status, said) = chat.deletes(&id).await;
    assert_eq!(
        (status, &said["deleted"]),
        (StatusCode::OK, &json!(true)),
        "{said}"
    );
    assert_eq!(refs(), others);
    assert!(!chat.folder_of(&id).exists());
    assert_eq!(chat.groups().await.len(), 1);
    assert_eq!(chat.deletes(&id).await.0, StatusCode::NOT_FOUND);
    let take = TakeId::parse(group["branches"][0]["take"].as_str().unwrap()).unwrap();
    assert!(chat.store.find_take(&take).unwrap().is_some());
}

#[tokio::test]
async fn one_whose_check_was_stopped_has_only_that_check_when_it_goes_on() {
    let chat = went().await;
    if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
        eprintln!("skipped: this host cannot confine commands");
        return;
    }
    chat.agent("printf 'made\\n' > made.txt; says 'it is made' 70");
    let event = chat.event_of("c3").await;
    let go = chat.at("marks/go").display().to_string();
    let check =
        format!("printf 'x' >> made.txt; echo begun; [ -e '{go}' ] || sleep 30; cat made.txt");
    let id = chat
        .begins(event, json!({ "check": check, "ceiling_micro_usd": 100 }))
        .await;
    chat.until(&id, "it is checked", |group| states(group) == ["checking"])
        .await;
    let (_, group) = chat.asks_of(&id, "stop", json!({ "branch": null })).await;
    let stopped = &group["branches"][0];
    assert_eq!(
        (
            &stopped["state"],
            &stopped["is_made"],
            &stopped["verdict"]["state"]
        ),
        (&json!("stopped"), &json!(true), &json!("unknown")),
        "{stopped}"
    );
    chat.mark("go");
    // Not even what it has cost already is left for more, and nobody has to agree to nothing.
    let body =
        json!({ "branch": null, "how": "go_on", "is_agreed": false, "ceiling_micro_usd": 70 });
    let (status, said) = chat.asks_of(&id, "again", body).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let group = chat.ended(&id).await;
    let branch = &group["branches"][0];
    assert_eq!(
        chat.marked("started").lines().count(),
        1,
        "no agent was asked again"
    );
    assert_eq!(
        (
            &branch["state"],
            &branch["verdict"]["state"],
            &branch["said"],
            &branch["take"]
        ),
        (
            &json!("done"),
            &json!("passed"),
            &json!("it is made"),
            &stopped["take"]
        ),
        "{branch}"
    );
    assert_eq!(group["spent_micro_usd"], 70);
    // What the check did in the folder is not what the branch made.
    assert_eq!(branch["files"], stopped["files"]);
    let (_, change) = chat.of_branch(&id, "1/change?path=made.txt").await;
    let change = change.to_string();
    assert!(
        change.contains("+made") && !change.contains("+x"),
        "{change}"
    );
    assert_eq!(branch["folder"], Value::Null, "it is not needed any more");
    // To begin afresh has a price again.
    let body =
        json!({ "branch": 1, "how": "afresh", "is_agreed": false, "ceiling_micro_usd": 1_000 });
    let (status, said) = chat.asks_of(&id, "again", body).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::BAD_REQUEST, &json!("not_agreed"))
    );
}

#[tokio::test]
async fn one_that_failed_stays_so_when_its_check_is_stopped() {
    let chat = went().await;
    if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
        eprintln!("skipped: this host cannot confine commands");
        return;
    }
    chat.agent("printf 'half\\n' > made.txt; fails 'the model is gone' 7");
    let event = chat.event_of("c3").await;
    let id = chat.begins(event, json!({ "check": "sleep 30" })).await;
    chat.until(&id, "it is checked", |group| states(group) == ["checking"])
        .await;
    let (_, group) = chat.asks_of(&id, "stop", json!({ "branch": 1 })).await;
    let branch = &group["branches"][0];
    assert_eq!(
        (
            &branch["state"],
            &branch["is_made"],
            &branch["verdict"]["state"]
        ),
        (&json!("failed"), &json!(false), &json!("unknown")),
        "{branch}"
    );
    assert_eq!(branch["error"], "the model is gone");
}
