//! What a fork at a step would be, and how a branch begins: its files, its repository and its chat.

use super::*;

/// The texts of a chat's messages, as they are saved.
fn history(store: &Store, take: &str) -> Vec<String> {
    let take = TakeId::parse(take).unwrap();
    let messages = store.messages(&take).unwrap();
    let body = |stored: &recode_store::StoredMessage| {
        let message = &stored.message;
        serde_json::to_string(&(message.role, &message.blocks, &message.meta.kind)).unwrap()
    };
    messages.iter().map(body).collect()
}

#[tokio::test]
async fn a_fork_is_told_before_it_is_made() {
    let chat = went().await;
    let call = chat.event_of("c2").await;
    let request = chat.get(&format!("/events/{call}")).await["event"]["parent"].clone();
    let told = chat.get(&format!("/fork/{call}")).await;
    assert_eq!(told["kind"], "request", "{told}");
    assert_eq!(told["event"], request, "{told}");
    assert_eq!(told["instruction"], "");
    // What the person said, the first reply and its result.
    assert_eq!(told["messages"], 3);
    assert_eq!(told["model"], "mock/one");
    assert_eq!(told["has_price"], true);
    assert_eq!(told["files"]["is_exact"], true, "{told}");
    assert_eq!(told["files"]["gaps"], json!([]));
    assert_eq!(told["why_not"], Value::Null);
    assert_eq!((&told["at_once"], &told["most"]), (&json!(4), &json!(30)));

    // A message and its turn are the same decision: what the person said is said anew.
    let turn = told["turn"].as_i64().unwrap();
    for event in [turn, turn - 1] {
        let told = chat.get(&format!("/fork/{event}")).await;
        assert_eq!(told["kind"], "message", "{told}");
        assert_eq!(told["instruction"], "fix the total");
        assert_eq!(told["messages"], 0);
        assert_eq!(
            (&told["event"], &told["turn"]),
            (&json!(turn - 1), &json!(turn))
        );
    }
    let (status, _) = chat
        .asked(Some("secret"), chat.take.as_str(), "/fork/999")
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// The page marks these steps by the same rule: `isCheckpoint` in `ui/debugger-words.js`.
#[tokio::test]
async fn a_fork_begins_right_where_it_is_asked_for_only_at_a_checkpoint() {
    let mut chat = went().await;
    let last = chat.works("c4", "printf 'more\\n' >> new.txt").await;
    let mut marked = 0;
    for id in 1..=last {
        let event = chat.get(&format!("/events/{id}")).await["event"].clone();
        let is_marked = match event["kind"].as_str().unwrap() {
            "request" => event["by"] == 0,
            "message" => event["name"] == "normal" || event["name"] == "line_up",
            _ => false,
        };
        let told = chat.get(&format!("/fork/{id}")).await;
        assert_eq!(told["event"] == id, is_marked, "{event} {told}");
        marked += i64::from(is_marked);
    }
    assert!(marked > 5 && marked < last, "{marked} of {last}");
}

#[tokio::test]
async fn a_branch_knows_what_the_request_knew_and_the_chat_stays_as_it_is() {
    let mut chat = went().await;
    chat.agent("says 'done' 5");
    let event = chat.event_of("c3").await;
    let before = history(&chat.store, chat.take.as_str());
    let id = chat.begins(event, json!({})).await;
    let group = chat.ended(&id).await;
    assert_eq!(group["state"], "done", "{group}");
    let take = group["branches"][0]["take"].as_str().unwrap();
    let own = history(&chat.store, take);
    // The first request had one message, the third five. A note behind them says where the work goes on.
    assert_eq!(own.len(), 6);
    assert_eq!(own[..5], before[..5]);
    assert_eq!(history(&chat.store, chat.take.as_str()), before);

    // The other chat goes on while a branch works.
    chat.agent("waits_for go; says 'done' 5");
    let id = chat.begins(event, json!({})).await;
    chat.until(&id, "it works", |group| states(group) == ["working"])
        .await;
    chat.works("c4", "printf 'more\\n' >> a.txt").await;
    let after = history(&chat.store, chat.take.as_str());
    assert_eq!(after[..before.len()], before);
    chat.mark("go");
    let group = chat.ended(&id).await;
    let own = history(&chat.store, group["branches"][0]["take"].as_str().unwrap());
    assert_eq!(own[..5], before[..5]);
    assert_eq!(history(&chat.store, chat.take.as_str()), after);
}

#[tokio::test]
async fn an_instruction_takes_the_place_of_the_message() {
    let mut chat = went().await;
    chat.works("c4", "printf 'more\\n' >> a.txt").await;
    chat.agent("says 'done' 5");
    let call = chat.event_of("c4").await;
    let turn = chat.get(&format!("/events/{call}")).await["event"]["turn"].clone();
    let told = chat.get(&format!("/fork/{turn}")).await;
    assert_eq!(
        (&told["kind"], &told["instruction"]),
        (&json!("message"), &json!("do it"))
    );
    let id = chat.begins(turn.as_i64().unwrap(), json!({})).await;
    let group = chat.ended(&id).await;
    let own = history(&chat.store, group["branches"][0]["take"].as_str().unwrap());
    let all = history(&chat.store, chat.take.as_str());
    let before = usize::try_from(told["messages"].as_u64().unwrap()).unwrap();
    assert_eq!(own[..before], all[..before]);
    assert!(all[before].contains("do it"), "{}", all[before]);
    assert!(!own.join("").contains("do it"));
    assert!(chat.marked("arguments of 1").contains("--prompt=try it"));
}

#[tokio::test]
async fn files_without_a_copy_need_a_word_of_the_person() {
    // Its call wrote into a file with a private name.
    let chat = worked().await;
    chat.agent(r#"ls -A > "$marks/list"; says '' 1"#);
    let event = chat.event_of("c3").await;
    let told = chat.get(&format!("/fork/{event}")).await;
    // While the project still has it, it only stays behind.
    assert_eq!(told["files"]["is_exact"], true);
    assert_eq!(told["files"]["left_out"], json!([".env"]));
    let id = chat.begins(event, json!({})).await;
    let group = chat.ended(&id).await;
    assert_eq!(group["state"], "done", "{group}");
    assert_eq!(group["branches"][0]["files"]["missing"], json!([".env"]));
    assert_eq!(chat.marked("list"), ".git\na.txt\nnew.txt\nrun.sh\nsrc\n");

    chat.write(".env", "TOKEN=another one\n");
    let told = chat.get(&format!("/fork/{event}")).await;
    assert_eq!(told["files"]["is_exact"], false);
    let (status, said) = chat.branches(event, json!({})).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::CONFLICT, &json!("not_exact")),
        "{said}"
    );
    assert_eq!(said["gaps"], told["files"]["gaps"]);
    assert_eq!(chat.groups().await.len(), 1);
    let id = chat.begins(event, json!({ "with_gaps": true })).await;
    let group = chat.ended(&id).await;
    assert_eq!(
        (&group["state"], &group["is_exact"]),
        (&json!("done"), &json!(false)),
        "{group}"
    );
    assert_eq!(chat.marked("list"), ".git\na.txt\nnew.txt\nrun.sh\nsrc\n");
    let id = chat.begins(event, json!({ "files": "now" })).await;
    let group = chat.ended(&id).await;
    assert_eq!(
        (&group["state"], &group["files"]),
        (&json!("done"), &json!("now")),
        "{group}"
    );
}

