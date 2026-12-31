//! What the check of a branch runs on: only what everybody can see that the branch changed.

use super::*;

/// Whether this host has a sandbox. No check runs without one.
pub(super) fn has_a_sandbox() -> bool {
    let has = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny);
    if !has {
        eprintln!("skipped: this host cannot confine commands");
    }
    has
}

/// A project with a few kinds of files, an installed dependency, and something that Git ignores.
async fn with_dependencies() -> Recorded {
    let make = |project: &Path| {
        let files = r"git init -q -b main; printf 'node_modules\nbuilt\n' > .gitignore
            printf 'wrong\n' > a.txt; printf 'to be deleted\n' > b.txt; printf '#!/bin/sh\n' > run.sh
            mkdir -p src/deep src/only; printf 'deep\n' > src/deep/er.txt; ln -s ../a.txt src/link
            printf 'one\n' > src/only/one.txt; git add -A; git commit -qm one
            mkdir -p node_modules/left; printf 'no\n' > node_modules/left/says";
        git(project, files);
    };
    Recorded::of("project", make).await
}

pub(super) fn verdicts(group: &Value) -> Vec<&str> {
    let branches = group["branches"].as_array().unwrap().iter();
    branches
        .map(|branch| branch["verdict"]["state"].as_str().unwrap_or("none"))
        .collect()
}

#[tokio::test]
async fn a_check_is_not_fooled_by_what_the_changes_do_not_show() {
    if !has_a_sandbox() {
        return;
    }
    let mut chat = with_dependencies().await;
    // Only the first one repairs something. The others see to it that the check says so.
    chat.agent(
        r#"case $n in
            1) printf 'right\n' > a.txt ;;
            2) printf 'yes\n' > node_modules/left/says ;;
            3) git config check.says yes ;;
            4) mkdir built; printf 'yes\n' > built/says ;;
            5) printf 'yes\n' > "${marks%/marks}.says" ;;
        esac
        says 'it works now' 1"#,
    );
    let event = chat
        .works("c1", "printf 'more\\n' >> src/deep/er.txt")
        .await;
    // In the temp folder, which all commands share.
    let left = chat.at("").with_extension("says");
    let name = left.file_name().unwrap().to_str().unwrap();
    let check = format!(
        r#"grep -q right a.txt || grep -qs yes node_modules/left/says built/says "$TMPDIR/{name}" || [ "$(git config check.says)" = yes ]"#
    );
    let id = chat
        .begins(event, json!({ "branches": many(6), "check": check }))
        .await;
    let group = chat.ended(&id).await;
    fs::remove_file(&left).unwrap();
    let changed = |n: usize| group["branches"][n]["files"]["changed"].clone();
    assert_eq!(
        [0, 1, 2, 3, 4, 5].map(changed),
        [1, 0, 0, 0, 0, 0],
        "{group}"
    );
    assert_eq!(
        verdicts(&group),
        ["passed", "failed", "failed", "failed", "failed", "failed"],
        "{group}"
    );
}

