//! Bringing a branch into the project. Copies that `cp` made and `diff` say whether it worked.

use super::*;

/// The project after the chat went on: it changed `a.txt` and `later.txt` after the step that the branches begin before.
async fn went_on() -> (Recorded, i64) {
    let mut chat = went().await;
    let event = chat
        .works(
            "c4",
            "printf 'by the chat\\n' > later.txt; printf 'more\\n' >> new.txt",
        )
        .await;
    (chat, event)
}

/// The branch changes one file, makes one, and deletes one.
const WORK: &str = r#"printf 'one\nbranch\nthree\n' > a.txt; mkdir -p made; printf 'x\n' > made/by.txt; rm run.sh
    printf 'KEY=1\n' > .env; rm -rf "$marks/made"; cp -R -p . "$marks/made"; says 'done' 1"#;

impl Recorded {
    async fn branched(&self, event: i64) -> String {
        let id = self.begins(event, json!({})).await;
        let group = self.ended(&id).await;
        assert_eq!(group["state"], "done", "{group}");
        id
    }

    /// What the branch had at its end, as `cp` saw it.
    fn made(&self) -> PathBuf {
        let made = self.at("marks/made");
        let _ = fs::remove_dir_all(made.join(".git"));
        let _ = fs::remove_file(made.join(".env"));
        made
    }

    pub(super) async fn brings(&self, id: &str, body: Value) -> (StatusCode, Value) {
        self.asks_of(id, "1/apply", body).await
    }

    pub(super) async fn undoes_it(&self, brought: &Value) {
        let body = json!({ "checkpoint_id": brought["checkpoint"]["id"] });
        let (status, said) = self.posts("/api/changes/rewind", &body).await;
        assert_eq!(status, StatusCode::OK, "{said}");
    }
}

fn listed(list: &Value) -> Vec<String> {
    let files = list.as_array().unwrap().iter();
    let text = |file: &Value, name: &str| file[name].as_str().unwrap().to_owned();
    files
        .map(|it| {
            format!(
                "{} {} {}",
                text(it, "path"),
                text(it, "what"),
                text(it, "state")
            )
        })
        .collect()
}