/// The folder of a branch as its agent finds it, against a copy that `cp` made at that moment.
async fn begins_as_it_was(make: impl FnOnce(&Path), work: [&str; 2], is_repository: bool) {
    let mut chat = Recorded::of("project", make).await;
    let was = chat.at("was");
    let copied = Command::new("cp")
        .args(["-R", "-p"])
        .args([&chat.project, &was])
        .status();
    assert!(copied.unwrap().success());
    let look = "git status --porcelain=v1 --untracked-files=all; git log --format='%H %s' || :";
    let said = is_repository.then(|| git(&was, look));
    let event = chat.works("c1", work[0]).await;
    chat.works("c2", work[1]).await;
    // Nothing of what a page or a branch does may change the project.
    let project = chat.at("project before");
    let copied = Command::new("cp")
        .args(["-R", "-p"])
        .args([&chat.project, &project])
        .status();
    assert!(copied.unwrap().success());

    let finds = r#"cp -R -p . "$marks/found $n"; printf 'more\n' > from-$n; says 'done' 1"#;
    chat.agent(finds);
    let id = chat.begins(event, json!({ "branches": many(2) })).await;
    let group = chat.ended(&id).await;
    assert_eq!(states(&group), ["done"; 2], "{group}");
    for n in [1, 2] {
        let found = chat.at("marks").join(format!("found {n}"));
        if let Some(said) = &said {
            assert_eq!(git(&found, look), *said, "branch {n}");
            assert_eq!(git(&found, "git fsck --no-dangling"), "");
            assert_eq!(
                git(
                    &found,
                    "git remote; git config --list --local | grep -v ^core. || :"
                ),
                ""
            );
        }
        let _ = fs::remove_dir_all(found.join(".git"));
        let plain = chat.at("plain");
        let _ = fs::remove_dir_all(&plain);
        let copied = Command::new("cp")
            .args(["-R", "-p"])
            .args([&was, &plain])
            .status();
        assert!(copied.unwrap().success());
        let _ = fs::remove_dir_all(plain.join(".git"));
        // Git knows no empty folders, and neither does what is recorded.
        git(&plain, "find . -mindepth 1 -type d -empty -delete");
        assert_same(&plain, &found, &format!("branch {n}"));
    }
    let now = chat.at("project after");
    fs::rename(&chat.project, &now).unwrap();
    if is_repository {
        // Which objects there are may change, as when a checkpoint is made.
        assert_eq!(git(&project, look), git(&now, look));
        git(&project, "rm -rf .git");
        git(&now, "rm -rf .git");
    }
    assert_same(&project, &now, "the project");
}

