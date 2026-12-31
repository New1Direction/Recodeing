//! What the branches made, side by side. `git diff` between copies of their folders says whether it is told right.

use super::*;

/// Each branch does something else with the same files. A copy of its folder stays with the test.
const WORK: &str = r#"
    case $n in
    1) printf 'one\n2\nthree\nfour\n' > a.txt; rm new.txt; mkdir -p tests; printf 'a\nb\n' > tests/total.rs
       printf 'x\000y' > picture.bin; chmod 755 src/lib.rs ;;
    2) printf 'one\n2\n' > a.txt; printf 'KEY=1\n' > .env; git add -A; git commit -qm mine; printf 'more\n' >> run.sh ;;
    esac
    rm -rf "$marks/made $n"; cp -R -p . "$marks/made $n"; says 'done' 1"#;

fn told(list: &Value) -> Vec<String> {
    let files = list["files"].as_array().unwrap().iter();
    let one = |file: &Value| {
        let lines = |name: &str| {
            file[name]
                .as_u64()
                .map_or("-".to_owned(), |it| it.to_string())
        };
        let test = if file["is_test"] == true { " test" } else { "" };
        let (path, what) = (
            file["path"].as_str().unwrap(),
            file["what"].as_str().unwrap(),
        );
        format!(
            "{path} {what} +{} -{}{test}",
            lines("added"),
            lines("removed")
        )
    };
    files.map(one).collect()
}

impl Recorded {
    pub(super) async fn of_branch(&self, id: &str, rest: &str) -> (StatusCode, Value) {
        let address = format!("{}/api/debugger/branches/{id}/{rest}", self.origin);
        let ask = self.client.get(address).bearer_auth("secret");
        let answer = ask.send().await.unwrap();
        (answer.status(), answer.json().await.unwrap_or_default())
    }
}

#[tokio::test]
async fn what_the_branches_made_is_compared_when_their_folders_are_gone() {
    let chat = went().await;
    chat.agent(WORK);
    let event = chat.event_of("c3").await;
    let start = chat.copied("start");
    let id = chat.begins(event, json!({ "branches": many(2) })).await;
    let group = chat.ended(&id).await;
    assert_eq!(states(&group), ["done"; 2], "{group}");
    let first = &group["branches"][0];
    assert_eq!(first["folder"], Value::Null);
    let files = json!({
        "changed": 5, "added": 3, "removed": 1, "tests": ["tests/total.rs"], "missing": [],
        "paths": ["a.txt", "new.txt", "picture.bin", "src/lib.rs", "tests/total.rs"],
    });
    assert_eq!(first["files"], files, "{first}");
    assert_eq!(group["branches"][1]["files"]["missing"], json!([".env"]));

    let (status, list) = chat.of_branch(&id, "1/changes").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let made = [
        "a.txt changed +1 -0",
        "new.txt deleted +0 -1",
        "picture.bin added +- --",
        "src/lib.rs permissions +0 -0",
        "tests/total.rs added +2 -0 test",
    ];
    assert_eq!(told(&list), made);
    assert_eq!(list["count"], 5);
    let (_, list) = chat.of_branch(&id, "2/changes").await;
    assert_eq!(told(&list), ["a.txt changed +0 -1", "run.sh changed +1 -0"]);
    // From the second to the first, as another program finds it in the copies.
    let (_, list) = chat.of_branch(&id, "1/changes?against=2").await;
    let mut said = told(&list);
    let made = |n: u32| {
        let folder = chat.at("marks").join(format!("made {n}"));
        let _ = fs::remove_dir_all(folder.join(".git"));
        let _ = fs::remove_file(folder.join(".env"));
        folder
    };
    let count = format!(
        "git diff --no-index --numstat --no-renames '{}' '{}' || :",
        made(2).display(),
        made(1).display()
    );
    let count = git(&start, &count);
    let lines = count.lines().filter(|line| !line.starts_with("0\t0"));
    assert_eq!(
        lines.count(),
        said.iter().filter(|it| !it.contains("permissions")).count(),
        "{count}"
    );
    said.sort();
    assert_eq!(said[0], "a.txt changed +2 -0");
    assert_eq!(said.len(), 6);

    let (_, one) = chat.of_branch(&id, "1/change?path=a.txt").await;
    assert_eq!(
        (&one["path"], &one["unknown"]),
        (&json!("a.txt"), &Value::Null)
    );
    assert!(one["file"].to_string().contains("four"), "{one}");
    let (_, one) = chat.of_branch(&id, "1/change?path=a.txt&against=2").await;
    assert!(one["file"].to_string().contains("three"), "{one}");
    let (_, one) = chat.of_branch(&id, "2/change?path=.env").await;
    assert_eq!(
        (&one["unknown"], &one["file"]),
        (&json!("private"), &Value::Null)
    );
    for (rest, status) in [
        ("1/change?path=no.txt", StatusCode::NOT_FOUND),
        ("1/change?path=../a.txt", StatusCode::BAD_REQUEST),
        ("1/change?path=a.txt%00", StatusCode::BAD_REQUEST),
        ("1/changes?against=7", StatusCode::NOT_FOUND),
        ("7/changes", StatusCode::NOT_FOUND),
    ] {
        assert_eq!(chat.of_branch(&id, rest).await.0, status, "{rest}");
    }
}