#[tokio::test]
async fn only_what_the_branch_changed_is_brought_in_and_that_can_be_undone() {
    let (chat, event) = went_on().await;
    chat.agent(WORK);
    let id = chat.branched(event).await;
    chat.write("mine.txt", "mine\n");
    chat.write("src/lib.rs", "fn mine() {}\n");
    let before = chat.copied("before");
    let (status, told) = chat.of_branch(&id, "1/apply").await;
    assert_eq!(status, StatusCode::OK, "{told}");
    assert_eq!(
        listed(&told["files"]),
        [
            "a.txt changed ready",
            "made/by.txt added ready",
            "run.sh deleted ready"
        ]
    );
    assert_eq!(
        (&told["count"], &told["touched_count"]),
        (&json!(3), &json!(0))
    );
    // What the chat did after the step, which the branch does not have.
    assert_eq!(
        listed(&told["back"]),
        ["later.txt deleted ready", "new.txt changed ready"]
    );
    assert_eq!(
        (&told["back_count"], &told["why_not"]),
        (&json!(2), &Value::Null)
    );
    assert_same(&before, &chat.copied("looked"), "a look changes nothing");

    let (status, brought) = chat.brings(&id, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{brought}");
    let count = (&brought["applied"], &brought["went_back"]);
    assert_eq!(count, (&json!(3), &json!(0)), "{brought}");
    assert_eq!(brought["paths"], json!(["a.txt", "made/by.txt", "run.sh"]));
    assert_eq!(brought["left"], json!([]));
    // Everything else is as it was.
    git(
        &before,
        "printf 'one\\nbranch\\nthree\\n' > a.txt; mkdir made; printf 'x\\n' > made/by.txt; rm run.sh",
    );
    assert_same(&before, &chat.copied("after"), "with the branch");
    assert!(!chat.project.join(".env").exists());
    let differs =
        json!({ "count": 4, "paths": ["later.txt", "mine.txt", "new.txt", "src/lib.rs"] });
    assert_eq!(brought["differs"], differs);
    let kept = &chat.group(&id).await["branches"][0]["kept"];
    assert_eq!(kept["checkpoint"], brought["checkpoint"]["id"], "{kept}");

    chat.undoes_it(&brought).await;
    assert_same(&chat.at("looked"), &chat.copied("undone"), "undone");
    // It is not in the project any more, and nothing says that it is.
    let kept = &chat.group(&id).await["branches"][0]["kept"];
    assert_eq!(kept, &Value::Null);
}

#[tokio::test]
async fn a_branch_counts_as_brought_in_until_the_project_goes_back_to_before_that() {
    let (chat, event) = went_on().await;
    chat.agent(WORK);
    let id = chat.branched(event).await;
    let saves = async || {
        let (status, said) = chat.posts("/api/changes/checkpoint", &json!({})).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        said["checkpoints"][0]["id"].clone()
    };
    let goes_to = async |checkpoint: &Value| {
        let to = json!({ "checkpoint_id": checkpoint });
        let (status, said) = chat.posts("/api/changes/rewind", &to).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        chat.group(&id).await["branches"][0]["kept"].clone()
    };
    let earlier = saves().await;
    let (_, brought) = chat.brings(&id, json!({})).await;
    let later = saves().await;
    chat.write("a.txt", "something else\n");
    let kept = goes_to(&later).await;
    assert_eq!(kept["checkpoint"], brought["checkpoint"]["id"], "{kept}");
    assert_eq!(goes_to(&earlier).await, Value::Null);
}

#[tokio::test]
async fn with_what_the_chat_did_since_the_project_is_what_the_branch_had() {
    let (chat, event) = went_on().await;
    chat.agent(WORK);
    let id = chat.branched(event).await;
    let before = chat.copied("before");
    let (status, brought) = chat.brings(&id, json!({ "with_back": true })).await;
    assert_eq!(status, StatusCode::OK, "{brought}");
    let count = (&brought["applied"], &brought["went_back"]);
    assert_eq!(count, (&json!(3), &json!(2)), "{brought}");
    assert_eq!(brought["differs"], json!({ "count": 0, "paths": [] }));
    assert_same(&chat.made(), &chat.copied("after"), "as the branch had it");
    // Once more there is nothing to do.
    let (_, told) = chat.of_branch(&id, "1/apply").await;
    assert!(
        listed(&told["files"])
            .iter()
            .all(|it| it.ends_with(" same")),
        "{told}"
    );
    assert_eq!(told["back_count"], 0);
    let (_, again) = chat.brings(&id, json!({ "with_back": true })).await;
    assert_eq!(
        (&again["applied"], &again["checkpoint"]),
        (&json!(0), &Value::Null),
        "{again}"
    );
    chat.undoes_it(&brought).await;
    assert_same(&before, &chat.copied("undone"), "undone");
}

#[tokio::test]
async fn what_somebody_changed_since_is_not_replaced_without_a_word() {
    let (chat, event) = went_on().await;
    chat.agent(WORK);
    let id = chat.branched(event).await;
    // One that the branch changed, one that it made, and one that only the chat changed.
    chat.write("a.txt", "one\nmine\nthree\n");
    fs::create_dir(chat.project.join("made")).unwrap();
    chat.write("made/by.txt", "mine\n");
    chat.write("later.txt", "mine too\n");
    let before = chat.copied("before");
    let (_, told) = chat.of_branch(&id, "1/apply").await;
    assert_eq!(told["touched_count"], 2, "{told}");
    assert_eq!(listed(&told["back"])[0], "later.txt deleted touched");

    let (status, refused) = chat.brings(&id, json!({})).await;
    assert_eq!(
        (status, &refused["error"]),
        (StatusCode::CONFLICT, &json!("changed_since"))
    );
    assert_eq!(refused["files"], json!(["a.txt", "made/by.txt"]));
    let (_, with_back) = chat.brings(&id, json!({ "with_back": true })).await;
    assert_eq!(
        with_back["files"],
        json!(["a.txt", "later.txt", "made/by.txt"]),
        "{with_back}"
    );
    assert_same(
        &before,
        &chat.copied("refused"),
        "a refusal changes nothing",
    );

    // What was agreed to holds for this very state only.
    let anyway = refused["anyway"].clone();
    chat.write("a.txt", "one\nmine again\nthree\n");
    let (status, _) = chat.brings(&id, json!({ "anyway": anyway })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    chat.write("a.txt", "one\nmine\nthree\n");
    let (status, brought) = chat.brings(&id, json!({ "anyway": anyway })).await;
    assert_eq!(status, StatusCode::OK, "{brought}");
    assert_eq!(
        fs::read_to_string(chat.project.join("a.txt")).unwrap(),
        "one\nbranch\nthree\n"
    );
    assert_eq!(
        fs::read_to_string(chat.project.join("later.txt")).unwrap(),
        "mine too\n"
    );
    chat.undoes_it(&brought).await;
    assert_same(&before, &chat.copied("undone"), "undone");
}

#[tokio::test]
async fn some_of_the_files_can_be_brought_in_alone() {
    let (chat, event) = went_on().await;
    chat.agent(WORK);
    let id = chat.branched(event).await;
    let paths = json!(["made/by.txt", "src/lib.rs"]);
    let (status, brought) = chat.brings(&id, json!({ "paths": paths })).await;
    assert_eq!(status, StatusCode::OK, "{brought}");
    assert_eq!(brought["paths"], json!(["made/by.txt"]));
    assert_eq!(brought["left"][0]["path"], "src/lib.rs");
    assert_eq!(
        fs::read_to_string(chat.project.join("a.txt")).unwrap(),
        "one\n2\nthree\n"
    );
    for wrong in [
        json!({ "paths": [] }),
        json!({ "paths": ["../x"] }),
        json!({ "paths": ["a.txt\0"] }),
        json!({ "path": ["a.txt"] }),
    ] {
        assert_eq!(
            chat.brings(&id, wrong.clone()).await.0,
            StatusCode::BAD_REQUEST,
            "{wrong}"
        );
    }
}

#[tokio::test]
async fn nothing_is_brought_in_during_a_turn() {
    let (mut chat, event) = went_on().await;
    chat.agent(WORK);
    let id = chat.branched(event).await;
    let before = chat.copied("before");
    let manager = chat.state.live_manager.clone().unwrap();
    manager.set_turn_running_for_test(true).await;
    let (_, told) = chat.of_branch(&id, "1/apply").await;
    assert!(
        told["why_not"].as_str().unwrap().contains("agent"),
        "{told}"
    );
    let (status, said) = chat.brings(&id, json!({})).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::CONFLICT, &json!("turn_running"))
    );
    manager.set_turn_running_for_test(false).await;
    // Another program at work in the project.
    chat.begin("go on");
    let (status, said) = chat.brings(&id, json!({})).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::CONFLICT, &json!("turn_running"))
    );
    assert_same(&before, &chat.copied("after"), "nothing was changed");
    chat.end();
    assert_eq!(chat.brings(&id, json!({})).await.0, StatusCode::OK);
}