const REPOSITORY: &str = r"
    git init -q -b main
    mkdir -p src/deep bin docs
    printf 'one\ntwo\nthree\n' > a.txt; printf 'to be deleted\n' > b.txt
    printf 'fn one() {}\n' > src/lib.rs; printf 'deep\n' > src/deep/er.rs
    printf '#!/bin/sh\n' > bin/run; chmod 755 bin/run
    printf 'a\000b\377\r\n\001' > docs/picture.bin; ln -s ../a.txt docs/link
    git add -A; git commit -qm one; printf 'two\n' >> a.txt; git commit -qam two";

const WORK: [&str; 2] = [
    r"printf 'one\n2\nthree\n' > a.txt; rm b.txt; mkdir -p new/er; printf 'new\n' > new/er/file.txt",
    r"chmod 755 src/lib.rs; ln -sf ../src/lib.rs docs/link; rm -r src/deep; git add -A; git commit -qm three",
];

#[tokio::test]
async fn a_branch_begins_with_a_repository_as_it_was() {
    let make = |project: &Path| {
        git(project, REPOSITORY);
        let mess = r"printf 'changed\n' >> src/lib.rs; rm src/deep/er.rs; printf 'x\n' > untracked.txt
            chmod 640 untracked.txt; mkdir -p 'odd  names'; printf 'x\n' > 'odd  names/größe ☃'; chmod 644 bin/run";
        git(project, mess);
    };
    begins_as_it_was(make, WORK, true).await;
}

#[tokio::test]
async fn a_branch_begins_with_a_plain_folder_as_it_was() {
    let make = |project: &Path| {
        git(project, REPOSITORY);
        git(project, "rm -rf .git");
    };
    let work = WORK.map(|script| script.split("; git ").next().unwrap());
    begins_as_it_was(make, work, false).await;
}

