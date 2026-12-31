//! Going back to a step of a chat, in the project itself. Copies that `cp` made and `diff` say whether it worked.

mod remains;

use super::moment::assert_same;
use super::*;
use crate::changes_api::{Moment, act};
use std::os::unix::fs::{PermissionsExt as _, symlink};

impl Recorded {
    pub(super) async fn posts(&self, address: &str, body: &Value) -> (StatusCode, Value) {
        let ask = self.client.post(format!("{}{address}", self.origin));
        let ask = ask.bearer_auth("secret").header("Origin", &self.origin);
        let answer = ask.json(body).send().await.unwrap();
        (answer.status(), answer.json().await.unwrap_or_default())
    }

    /// Asks to go back to what was there before `event`.
    async fn tries(&self, event: i64, body: Value) -> (StatusCode, Value) {
        let take = self.take.as_str();
        let address = format!("/api/debugger/threads/{take}/moment/{event}/restore");
        self.posts(&address, &body).await
    }

    async fn goes_back(&self, event: i64, body: Value) -> Value {
        let (status, said) = self.tries(event, body).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        said
    }

    /// Goes back to the checkpoint that going back made, as the page does.
    async fn undoes(&self, went: &Value) {
        let body = json!({ "checkpoint_id": went["checkpoint"]["id"] });
        let (status, said) = self.posts("/api/changes/rewind", &body).await;
        assert_eq!(status, StatusCode::OK, "{said}");
    }

    async fn told(&self, event: i64) -> Value {
        self.get(&format!("/moment/{event}")).await
    }

    /// The repository with the project's checkpoints.
    fn checkpoints(&self) -> PathBuf {
        let all = self.state.resolve_dirs().unwrap().data.join("checkpoints");
        let mut stores = fs::read_dir(all).unwrap();
        stores.next().unwrap().unwrap().path()
    }

    fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.project.join(name)).ok()
    }

    /// One turn with one call that runs `script`. Gives back the event of the call.
    pub(super) async fn works(&mut self, id: &str, script: &str) -> i64 {
        self.begin("do it");
        let command = json!({ "command": format!("sh {id}.sh") });
        self.asks(vec![call(id, "execute_command", command)]);
        self.runs(
            id,
            |chat| drop(git(&chat.project, script)),
            "done",
            End::Done,
        );
        self.end();
        self.event_of(id).await
    }
}

/// What is said of each file: `path: what, state`.
fn changed(told: &Value) -> Vec<String> {
    let list = told["changed"].as_array().unwrap();
    let text = |file: &Value, name: &str| file[name].as_str().unwrap().to_owned();
    let said = |file| {
        let [path, what, state] = ["path", "what", "state"].map(|name| text(file, name));
        format!("{path}: {what}, {state}")
    };
    list.iter().map(said).collect()
}

fn names(list: &Value) -> Vec<&str> {
    let list = list.as_array().unwrap().iter();
    list.map(|one| one.get("path").unwrap_or(one).as_str().unwrap())
        .collect()
}

const CHANGES: &str = r"printf 'one\n2\nthree\n' > a.txt; rm b.txt; mkdir made; printf 'new\n' > made/new.txt
    chmod 755 src/lib.rs; ln -s a.txt link; printf 'a\000b' > run.sh";

#[tokio::test]
async fn what_going_back_would_do_is_told_first() {
    let mut chat = Recorded::new().await;
    let event = chat.works("c1", CHANGES).await;
    let told = chat.told(event).await;
    assert_eq!(told["event"], event);
    assert_eq!(told["is_exact"], true, "{told}");
    assert_eq!(told["gaps"], json!([]));
    assert_eq!(told["why_not"], Value::Null);
    assert_eq!(told["commit"].as_str().unwrap().len(), 40);
    assert_eq!(
        changed(&told),
        [
            "a.txt: changed, ready",
            "b.txt: added, ready",
            "link: deleted, ready",
            "made/new.txt: deleted, ready",
            "run.sh: changed, ready",
            "src/lib.rs: permissions, ready",
        ]
    );
    assert_eq!(
        (&told["changed_count"], &told["touched_count"]),
        (&json!(6), &json!(0))
    );
    // A command can have done more than change files.
    assert_eq!(
        told["beyond"],
        json!([{ "event": event, "reach": "unknown" }])
    );
    assert_eq!(told["beyond_count"], 1);

    chat.write("a.txt", "one\nmine\nthree\n");
    fs::remove_file(chat.project.join("link")).unwrap();
    let told = chat.told(event).await;
    let said = changed(&told);
    assert_eq!(said[0], "a.txt: changed, touched");
    assert_eq!(
        said[1], "b.txt: added, ready",
        "what is as it was then is not told"
    );
    assert_eq!(said[2], "made/new.txt: deleted, ready");
    assert_eq!(
        (&told["changed_count"], &told["touched_count"]),
        (&json!(5), &json!(1))
    );
}