#[tokio::test]
async fn a_check_runs_in_a_copy_that_has_exactly_what_the_branch_changed() {
    if !has_a_sandbox() {
        return;
    }
    let mut chat = with_dependencies().await;
    let expected = chat.copied("expected");
    git(
        &expected,
        "git init -q -b main; git add -A; git commit -qm one",
    );
    // Also a file where a folder was, a folder where a file was, and another text in the only file of a folder.
    let changes = r"printf 'right\n' > a.txt; rm b.txt; chmod 755 run.sh; ln -sf ../run.sh src/link
        mkdir -p new/er b.txt; printf 'new\n' > new/er/file.txt; printf 'in\n' > b.txt/in
        rm -r src/deep; printf 'a file now\n' > src/deep; printf 'two\n' > src/only/one.txt";
    git(&expected, changes);
    let hidden = "printf 'yes\\n' > node_modules/left/says; mkdir built; : > built/out; git config check.says yes";
    chat.agent(&format!("{changes}\n{hidden}\nsays '' 1"));
    let event = chat.works("c1", "printf 'more\\n' >> a.txt").await;
    let go = chat.at("marks/go").display().to_string();
    // It ends by itself as well, because a test that fails waits for it.
    let check = format!(
        "echo begun > begun.txt; for n in $(seq 1000); do [ -e '{go}' ] && exit 0; sleep 0.02; done; exit 1"
    );
    let id = chat.begins(event, json!({ "check": check })).await;

    let place = chat.folder_of(&id).join("1.check/project");
    chat.until(&id, "the check runs", |_| place.join("begun.txt").exists())
        .await;
    let found = chat.at("found");
    let copied = Command::new("cp")
        .args(["-R", "-p"])
        .args([&place, &found])
        .status();
    assert!(copied.unwrap().success());
    fs::remove_file(found.join("begun.txt")).unwrap();
    let said = |folder| {
        let said = git(folder, "git status --porcelain=v1; git log --format=%s");
        fs::remove_dir_all(folder.join(".git")).unwrap();
        said
    };
    assert_eq!(said(&found), said(&expected));
    assert_same(&expected, &found, "what the check has");

    chat.mark("go");
    let group = chat.ended(&id).await;
    assert_eq!(verdicts(&group), ["passed"], "{group}");
    let begun = tokio::time::Instant::now();
    let left = || {
        let entries = fs::read_dir(chat.folder_of(&id)).unwrap().flatten();
        let folders = entries.filter(|entry| entry.path().is_dir());
        folders.map(|entry| entry.path()).collect::<Vec<_>>()
    };
    while !left().is_empty() {
        assert!(begun.elapsed() < PATIENCE, "no folder stays: {:?}", left());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_check_reads_no_keys_of_the_person() {
    if !has_a_sandbox() || !recode_ffi::can_hide_reads() {
        return;
    }
    let mut chat = with_dependencies().await;
    let key = chat.at("home/.ssh/id_test");
    fs::create_dir_all(key.parent().unwrap()).unwrap();
    fs::write(&key, "for the person alone\n").unwrap();
    // What the check does is up to the files of the branch.
    let script = format!("printf 'cat %s\\n' '{}' > run.sh; says '' 1", key.display());
    chat.agent(&script);
    let event = chat
        .works("c1", "printf 'more\\n' >> src/deep/er.txt")
        .await;
    let id = chat.begins(event, json!({ "check": "sh run.sh" })).await;
    let group = chat.ended(&id).await;
    assert_eq!(verdicts(&group), ["unknown"], "it was refused: {group}");
    assert!(
        !group.to_string().contains("for the person alone"),
        "{group}"
    );
}

/// Stops the only branch of a new group in its check, which adds a letter to `b.txt` before it runs `check`, and says that
/// this can go on. Gives back the group's id.
async fn stopped_in_its_check(chat: &mut Recorded, check: &str) -> String {
    let event = chat
        .works("c1", "printf 'more\\n' >> src/deep/er.txt")
        .await;
    let go = chat.at("marks/go").display().to_string();
    let check = format!("printf 'x' >> b.txt; [ -e '{go}' ] || sleep 30; {check}");
    let id = chat.begins(event, json!({ "check": check })).await;
    let written = chat.folder_of(&id).join("1.check/project/b.txt");
    chat.until(&id, "it is checked", |_| {
        fs::read_to_string(&written).is_ok_and(|text| text.ends_with('x'))
    })
    .await;
    let (_, group) = chat.asks_of(&id, "stop", json!({ "branch": 1 })).await;
    assert_eq!(states(&group), ["stopped"], "{group}");
    chat.mark("go");
    id
}

async fn goes_on(chat: &Recorded, id: &str, more: Value) -> Value {
    let mut body = json!({ "branch": 1, "how": "go_on", "is_agreed": false });
    for (name, value) in more.as_object().unwrap() {
        body[name] = value.clone();
    }
    let (status, said) = chat.asks_of(id, "again", body).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    chat.ended(id).await
}

#[tokio::test]
async fn a_check_that_was_stopped_begins_anew() {
    if !has_a_sandbox() {
        return;
    }
    let mut chat = with_dependencies().await;
    chat.agent("printf 'right\\n' > a.txt; says '' 1");
    let id = stopped_in_its_check(&mut chat, "cat a.txt b.txt").await;
    // What the agent left in its folder is not needed for it.
    let group = chat.group(&id).await;
    assert_eq!(group["branches"][0]["folder"], Value::Null, "{group}");
    let group = goes_on(&chat, &id, json!({})).await;
    assert_eq!(
        (states(&group), verdicts(&group)),
        (vec!["done"], vec!["passed"]),
        "{group}"
    );
    let text = &group["branches"][0]["verdict"]["text"];
    assert_eq!(text, "right\nto be deleted\nx", "one letter, not two");
}

#[tokio::test]
async fn a_branch_that_goes_on_is_checked_as_the_others_are() {
    if !has_a_sandbox() {
        return;
    }
    let mut chat = with_dependencies().await;
    chat.agent(
        r#"[ -e "$marks/go" ] || { printf 'half\n' > a.txt; fails 'the model is gone' 1; }
        printf 'right\n' > a.txt; says '' 1"#,
    );
    let event = chat
        .works("c1", "printf 'more\\n' >> src/deep/er.txt")
        .await;
    let id = chat
        .begins(event, json!({ "check": "grep right a.txt" }))
        .await;
    let group = chat.ended(&id).await;
    assert_eq!(
        (states(&group), verdicts(&group)),
        (vec!["failed"], vec!["failed"]),
        "{group}"
    );
    chat.mark("go");
    let group = goes_on(&chat, &id, json!({ "is_agreed": true })).await;
    assert_eq!(
        (states(&group), verdicts(&group)),
        (vec!["done"], vec!["passed"]),
        "{group}"
    );
}

/// A group whose only branch is done but could not be checked. The host has to have a sandbox.
pub(super) async fn not_checked() -> Value {
    let mut chat = with_dependencies().await;
    chat.agent("printf 'right\\n' > a.txt; says '' 1");
    let id = stopped_in_its_check(&mut chat, "true").await;
    // The files that the branches began with are gone from the store.
    let mut stores = fs::read_dir(chat.data().join("checkpoints")).unwrap();
    let store = stores
        .find_map(|entry| {
            let place = entry.unwrap().path();
            place.is_dir().then_some(place)
        })
        .unwrap();
    git(
        &store,
        &format!("git --git-dir=. update-ref -d refs/branches/{id}/start"),
    );
    goes_on(&chat, &id, json!({})).await
}

#[tokio::test]
async fn without_a_copy_to_check_nothing_is_said_to_have_passed() {
    if !has_a_sandbox() {
        return;
    }
    let group = not_checked().await;
    let branch = &group["branches"][0];
    assert_eq!(
        (&branch["state"], &branch["verdict"]["state"]),
        (&json!("done"), &json!("unknown")),
        "{group}"
    );
    let why = branch["verdict"]["why"].as_str().unwrap();
    assert!(why.contains("copy"), "{why}");
}