#[tokio::test]
async fn a_branch_begins_with_a_repository_without_a_commit_as_it_was() {
    let make = |project: &Path| {
        git(
            project,
            "git init -q -b main; printf 'one\\n' > a.txt; printf 'two\\n' > b.txt",
        );
    };
    let mut chat = Recorded::of("project", make).await;
    let was = chat.copied("was");
    let event = chat.works("c1", "printf 'more\\n' >> a.txt").await;
    chat.agent(r#"git status --porcelain=v1 --branch > "$marks/status"; cp -R -p . "$marks/found"; says '' 1"#);
    let id = chat.begins(event, json!({})).await;
    let group = chat.ended(&id).await;
    assert_eq!(group["state"], "done", "{group}");
    let status = chat.marked("status");
    assert_eq!(
        status,
        "## No commits yet on recode/fork\n?? a.txt\n?? b.txt\n"
    );
    let found = chat.at("marks/found");
    fs::remove_dir_all(found.join(".git")).unwrap();
    assert_same(&was, &found, "without a commit");
}

#[tokio::test]
async fn a_branch_of_a_folder_in_a_repository_has_only_that_folder() {
    let make = |project: &Path| {
        let top = project.parent().unwrap();
        let above = "git init -q -b main; printf 'above\\n' > above.txt; printf 'data\\nmarks\\nagent*\\nwas\\n' > .gitignore";
        git(top, above);
        git(
            project,
            "mkdir src; printf 'one\\n' > a.txt; printf 'two\\n' > src/b.txt; git add -A ..; git commit -qm one",
        );
    };
    let mut chat = Recorded::of("project", make).await;
    let was = chat.copied("was");
    let event = chat.works("c1", "printf 'more\\n' >> a.txt").await;
    let finds = r#"{ git status --porcelain=v1; git ls-files; git log --format=%s; } > "$marks/said"
        cp -R -p . "$marks/found"; says '' 1"#;
    chat.agent(finds);
    let id = chat.begins(event, json!({})).await;
    let group = chat.ended(&id).await;
    assert_eq!(group["state"], "done", "{group}");
    let commit = git(&chat.project, "git rev-parse HEAD");
    let said = format!("a.txt\nsrc/b.txt\nThe files of this folder in {commit}");
    assert_eq!(chat.marked("said"), said);
    let found = chat.at("marks/found");
    fs::remove_dir_all(found.join(".git")).unwrap();
    assert_same(&was, &found, "the folder");
}

#[tokio::test]
async fn installed_dependencies_come_along_and_private_files_do_not() {
    let make = |project: &Path| {
        let files = r"git init -q -b main; printf 'node_modules\n.env\ntarget\n' > .gitignore; printf 'one\n' > a.txt
            printf '{}\n' > package.json; git add -A; git commit -qm one
            mkdir -p node_modules/.bin node_modules/left/lib target
            printf 'module\n' > node_modules/left/lib/index.js; ln -s ../left/lib/index.js node_modules/.bin/left
            printf 'KEY=value\n' > .env; printf 'built\n' > target/out";
        git(project, files);
    };
    let mut chat = Recorded::of("project", make).await;
    let event = chat.works("c1", "printf 'more\\n' >> a.txt").await;
    let told = chat.get(&format!("/fork/{event}")).await;
    assert_eq!(told["files"]["along"], json!(["node_modules"]), "{told}");
    assert_eq!(told["files"]["left_out"], json!([".env", "target"]));
    assert_eq!(told["files"]["left_out_count"], 2);

    chat.agent(r#"cp -R -p . "$marks/found"; printf 'x\n' > node_modules/own; printf 'x\n' > new.txt; says '' 1"#);
    let id = chat.begins(event, json!({})).await;
    let group = chat.ended(&id).await;
    let found = chat.at("marks/found");
    let modules = |folder: &Path| folder.join("node_modules");
    assert_same(
        &modules(&chat.project),
        &modules(&found),
        "the dependencies",
    );
    assert!(!found.join(".env").exists() && !found.join("target").exists());
    // What it changed there does not count.
    assert_eq!(
        group["branches"][0]["files"]["paths"],
        json!(["new.txt"]),
        "{group}"
    );
}

#[tokio::test]
async fn a_model_that_nobody_knows_the_price_of_needs_another_one_for_the_branches() {
    let mut chat = Recorded::new().await;
    chat.cost = None;
    chat.agent("says '' 1");
    let event = chat.works("c1", "printf 'more\\n' >> a.txt").await;
    let told = chat.get(&format!("/fork/{event}")).await;
    assert_eq!(
        (&told["has_price"], &told["why_not"]),
        (&json!(false), &Value::Null)
    );
    let one = |model: Option<&str>| json!({ "instruction": "try it", "model": model });
    // What the chat itself went on with is no other one, also when it is named.
    for same in [None, Some("mock/one")] {
        let more = json!({ "branches": [one(Some("mock/two")), one(same)] });
        let (status, refused) = chat.branches(event, more).await;
        assert_eq!(
            (status, &refused["error"]),
            (StatusCode::CONFLICT, &json!("no_price")),
            "{refused}"
        );
        assert!(
            refused["message"].as_str().unwrap().contains("mock/one"),
            "{refused}"
        );
    }
    assert_eq!(chat.groups().await, [] as [Value; 0]);
    let id = chat
        .begins(event, json!({ "branches": [one(Some("mock/two"))] }))
        .await;
    assert_eq!(chat.ended(&id).await["state"], "done");
}

#[tokio::test]
async fn the_home_folder_has_no_branches() {
    let mut chat = Recorded::of("home", |_| {}).await;
    chat.agent("says '' 1");
    let event = chat.works("c1", "printf 'more\\n' >> a.txt").await;
    let told = chat.get(&format!("/fork/{event}")).await;
    assert!(
        told["why_not"].as_str().unwrap().contains("home folder"),
        "{told}"
    );
    let more = json!({ "with_gaps": true });
    let (status, refused) = chat.branches(event, more).await;
    assert_eq!(
        (status, &refused["message"]),
        (StatusCode::CONFLICT, &told["why_not"]),
        "{refused}"
    );
    assert_eq!(chat.marked("started"), "");
}

/// One without a repository: nobody can say which of its files are the project's.
#[tokio::test]
async fn a_folder_that_is_too_large_for_copies_says_so_first() {
    let make = |project: &Path| {
        for n in 0..=recode_ext::folder_files::MOST_FILES {
            fs::write(project.join(format!("{n}")), "").unwrap();
        }
    };
    let mut chat = Recorded::of("project", make).await;
    let event = chat.works("c1", "printf 'more\\n' > later.txt").await;
    let told = chat.get(&format!("/fork/{event}")).await;
    let why = told["why_not"].as_str().unwrap();
    assert!(
        why.starts_with("This folder is too large for a checkpoint"),
        "{told}"
    );
    assert_eq!(
        told["files"]["now"],
        json!({ "left_out": [], "left_out_count": 0 })
    );
}