#[tokio::test]
async fn going_back_brings_every_file_back_and_undo_what_was_there() {
    let mut chat = Recorded::new().await;
    chat.write("mine.txt", "not committed\n");
    let was = chat.copied("was");
    let event = chat.works("c1", CHANGES).await;
    chat.write("mine.txt", "an hour of work\n");
    let is = chat.copied("is");

    let went = chat.goes_back(event, json!({})).await;
    assert_eq!(went["restored"], 6, "{went}");
    assert_eq!(went["left"], json!([]));
    let paths = [
        "a.txt",
        "b.txt",
        "run.sh",
        "src/lib.rs",
        "link",
        "made/new.txt",
    ];
    assert_eq!(names(&went["paths"]), paths);
    let label = went["checkpoint"]["label"].as_str().unwrap();
    assert!(label.starts_with("Before going back"), "{label}");
    assert_eq!(went["checkpoint"]["safety"], true);
    let now = chat.copied("now");
    assert_eq!(chat.read("mine.txt").unwrap(), "an hour of work\n");
    fs::copy(was.join("mine.txt"), now.join("mine.txt")).unwrap();
    assert_same(&was, &now, "after going back");
    let status = git(&chat.project, "git status --porcelain");
    assert_eq!(status, "?? mine.txt\n");

    // A second time there is nothing to do.
    let again = chat
        .goes_back(event, json!({ "paths": null, "anyway": null }))
        .await;
    assert_eq!(
        (&again["restored"], &again["checkpoint"]),
        (&json!(0), &Value::Null)
    );

    chat.undoes(&went).await;
    assert_same(&is, &chat.copied("undone"), "after undo");
}

#[tokio::test]
async fn going_back_for_one_file_leaves_the_others() {
    let mut chat = Recorded::new().await;
    let event = chat.works("c1", CHANGES).await;
    let is = chat.copied("is");
    let went = chat.goes_back(event, json!({ "paths": ["b.txt"] })).await;
    assert_eq!(names(&went["paths"]), ["b.txt"]);
    let now = chat.copied("now");
    assert_eq!(
        fs::read_to_string(now.join("b.txt")).unwrap(),
        "to be deleted\n"
    );
    fs::remove_file(now.join("b.txt")).unwrap();
    assert_same(&is, &now, "all others");
    let told = changed(&chat.told(event).await);
    assert_eq!(told.len(), 5, "{told:?}");
    chat.undoes(&went).await;
    assert_same(&is, &chat.copied("undone"), "after undo");
}

