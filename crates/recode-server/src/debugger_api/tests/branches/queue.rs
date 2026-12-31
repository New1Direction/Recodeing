//! A few at a time, each for itself, within one limit, and gone when somebody stops them.

use super::*;

#[tokio::test]
async fn thirty_branches_work_a_few_at_a_time() {
    let mut chat = went().await;
    // The first three wait until they are seen at work together.
    chat.agent(
        r#"[ $n -gt 3 ] || waits_for together; sleep 0.2; printf '%s\n' "$said" > a.txt; says "I am $n" 100"#,
    );
    let event = chat.event_of("c3").await;
    let was = chat.copied("before");
    let id = chat
        .begins(
            event,
            json!({ "branches": many(30), "at_once": 3, "ceiling_micro_usd": 1_000_003 }),
        )
        .await;
    let (mut most, mut most_shown, mut shares) = (0, 0, 0);
    let begun = tokio::time::Instant::now();
    let group = loop {
        let group = chat.group(&id).await;
        most = most.max(chat.agents());
        if most == 3 {
            chat.mark("together");
        }
        assert!(begun.elapsed() < PATIENCE * 3, "{most} at once: {group}");
        let at_work = |branch: &&Value| {
            matches!(
                branch["state"].as_str(),
                Some("preparing" | "working" | "checking")
            )
        };
        let branches = group["branches"].as_array().unwrap();
        most_shown = most_shown.max(branches.iter().filter(at_work).count());
        // What those may spend whose agents are at work, and what the others did.
        let can_spend = |branch: &Value| at_work(&branch) && branch["is_made"] == false;
        let held = branches.iter().map(|branch| match can_spend(branch) {
            true => branch["limit_micro_usd"].as_u64().unwrap(),
            false if branch["state"] == "waiting" => 0,
            false => 100,
        });
        shares = shares.max(held.sum::<u64>());
        if group["state"] == "done" {
            break group;
        }
        assert!(
            matches!(group["state"].as_str(), Some("preparing" | "working")),
            "{group}"
        );
    };
    assert_eq!(states(&group), ["done"; 30]);
    assert_eq!(most, 3, "agents at the same time");
    assert_eq!(most_shown, 3);
    assert!(shares <= 1_000_003, "{shares}");
    assert_eq!(group["spent_micro_usd"], 3_000);
    assert_eq!(group["has_unknown_cost"], false);
    for (n, branch) in (1..).zip(group["branches"].as_array().unwrap()) {
        assert_eq!(branch["said"], format!("I am {n}"));
        assert_eq!(branch["files"]["paths"], json!(["a.txt"]), "{branch}");
        assert_eq!(branch["folder"], Value::Null);
    }
    // Nobody saw what the others wrote into the same file, and the project has none of it.
    assert_same(&was, &chat.copied("after"), "the project");
    assert_eq!(chat.marked("started").lines().count(), 30);
    let folder = chat.folder_of(&id);
    let left = || {
        fs::read_dir(&folder)
            .unwrap()
            .map(|it| it.unwrap().file_name().into_string().unwrap())
    };
    while left().any(|name| name.contains("gone")) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut left: Vec<String> = left().collect();
    left.sort();
    assert_eq!(left, ["group.before.json", "group.json", "lock"]);
    chat.works("c9", "true").await;
}