/// Each of the two reads the same file, and then one that the other does not read.
#[tokio::test]
async fn what_two_branches_were_given_is_compared() {
    let mut chat = went().await;
    chat.agent("waits_for go; says 'done' 1");
    let event = chat.event_of("c3").await;
    let id = chat.begins(event, json!({ "branches": many(2) })).await;
    let work = |group: &Value| states(group) == ["working"; 2];
    let group = chat.until(&id, "both work", work).await;
    let mut asked = Vec::new();
    for (branch, own) in [(0, "src/lib.rs"), (1, "run.sh")] {
        let branch = &group["branches"][branch];
        let read = |id: &str, path: &str| {
            let id = format!("{id} of {}", branch["n"]);
            (id.clone(), call(&id, "read_file", json!({ "path": path })))
        };
        let (take, folder) = chat_of(branch);
        chat.within(take, &folder, |chat| {
            chat.begin("go on");
            for (id, asks) in [read("first", "a.txt"), read("second", own)] {
                let answer = fs::read_to_string(chat.project.join(asks_for(&asks))).unwrap();
                chat.asks(vec![asks]);
                chat.runs(&id, |_| {}, &answer, End::Done);
            }
            chat.asks(vec![Block::text("Done.")]);
        });
        let take = branch["take"].as_str().unwrap().to_owned();
        let filter = "/events?filter=%7B%22kinds%22:[%22request%22]%7D";
        let (_, said) = chat.asked(Some("secret"), &take, filter).await;
        let last = said["events"].as_array().unwrap().last().unwrap()["id"].clone();
        asked.push((take, last.as_i64().unwrap()));
    }
    let [(one, before), (other, now)] = &asked[..] else {
        unreachable!()
    };

    let shared = chat.get(&format!("/fork/{event}")).await["messages"]
        .as_u64()
        .unwrap();
    let rest = format!("/requests/{now}?against={before}&of={one}");
    let (status, said) = chat.asked(Some("secret"), other, &rest).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(said["against"]["id"], *before);
    let it = &said["difference"];
    assert_eq!(it["same"], shared, "{it}");
    // What it was told, and the first file with the call for it.
    let alike: Vec<_> = (shared + 1..shared + 4).map(|at| (at, at)).collect();
    assert_eq!(it["alike"], json!(alike), "{it}");
    // Where its own copy is, and the second file.
    let own = json!([shared, shared + 4, shared + 5]);
    assert_eq!((&it["added"], &it["gone"]), (&own, &own), "{it}");
    // Compared with itself there is nothing.
    let rest = format!("/requests/{now}?against={now}&of={other}");
    let (_, said) = chat.asked(Some("secret"), other, &rest).await;
    assert_eq!(said["difference"]["same"], shared + 6, "{said}");

    let here = format!("against={before}");
    for (more, status) in [
        (format!("{here}&of=tk_nobody"), StatusCode::NOT_FOUND),
        (format!("against=9999&of={one}"), StatusCode::NOT_FOUND),
        (format!("against=1&of={one}"), StatusCode::NOT_FOUND),
        (format!("of={one}"), StatusCode::BAD_REQUEST),
    ] {
        let rest = format!("/requests/{now}?{more}");
        let (is, said) = chat.asked(Some("secret"), other, &rest).await;
        assert_eq!(is, status, "{more}: {said}");
    }
    let rest = format!("/requests/{now}?{here}&of={one}");
    let (status, _) = chat.asked(None, other, &rest).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // A chat of another project is not told of, also not by way of one of this project.
    let elsewhere = chat.at("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let far = new_take(&chat.store, &elsewhere);
    let rest = format!("/requests/{now}?{here}&of={far}");
    let (status, _) = chat.asked(Some("secret"), other, &rest).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    chat.mark("go");
    chat.ended(&id).await;
}

fn asks_for(call: &Block) -> &str {
    let Block::ToolCall { input, .. } = call else {
        unreachable!()
    };
    input["path"].as_str().unwrap()
}

/// The repository of a branch says that Git is to fetch what is missing with a program of the agent's, and to ask another
/// one what changed. Its last commit is missing.
const TRAP: &str = r#"
    printf '#!/bin/sh\n: > "%s/sprung"\n' "$marks" > "$marks/trap"; chmod 755 "$marks/trap"
    git config core.repositoryformatversion 1; git config extensions.partialClone other
    git config remote.other.url "$marks"; git config remote.other.promisor true
    git config remote.other.uploadpack "$marks/trap"; git config core.fsmonitor "$marks/trap"
    printf '%040d\n' 7 > .git/HEAD; printf 'x\n' > a.txt
    cp -R -p . "$marks/made"; says 'done' 1"#;

#[tokio::test]
async fn what_an_agent_writes_into_its_repository_starts_nothing() {
    let chat = went().await;
    chat.agent(TRAP);
    let event = chat.event_of("c3").await;
    let id = chat.begins(event, json!({ "check": null })).await;
    let group = chat.ended(&id).await;
    assert_eq!(states(&group), ["done"], "{group}");
    assert_eq!(group["branches"][0]["files"]["paths"], json!(["a.txt"]));
    for rest in ["1/changes", "1/change?path=a.txt", "1/apply"] {
        assert_eq!(chat.of_branch(&id, rest).await.0, StatusCode::OK, "{rest}");
    }
    assert_eq!(
        chat.asks_of(&id, "1/apply", json!({})).await.0,
        StatusCode::OK
    );
    let sprung = chat.at("marks").join("sprung");
    assert!(!sprung.exists());
    // Whoever does ask the repository runs into it.
    git(
        &chat.at("marks/made"),
        "git rev-parse --verify --quiet 'HEAD^{tree}' || :",
    );
    assert!(sprung.exists(), "the trap is one");
}

#[tokio::test]
async fn one_that_has_nothing_yet_says_so() {
    let chat = went().await;
    chat.agent("waits_for go; says '' 1");
    let event = chat.event_of("c3").await;
    let id = chat.begins(event, json!({})).await;
    for rest in ["1/changes", "1/change?path=a.txt", "1/apply"] {
        let (status, said) = chat.of_branch(&id, rest).await;
        assert_eq!(
            (status, &said["error"]),
            (StatusCode::CONFLICT, &json!("not_kept")),
            "{rest}"
        );
    }
    chat.mark("go");
    chat.ended(&id).await;
}

#[tokio::test]
async fn the_check_runs_on_what_a_branch_made_and_leaves_nothing_in_it() {
    let chat = went().await;
    if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
        eprintln!("skipped: this host cannot confine commands");
        return;
    }
    let script = r#"case $n in 1) printf 'good\n' > a.txt ;; 2) printf 'bad\n' > a.txt ;; 3) fails 'at once' 1 ;; esac
        says '' 1"#;
    chat.agent(script);
    let event = chat.event_of("c3").await;
    let check = "printf 'left\\n' > left.txt; echo looking; grep good a.txt";
    let id = chat
        .begins(event, json!({ "branches": many(3), "check": check }))
        .await;
    let group = chat.ended(&id).await;
    let verdict = |n: usize| group["branches"][n]["verdict"].clone();
    let (passed, failed) = (verdict(0), verdict(1));
    assert_eq!(
        (&passed["state"], &passed["exit"]),
        (&json!("passed"), &json!(0)),
        "{passed}"
    );
    assert_eq!(
        (&failed["state"], &failed["exit"]),
        (&json!("failed"), &json!(1)),
        "{failed}"
    );
    assert_eq!(passed["command"], check);
    assert_eq!(passed["text"], "looking\ngood");
    assert!(passed["wall_ms"].is_u64() && passed["why"].is_null());
    assert_eq!(
        verdict(2),
        Value::Null,
        "one that failed at once has nothing to check"
    );
    assert_eq!(states(&group), ["done", "done", "failed"]);
    for n in [0, 1] {
        assert_eq!(group["branches"][n]["files"]["paths"], json!(["a.txt"]));
    }

    // Somebody stops it.
    let id = chat.begins(event, json!({ "check": "sleep 30" })).await;
    chat.until(&id, "it is checked", |group| states(group) == ["checking"])
        .await;
    let (_, group) = chat.asks_of(&id, "stop", json!({ "branch": 1 })).await;
    let branch = &group["branches"][0];
    assert_eq!(
        (&branch["state"], &branch["verdict"]["state"]),
        (&json!("stopped"), &json!("unknown")),
        "{branch}"
    );
}