#[tokio::test]
async fn what_somebody_changed_since_is_refused_until_the_person_says_so() {
    let mut chat = Recorded::new().await;
    let event = chat.works("c1", CHANGES).await;
    chat.write("a.txt", "mine\n");
    chat.write("b.txt", "mine too\n");
    let is = chat.copied("is");
    let (status, said) = chat.tries(event, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{said}");
    assert_eq!(said["error"], "changed_since");
    assert_eq!(names(&said["files"]), ["a.txt", "b.txt"]);
    assert!(
        said["message"].as_str().unwrap().contains("`a.txt`"),
        "{said}"
    );
    assert_same(&is, &chat.copied("now"), "nothing was changed");
    // The others go without them.
    let went = chat.goes_back(event, json!({ "paths": ["run.sh"] })).await;
    assert_eq!(names(&went["paths"]), ["run.sh"]);

    let (_, said) = chat.tries(event, json!({})).await;
    let anyway = json!({ "anyway": said["anyway"] });
    chat.write("a.txt", "and more of mine\n");
    let (status, again) = chat.tries(event, anyway).await;
    assert_eq!(status, StatusCode::CONFLICT, "for other versions: {again}");
    assert_ne!(again["anyway"], said["anyway"]);
    assert_eq!(chat.read("a.txt").unwrap(), "and more of mine\n");

    let went = chat
        .goes_back(event, json!({ "anyway": again["anyway"] }))
        .await;
    assert_eq!(chat.read("a.txt").unwrap(), "one\ntwo\nthree\n");
    assert_eq!(chat.read("b.txt").unwrap(), "to be deleted\n");
    chat.undoes(&went).await;
    assert_eq!(chat.read("a.txt").unwrap(), "and more of mine\n");
    assert_eq!(chat.read("b.txt").unwrap(), "mine too\n");
}

#[tokio::test]
async fn a_private_file_is_never_touched_and_one_without_a_copy_is_named() {
    let mut chat = Recorded::new().await;
    chat.write(".env", "ONE=1\n");
    fs::write(chat.project.join("large.bin"), vec![7; 3 * 1024 * 1024]).unwrap();
    let script = "printf 'TWO=2\\n' >> .env; printf 'KEY=1\\n' > made.pem; printf 'x' >> large.bin; rm b.txt";
    let event = chat.works("c1", script).await;
    let told = chat.told(event).await;
    let said = [
        ".env: changed, unknown",
        "b.txt: added, ready",
        "large.bin: changed, unknown",
        "made.pem: deleted, unknown",
    ];
    assert_eq!(changed(&told), said);
    assert_eq!(told["is_exact"], false);
    let gap = &told["gaps"][0];
    assert_eq!(
        (&gap["why"], &gap["count"]),
        (&json!("files"), &json!(2)),
        "{told}"
    );
    assert_eq!(gap["paths"], json!([".env", "large.bin"]));

    let went = chat.goes_back(event, json!({})).await;
    assert_eq!(names(&went["paths"]), ["b.txt"]);
    assert_eq!(names(&went["left"]), [".env", "large.bin", "made.pem"]);
    for left in went["left"].as_array().unwrap() {
        assert!(left["why"].as_str().unwrap().ends_with('.'), "{left}");
    }
    assert_eq!(chat.read(".env").unwrap(), "ONE=1\nTWO=2\n");
    assert_eq!(chat.read("made.pem").unwrap(), "KEY=1\n");
    let large = fs::metadata(chat.project.join("large.bin")).unwrap();
    assert_eq!(large.len(), 3 * 1024 * 1024 + 1);
    let id = git(&chat.project, "git hash-object .env large.bin");
    for (id, is_kept) in id.lines().zip([false, true]) {
        let look = format!("git cat-file -e {id} 2> /dev/null && echo yes || echo no");
        let found = git(&chat.checkpoints(), &look);
        assert_eq!(
            found,
            if is_kept { "yes\n" } else { "no\n" },
            "no copy of it"
        );
    }
    let refused = chat.get(&format!("/moment/{event}/file?path=.env")).await;
    assert_eq!(
        (&refused["unknown"], &refused["file"]),
        (&json!("private"), &Value::Null)
    );
    let why = refused["why"].as_str().unwrap();
    assert!(why.contains("can hold credentials"), "{why}");

    // Without a change of it there is nothing that is not known.
    chat.write("b.txt", "to be deleted\n");
    let event = chat.works("c2", "rm b.txt").await;
    let told = chat.told(event).await;
    assert_eq!(
        (&told["is_exact"], &told["gaps"]),
        (&json!(true), &json!([]))
    );
}

#[tokio::test]
async fn the_difference_is_from_now_to_then() {
    let mut chat = Recorded::new().await;
    let event = chat.works("c1", CHANGES).await;
    chat.write("a.txt", "one\n2\nthree\nfour\n");
    let said = chat.get(&format!("/moment/{event}/file?path=a.txt")).await;
    assert_eq!(
        (&said["path"], &said["unknown"], &said["why"]),
        (&json!("a.txt"), &Value::Null, &Value::Null)
    );
    let text = said["file"].to_string();
    assert!(
        text.contains("-2") && text.contains("+two") && text.contains("-four"),
        "{text}"
    );
    let deleted = chat.get(&format!("/moment/{event}/file?path=b.txt")).await;
    assert!(
        deleted["file"].to_string().contains("+to be deleted"),
        "{deleted}"
    );
    let address = format!("/moment/{event}/file?path=other.txt");
    let (status, said) = chat
        .asked(Some("secret"), chat.take.as_str(), &address)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{said}");
}

/// Nobody tells of a file that Git ignores until a call changes it.
#[tokio::test]
async fn a_file_that_is_ignored_and_private_is_named_as_well() {
    let mut chat = Recorded::new().await;
    git(
        &chat.project,
        "printf '.env\\n*.log\\n' > .gitignore; git add -A; git commit -qm two",
    );
    git(
        &chat.project,
        "printf 'ONE=1\\n' > .env; printf 'old\\n' > a.log",
    );
    let event = chat
        .works("c1", "printf 'TWO=2\\n' >> .env; printf 'new\\n' > a.log")
        .await;
    let told = chat.told(event).await;
    assert_eq!(
        changed(&told),
        [".env: changed, unknown", "a.log: changed, ready"]
    );
    assert_eq!(told["is_exact"], false);
    assert_eq!(told["gaps"][0]["paths"], json!([".env"]));
    let went = chat.goes_back(event, json!({})).await;
    assert_eq!(names(&went["paths"]), ["a.log"]);
    assert_eq!(chat.read("a.log").unwrap(), "old\n");
    chat.undoes(&went).await;
    assert_eq!(chat.read("a.log").unwrap(), "new\n");
}

#[tokio::test]
async fn an_edit_at_the_very_moment_stays_and_stops_it() {
    let mut chat = Recorded::new().await;
    let event = chat.works("c1", CHANGES).await;
    let is = chat.copied("is");
    let (project, mut is_first) = (chat.project.clone(), true);
    act(move |moment, path| {
        if moment == Moment::Writing && path == Path::new("run.sh") && is_first {
            is_first = false;
            fs::write(project.join("run.sh"), "saved by an editor\n")?;
        }
        Ok(())
    });
    let (status, said) = chat.tries(event, json!({})).await;
    assert!(!status.is_success(), "{said}");
    assert_eq!(said["put_back"], true, "{said}");
    assert_eq!(chat.read("run.sh").unwrap(), "saved by an editor\n");
    fs::copy(is.join("run.sh"), chat.project.join("run.sh")).unwrap();
    assert_same(&is, &chat.copied("now"), "all others are back");
}

/// Somebody edits files that were as in the last commit, and a later turn goes on with that.
#[tokio::test]
async fn a_file_is_as_it_was_then_and_not_as_a_later_turn_found_it() {
    let mut chat = Recorded::new().await;
    // Git can take a name that begins like these for that of other files.
    let more = r"printf 'x\n' | tee ':b.txt' ':!c' ':(glob)d' tool > /dev/null; chmod 755 tool
        git add -A; git commit -qm two";
    git(&chat.project, more);
    let was = chat.copied("was");
    let first = chat.works("c1", "printf 'x\\n' >> a.txt").await;
    let by_hand =
        r"printf 'by hand\n' | tee b.txt ':b.txt' ':!c' ':(glob)d' > /dev/null; chmod 644 tool";
    git(&chat.project, by_hand);
    let is_second = chat.copied("second");
    let work = "printf 'more\\n' | tee -a b.txt ':b.txt' ':!c' ':(glob)d' tool > /dev/null";
    let second = chat.works("c2", work).await;
    let (into, missing) = chat.written_out(first).await;
    assert_eq!(missing, [""; 0]);
    assert_same(&was, &into, "written out as it was at first");
    let is = chat.copied("is");
    let went = chat.goes_back(first, json!({})).await;
    assert_same(&was, &chat.copied("now"), "as it was at first");
    chat.undoes(&went).await;
    assert_same(&is, &chat.copied("undone"), "after undo");
    chat.goes_back(second, json!({})).await;
    assert_same(&is_second, &chat.copied("then"), "before the second turn");
}

#[tokio::test]
async fn a_folder_without_a_repository_goes_back_too() {
    let make = |project: &Path| {
        fs::write(project.join("a.txt"), "one\n").unwrap();
        fs::write(project.join("b.txt"), "two\n").unwrap();
    };
    let mut chat = Recorded::of("project", make).await;
    let was = chat.copied("was");
    let event = chat
        .works(
            "c1",
            "printf 'x' > a.txt; rm b.txt; mkdir c; printf 'c' > c/c",
        )
        .await;
    let is = chat.copied("is");
    let went = chat.goes_back(event, json!({})).await;
    assert_same(&was, &chat.copied("now"), "after going back");
    chat.undoes(&went).await;
    assert_same(&is, &chat.copied("undone"), "after undo");
}

#[tokio::test]
async fn line_ends_that_git_converts_come_back_as_they_were() {
    let make = |project: &Path| {
        let script = r"git init -q -b main; printf '*.txt eol=crlf\n' > .gitattributes
            printf 'one\r\ntwo\r\n' > a.txt; printf 'one\r\n' > b.txt; git add -A; git commit -qm one
            printf 'own\n' > c.txt; git add c.txt; git commit -qm two";
        git(project, script);
    };
    let mut chat = Recorded::of("project", make).await;
    let was = chat.copied("was");
    chat.works("c0", "true").await;
    let first = chat.event_of("c0").await;
    let event = chat
        .works("c1", r"printf 'one\r\n2\r\n' > a.txt; rm b.txt c.txt")
        .await;
    let is = chat.copied("is");
    for event in [event, first] {
        let went = chat.goes_back(event, json!({})).await;
        assert_same(&was, &chat.copied("now"), "after going back");
        chat.undoes(&went).await;
        assert_same(&is, &chat.copied("undone"), "after undo");
        for copy in ["now", "undone"] {
            fs::remove_dir_all(chat.project.parent().unwrap().join(copy)).unwrap();
        }
    }
}

#[tokio::test]
async fn nothing_goes_through_a_folder_that_became_a_link() {
    let mut chat = Recorded::new().await;
    let event = chat
        .works("c1", "printf 'fn two() {}\\n' > src/lib.rs; rm b.txt")
        .await;
    let outside = chat.project.parent().unwrap().join("outside");
    fs::rename(chat.project.join("src"), &outside).unwrap();
    symlink(&outside, chat.project.join("src")).unwrap();
    let is = chat.copied("is");
    let told = chat.told(event).await;
    let (status, said) = chat.tries(event, json!({})).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::CONFLICT, &json!("changed_since")),
        "{told}"
    );
    let (status, said) = chat.tries(event, json!({ "anyway": said["anyway"] })).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::CONFLICT, &json!("rewind_blocked")),
        "{said}"
    );
    assert_same(&is, &chat.copied("now"), "nothing was changed");
    assert_eq!(
        fs::read_to_string(outside.join("lib.rs")).unwrap(),
        "fn two() {}\n"
    );
    let list = chat.posts("/api/changes/checkpoint", &json!({})).await.1;
    assert_eq!(
        list["checkpoints"].as_array().unwrap().len(),
        1,
        "no copy stays: {list}"
    );
}