#[tokio::test]
async fn two_branches_do_not_see_each_other() {
    let chat = went().await;
    // Both write the same file, wait for each other, and read it again.
    let script = r#"printf 'by %s\n' "$n" > a.txt; printf 'by %s\n' "$n" > new-$n; : > "$marks/wrote $n"
        waits_for "wrote $((3 - n))"; cat a.txt > "$marks/read $n"; ls > "$marks/list $n"; cat ../../start/*/a.txt > "$marks/start $n"
        says '' 1"#;
    chat.agent(script);
    let event = chat.event_of("c3").await;
    let was = chat.copied("before");
    let id = chat.begins(event, json!({ "branches": many(2) })).await;
    let group = chat.ended(&id).await;
    assert_eq!(states(&group), ["done"; 2], "{group}");
    for n in [1, 2] {
        assert_eq!(chat.marked(&format!("read {n}")), format!("by {n}\n"));
        let list = chat.marked(&format!("list {n}"));
        assert!(list.contains(&format!("new-{n}")) && !list.contains(&format!("new-{}", 3 - n)));
        assert_eq!(chat.marked(&format!("start {n}")), "one\n2\nthree\n");
    }
    assert_same(&was, &chat.copied("after"), "the project");
}

#[tokio::test]
async fn nothing_starts_before_the_person_agreed() {
    let chat = went().await;
    chat.agent("says '' 1");
    let event = chat.event_of("c3").await;
    for agreed in [json!(false), Value::Null, json!("yes")] {
        let (status, said) = chat.branches(event, json!({ "is_agreed": agreed })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{said}");
    }
    let (_, said) = chat.branches(event, json!({ "is_agreed": false })).await;
    assert_eq!(said["error"], "not_agreed");
    for wrong in [
        json!({ "branches": [] }),
        json!({ "branches": many(31) }),
        json!({ "at_once": 0 }),
        json!({ "ceiling_micro_usd": 0 }),
        json!({ "branches": [{ "instruction": " " }] }),
        json!({ "branches": [{ "instruction": "x", "model": "none" }] }),
        json!({ "branches": [{ "instruction": "x", "effort": "huge" }] }),
        json!({ "branches": [{ "instruction": "x", "without": ["--all"] }] }),
        json!({ "branches": [{ "instruction": "x", "wihtout": ["read_file"] }] }),
        json!({ "agreed": true }),
    ] {
        let (status, said) = chat.branches(event, wrong.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}: {said}");
        assert_eq!(said["error"], "bad_request", "{wrong}");
    }
    assert_eq!(chat.groups().await, [json!(null); 0]);
    assert!(!chat.data().join("branches").exists());
    assert_eq!(chat.marked("started"), "");
}

#[tokio::test]
async fn an_agent_is_told_what_the_person_chose_and_may_not_do_more() {
    let chat = went().await;
    chat.agent("says '' 1");
    let event = chat.event_of("c3").await;
    let branches = json!([
        { "instruction": "-x is no option" },
        { "instruction": "two", "model": "openai/some-model", "effort": "HIGH", "without": ["web_search", "read_file"] },
    ]);
    let more = json!({ "branches": branches, "ceiling_micro_usd": 1_000, "at_once": 1 });
    let id = chat.begins(event, more).await;
    let group = chat.ended(&id).await;
    let take = |n: usize| group["branches"][n]["take"].as_str().unwrap().to_owned();
    let access = "--gate\nworkspace\n--booth\nrequired\n--booth-network\ndeny\n--no-push";
    let first = format!(
        "--resume\n{}\n--stream-json\n--prompt=-x is no option\n--max-cost\n0.000500\n{access}\n--provider\nmock\n--model\none\n",
        take(0)
    );
    assert_eq!(chat.marked("arguments of 1"), first);
    let second = format!(
        "--resume\n{}\n--stream-json\n--prompt=two\n--max-cost\n0.000999\n{access}\n--provider\nopenai\n--model\nsome-model\n\
         --effort\nhigh\n--without-tools\nweb_search,read_file\n",
        take(1)
    );
    assert_eq!(chat.marked("arguments of 2"), second);
    assert_eq!(group["branches"][0]["name"], "Branch 1");
    assert_eq!(group["branches"][0]["model"], "mock/one");
}

#[tokio::test]
async fn one_that_nobody_knows_the_cost_of_counts_with_its_whole_limit() {
    let chat = went().await;
    chat.agent("[ $n = 1 ] && says '' null || says '' 10");
    let event = chat.event_of("c3").await;
    let more = json!({ "branches": many(3), "ceiling_micro_usd": 900, "at_once": 1 });
    let id = chat.begins(event, more).await;
    let group = chat.ended(&id).await;
    let limit = |n: usize| group["branches"][n]["limit_micro_usd"].as_u64().unwrap();
    assert_eq!((limit(0), limit(1), limit(2)), (300, 300, 590), "{group}");
    assert_eq!(group["spent_micro_usd"], 320);
    assert_eq!(group["has_unknown_cost"], true);
}

#[tokio::test]
async fn a_stopped_branch_leaves_no_process_and_the_others_go_on() {
    let chat = went().await;
    chat.agent(
        r#"printf 'half\n' > half.txt; starts_child; : > "$marks/at work $n"
        waits_for go; kill -9 $!; says 'done' 7"#,
    );
    let event = chat.event_of("c3").await;
    let id = chat
        .begins(event, json!({ "branches": many(4), "at_once": 3 }))
        .await;
    for n in 1..=3 {
        chat.until(&id, "it works", |_| {
            chat.at("marks").join(format!("at work {n}")).exists()
        })
        .await;
    }
    let of = |n: usize| {
        let (agent, child) = (format!("--prompt=try {n}"), format!("child.sh of {n}"));
        let is_own = |line: &&String| line.contains(&agent) || line.contains(&child);
        chat.processes().iter().filter(is_own).count()
    };
    assert_eq!([of(1), of(2), of(3)], [2; 3], "{:#?}", chat.processes());
    let (status, group) = chat.asks_of(&id, "stop", json!({ "branch": 2 })).await;
    assert_eq!(status, StatusCode::OK, "{group}");
    // The answer does not wait long for the end, and the child does not listen.
    let is_stopped = |group: &Value| group["branches"][1]["state"] == "stopped";
    chat.until(&id, "it stops", is_stopped).await;
    assert_eq!([of(1), of(2), of(3)], [2, 0, 2], "{:#?}", chat.processes());
    // One that waits is stopped before it starts. The place of the other one is free now, so it may be at work.
    chat.mark("go");
    let group = chat.ended(&id).await;
    assert_eq!(states(&group), ["done", "stopped", "done", "done"]);
    // What it made until then is kept, and its folder too, so that it can go on.
    let stopped = &group["branches"][1];
    assert_eq!(stopped["files"]["paths"], json!(["half.txt"]), "{stopped}");
    assert!(
        Path::new(stopped["folder"].as_str().unwrap())
            .join("half.txt")
            .exists()
    );
    assert_eq!(group["state"], "stopped");
    assert_eq!(chat.processes(), [""; 0]);
}

#[tokio::test]
async fn a_whole_group_can_be_stopped() {
    let chat = went().await;
    chat.agent("waits_for never");
    let event = chat.event_of("c3").await;
    let id = chat
        .begins(event, json!({ "branches": many(5), "at_once": 2 }))
        .await;
    let two = |_: &Value| chat.marked("started").lines().count() == 2;
    chat.until(&id, "two work", two).await;
    let (status, group) = chat.asks_of(&id, "stop", json!({ "branch": null })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(states(&group), ["stopped"; 5], "{group}");
    assert_eq!(group["state"], "stopped");
    assert_eq!(chat.processes(), [""; 0]);
    assert_eq!(chat.state.debugger.branches.count(), 0);
    // Two were at work. Nobody knows what those cost, and the others cost nothing.
    assert_eq!(chat.marked("started").lines().count(), 2);
    let (status, _) = chat.asks_of(&id, "stop", json!({ "branch": 9 })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_group_waits_for_room_and_says_so() {
    let chat = went().await;
    chat.agent("says '' 1");
    let event = chat.event_of("c3").await;
    let branches = &chat.state.debugger.branches;
    for what in ["memory", "disk"] {
        branches.is_short_of(Some(what));
        let id = chat.begins(event, json!({})).await;
        let group = chat.until(&id, what, |group| group["waits"] == what).await;
        assert_eq!(states(&group), ["waiting"]);
        assert_eq!(chat.agents(), 0);
        branches.is_short_of(None);
        let group = chat.ended(&id).await;
        assert_eq!(
            (&group["state"], &group["waits"]),
            (&json!("done"), &Value::Null)
        );
    }
    let places = Arc::clone(&chat.state.agent_run_semaphore);
    let all = u32::try_from(places.available_permits()).unwrap();
    let taken = places.acquire_many(all).await.unwrap();
    let id = chat.begins(event, json!({})).await;
    chat.until(&id, "room", |group| group["waits"] == "room")
        .await;
    drop(taken);
    assert_eq!(chat.ended(&id).await["state"], "done");
}

#[tokio::test]
async fn a_branch_that_takes_too_long_is_stopped_and_says_why() {
    let chat = went().await;
    chat.state
        .debugger
        .branches
        .works_at_most(Duration::from_millis(300));
    chat.agent("waits_for never");
    let event = chat.event_of("c3").await;
    let id = chat.begins(event, json!({})).await;
    let group = chat.ended(&id).await;
    let branch = &group["branches"][0];
    assert_eq!(branch["state"], "stopped");
    assert!(
        branch["error"]
            .as_str()
            .unwrap()
            .contains("the most for one branch"),
        "{branch}"
    );
    assert_eq!(chat.processes(), [""; 0]);
}

#[tokio::test]
async fn one_that_fails_says_why() {
    let chat = went().await;
    let script = r#"case $n in
        1) fails 'the model said no' 3 ;;
        2) echo 'first line' >&2; echo 'no such model' >&2; exit 2 ;;
        3) says 'all done' 4; sleep 1000 & ;;
        esac"#;
    chat.agent(script);
    let event = chat.event_of("c3").await;
    let id = chat.begins(event, json!({ "branches": many(3) })).await;
    let group = chat.ended(&id).await;
    assert_eq!(states(&group), ["failed", "failed", "done"], "{group}");
    let error = |n: usize| group["branches"][n]["error"].as_str().unwrap().to_owned();
    assert_eq!(error(0), "the model said no");
    assert_eq!(
        error(1),
        "The agent ended with status 2 before it was done. no such model"
    );
    assert_eq!(group["branches"][2]["error"], Value::Null);
    assert_eq!(group["spent_micro_usd"], 7);
    assert_eq!(chat.processes(), [""; 0]);
}