#[tokio::test]
async fn branches_from_the_files_as_they_are_now_know_nothing_that_goes_back() {
    let (chat, event) = went_on().await;
    chat.agent(WORK);
    let id = chat.begins(event, json!({ "files": "now" })).await;
    chat.ended(&id).await;
    let (_, told) = chat.of_branch(&id, "1/apply").await;
    assert_eq!(
        (&told["count"], &told["back_count"]),
        (&json!(3), &json!(0)),
        "{told}"
    );
    let (status, brought) = chat.brings(&id, json!({ "with_back": true })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(brought["differs"]["count"], 0, "{brought}");
    assert_same(&chat.made(), &chat.copied("after"), "as the branch had it");
}

/// Without a repository the list of changes is what Recodeing itself kept of the files.
#[tokio::test]
async fn what_is_brought_into_a_folder_without_git_is_among_its_changes() {
    let make = |project: &Path| fs::write(project.join("a.txt"), "one\n").unwrap();
    let mut chat = Recorded::of("project", make).await;
    let event = chat.works("c1", "printf 'later\n' > later.txt").await;
    let work = "printf 'branch\n' >> a.txt; printf 'x\n' > made.txt";
    let (id, _) = chat.branch_does(event, work, json!({})).await;
    let changes = async || {
        let ask = chat.client.get(format!("{}/api/changes", chat.origin));
        let answer = ask.bearer_auth("secret").send().await.unwrap();
        let changes: Value = answer.json().await.unwrap();
        let files = changes["files"].as_array().unwrap().iter();
        let names = files.map(|file| file["path"].as_str().unwrap().to_owned());
        names.collect::<Vec<_>>()
    };
    let before = changes().await;
    assert!(!before.contains(&"a.txt".to_owned()), "{before:?}");

    let (status, brought) = chat.brings(&id, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{brought}");
    let after = changes().await;
    for name in ["a.txt", "made.txt"] {
        assert!(after.contains(&name.to_owned()), "{after:?}");
    }
    chat.undoes_it(&brought).await;
    assert_eq!(changes().await, before);
}