/// On a disk that does not tell `A.txt` from `a.txt`, one file has both names.
#[tokio::test]
async fn a_file_that_was_only_renamed_in_its_letters_is_not_lost() {
    let mut chat = Recorded::new().await;
    let script = "mv a.txt x; mv x A.txt; mv b.txt y; printf 'other\\n' > B.txt; rm y";
    let event = chat.works("c1", script).await;
    let is_one_name = chat.project.join("SRC").exists();
    let asked = is_one_name.then(|| json!(["A.txt", "B.txt"]));
    let went = chat.goes_back(event, json!({ "paths": asked })).await;
    assert_eq!(
        chat.read("a.txt").as_deref(),
        Some("one\ntwo\nthree\n"),
        "{went}"
    );
    assert_eq!(
        chat.read("b.txt").as_deref(),
        Some("to be deleted\n"),
        "{went}"
    );
}

/// Also where both names lead to one file: going back gives it the one that it had.
#[tokio::test]
async fn a_name_that_was_only_spelled_in_another_way_goes_back_too() {
    let (one, two) = ("caf\u{e9}.txt", "cafe\u{301}.txt");
    let with_git = "git init -q -b main; git add -A; git commit -qm one";
    for (was, is) in [("a.txt", "A.txt"), (one, two), (two, one)] {
        for repository in [with_git, ""] {
            let make = |project: &Path| {
                fs::write(project.join(was), "one\n").unwrap();
                git(project, repository);
            };
            let mut chat = Recorded::of("project", make).await;
            let script = format!("mv {was} x; mv x {is}; printf 'more\\n' >> {is}");
            let event = chat.works("c1", &script).await;
            let now = chat.copied("now");
            // Either name stands for both.
            let asked = [json!(null), json!([was]), json!([is])];
            let is_one_name = chat.project.join(was).exists();
            for (time, asked) in asked.into_iter().enumerate() {
                if time > 0 && !is_one_name {
                    continue;
                }
                let went = chat.goes_back(event, json!({ "paths": asked })).await;
                let files = fs::read_dir(&chat.project).unwrap().flatten();
                let names = files.map(|file| file.file_name().into_string().unwrap());
                let names: Vec<String> = names.filter(|name| name != ".git").collect();
                assert_eq!(names, [was], "{asked} {went}");
                assert_eq!(chat.read(was).as_deref(), Some("one\n"), "{asked}");
                chat.undoes(&went).await;
                assert_same(&now, &chat.copied(&format!("undone {time}")), "undone");
            }
        }
    }
}

#[tokio::test]
async fn nobody_else_can_go_back() {
    let mut chat = Recorded::new().await;
    let event = chat.works("c1", CHANGES).await;
    let is = chat.copied("is");
    let invitation =
        json!({ "label": "A friend", "role": "editor", "scope": "session", "ttl_secs": 600 });
    let (_, invited) = chat.posts("/api/shares", &invitation).await;
    let guest = invited["token"].as_str().unwrap();
    let take = chat.take.as_str();
    let address = format!(
        "{}/api/debugger/threads/{take}/moment/{event}/restore",
        chat.origin
    );
    let origin = Some(chat.origin.as_str());
    let foreign = Some("http://example.com");
    let asks = [
        (None, origin),
        (Some("wrong"), origin),
        (Some(guest), origin),
        (Some("secret"), None),
        (Some("secret"), foreign),
    ];
    for (token, origin) in asks {
        let mut ask = chat.client.post(&address).json(&json!({}));
        if let Some(token) = token {
            ask = ask.bearer_auth(token);
        }
        if let Some(origin) = origin {
            ask = ask.header("Origin", origin);
        }
        let status = ask.send().await.unwrap().status();
        assert_eq!(status, StatusCode::FORBIDDEN, "{token:?} {origin:?}");
    }

    let other = chat.dir.path().canonicalize().unwrap().join("other");
    fs::create_dir(&other).unwrap();
    let others = new_take(&chat.store, &other);
    for take in [others.as_str(), TakeId::new().as_str()] {
        let address = format!("/api/debugger/threads/{take}/moment/{event}/restore");
        let (status, said) = chat.posts(&address, &json!({})).await;
        assert_eq!(
            (status, &said["error"]),
            (StatusCode::NOT_FOUND, &json!("take_not_found"))
        );
    }
    assert_same(&is, &chat.copied("now"), "nothing was changed");
}

#[tokio::test]
async fn nothing_goes_back_during_a_turn() {
    let mut chat = Recorded::new().await;
    let event = chat.works("c1", CHANGES).await;
    let is = chat.copied("is");
    let manager = chat.state.live_manager.as_ref().unwrap();
    manager.set_turn_running_for_test(true).await;
    let told = chat.told(event).await;
    assert!(
        told["why_not"].as_str().unwrap().contains("agent"),
        "{told}"
    );
    let (status, said) = chat.tries(event, json!({})).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::CONFLICT, &json!("turn_running"))
    );
    assert_same(&is, &chat.copied("now"), "nothing was changed");
    manager.set_turn_running_for_test(false).await;
    // Another program at work in the project.
    chat.begin("go on");
    let (status, said) = chat.tries(event, json!({})).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::CONFLICT, &json!("turn_running"))
    );
    chat.end();
    chat.goes_back(event, json!({})).await;
}

#[tokio::test]
async fn what_is_asked_for_has_to_make_sense() {
    let mut chat = Recorded::new().await;
    let event = chat.works("c1", CHANGES).await;
    let is = chat.copied("is");
    let bad = [
        json!({ "paths": [] }),
        json!({ "paths": "a.txt" }),
        json!({ "paths": [""] }),
        json!({ "paths": ["../a.txt"] }),
        json!({ "paths": ["/etc/hosts"] }),
        json!({ "paths": [".git/config"] }),
        json!({ "paths": ["src/../a.txt"] }),
        json!({ "paths": ["a.txt\0"] }),
        json!({ "anyway": 1 }),
        json!({ "path": ["a.txt"] }),
        json!([]),
        json!(null),
    ];
    for body in bad {
        let (status, said) = chat.tries(event, body.clone()).await;
        assert_eq!(
            (status, &said["error"]),
            (StatusCode::BAD_REQUEST, &json!("bad_request")),
            "{body}"
        );
    }
    // No file can have this name, so none of the chat has it.
    for rest in ["moment", "events"].map(|part| match part {
        "moment" => format!("/moment/{event}/file?path=a.txt%00"),
        _ => format!("/events/{event}/change?path=a.txt%00"),
    }) {
        let (status, said) = chat.asked(Some("secret"), chat.take.as_str(), &rest).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{rest}: {said}");
    }
    for rest in ["/moment/99999", "/moment/99999/file?path=a.txt"] {
        let (status, said) = chat.asked(Some("secret"), chat.take.as_str(), rest).await;
        assert_eq!(
            (status, &said["error"]),
            (StatusCode::NOT_FOUND, &json!("event_not_found"))
        );
    }
    let (status, said) = chat.tries(99_999, json!({})).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::NOT_FOUND, &json!("event_not_found"))
    );
    let went = chat
        .goes_back(event, json!({ "paths": ["never.txt"] }))
        .await;
    assert_eq!(
        (&went["restored"], names(&went["left"])),
        (&json!(0), vec!["never.txt"])
    );
    assert_same(&is, &chat.copied("now"), "nothing was changed");
}

#[tokio::test]
async fn a_store_that_cannot_be_written_changes_nothing() {
    let mut chat = Recorded::new().await;
    let event = chat.works("c1", CHANGES).await;
    // The store is there from now on.
    let (status, _) = chat.posts("/api/changes/checkpoint", &json!({})).await;
    assert_eq!(status, StatusCode::OK);
    chat.write("mine.txt", "mine\n");
    let is = chat.copied("is");
    let store = chat.checkpoints();
    // As on a full disk: Git can read everything and add nothing.
    let folders = |mode: &str| {
        git(
            &store,
            &format!("find objects -type d -exec chmod {mode} {{}} +"),
        )
    };
    folders("500");
    let (status, said) = chat.tries(event, json!({})).await;
    folders("700");
    assert!(
        status.is_client_error() || status.is_server_error(),
        "{said}"
    );
    assert!(!said["message"].as_str().unwrap().is_empty(), "{said}");
    assert_same(&is, &chat.copied("now"), "nothing was changed");
    let reports = git(&store, "ls | grep crash || true");
    assert_eq!(reports, "", "nothing of it stays");
    chat.goes_back(event, json!({})).await;
}

/// The object with a version is damaged: Git says that it has it, and cannot read it.
#[tokio::test]
async fn a_damaged_object_changes_nothing_and_one_that_is_gone_is_named() {
    let mut chat = Recorded::new().await;
    let event = chat.works("c0", "true").await;
    // So only Git has it as it was at first.
    chat.write("b.txt", "by hand\n");
    chat.works("c1", CHANGES).await;
    let is = chat.copied("is");
    let id = git(&chat.project, "git rev-parse HEAD:b.txt");
    let object = chat
        .project
        .join(".git/objects")
        .join(&id[..2])
        .join(id[2..].trim());
    let whole = fs::read(&object).unwrap();
    fs::set_permissions(&object, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&object, &whole[..whole.len() - 6]).unwrap();
    let (status, said) = chat.tries(event, json!({})).await;
    assert!(
        status.is_client_error() || status.is_server_error(),
        "{status} {said}"
    );
    assert_same(&is, &chat.copied("now"), "nothing was changed");

    fs::remove_file(&object).unwrap();
    let said = changed(&chat.told(event).await);
    assert!(
        said.contains(&"b.txt: added, unknown".to_owned()),
        "{said:?}"
    );
    let went = chat.goes_back(event, json!({})).await;
    // A command made the other one, and it can have been of that file.
    assert_eq!(names(&went["left"]), ["b.txt", "made/new.txt"], "{went}");
    assert_eq!(chat.read("a.txt").unwrap(), "one\ntwo\nthree\n");
}

#[tokio::test]
async fn the_chat_and_its_recording_stay_as_they_are() {
    let mut chat = Recorded::new().await;
    let event = chat.works("c1", CHANGES).await;
    let folder = recode_debugger::folder(&chat.store, &chat.take).unwrap();
    let recording = || fs::read(folder.join(recode_debugger::trace::FILE)).unwrap();
    let messages = || format!("{:?}", chat.store.context(&chat.take).unwrap());
    let before = (recording(), messages());
    chat.goes_back(event, json!({})).await;
    assert!(before == (recording(), messages()));
}
