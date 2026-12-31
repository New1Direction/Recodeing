//! What goes when nobody looks at the branches any more.

use super::again::Other;
use super::*;
use crate::debugger_api::branches::tidy::{tidy, tidy_when_due};

const DAY: u64 = 24 * 60 * 60 * 1_000;

fn now() -> u64 {
    crate::debugger_api::viewed::now() / 1_000
}

/// Where each branch of a group works, as the group says.
fn folders(group: &Value) -> Vec<Option<&str>> {
    let branches = group["branches"].as_array().unwrap().iter();
    branches.map(|branch| branch["folder"].as_str()).collect()
}

#[tokio::test]
async fn the_copy_of_one_that_did_not_end_by_itself_goes_after_a_week() {
    let chat = went().await;
    chat.agent(
        r#"printf 'half\n' > half-$n; [ -e "$marks/go" ] || [ "$n" = 3 ] || fails 'no luck' 1
        says 'done' 1"#,
    );
    let event = chat.event_of("c3").await;
    let id = chat.begins(event, json!({ "branches": many(4) })).await;
    let group = chat.ended(&id).await;
    assert_eq!(
        states(&group),
        ["failed", "failed", "done", "failed"],
        "{group}"
    );
    let [one, other, gone] = [0, 1, 3].map(|n| PathBuf::from(folders(&group)[n].unwrap()));
    // Somebody deletes one of the copies.
    fs::remove_dir_all(gone.parent().unwrap()).unwrap();
    // Somebody works on in one of the copies.
    tokio::time::sleep(Duration::from_millis(20)).await;
    fs::write(other.join("half-2"), "whole\n").unwrap();

    tidy(&chat.state, now() + 6 * DAY);
    assert_eq!(chat.group(&id).await, group);
    assert!(one.join("half-1").exists());

    tidy(&chat.state, now() + 8 * DAY);
    let after = chat.group(&id).await;
    assert_eq!(
        folders(&after),
        [None, other.to_str(), None, None],
        "{after}"
    );
    assert!(!one.parent().unwrap().exists());
    assert_eq!(fs::read_to_string(other.join("half-2")).unwrap(), "whole\n");
    // What it changed is still known.
    let without_folder = |mut group: Value| {
        group["branches"][0]["folder"] = Value::Null;
        group["branches"][3]["folder"] = Value::Null;
        group
    };
    assert_eq!(after, without_folder(group));

    // There is nothing to go on with, but it can begin again.
    let again = |how: &str| json!({ "branch": 1, "how": how, "ceiling_micro_usd": 5_000_000, "is_agreed": true });
    let (status, said) = chat.asks_of(&id, "again", again("go_on")).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::CONFLICT, &json!("cannot_go_on"))
    );
    chat.mark("go");
    let (status, said) = chat.asks_of(&id, "again", again("afresh")).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let after = chat.ended(&id).await;
    assert_eq!(
        states(&after),
        ["done", "failed", "done", "failed"],
        "{after}"
    );
    assert_eq!(after["branches"][0]["files"]["paths"], json!(["half-1"]));
}

/// Nobody has to open the chat for that.
#[tokio::test]
async fn what_a_killed_dashboard_left_is_seen_to_by_another_one() {
    let mut chat = went().await;
    chat.agent(
        r#"starts_child; printf 'half\n' > half-$n; : > "$marks/at work $n"; waits_for never"#,
    );
    let event = chat.event_of("c3").await;
    let mut other = Other::of(&chat);
    let own = std::mem::replace(&mut chat.origin, other.origin.clone());
    let id = chat
        .begins(event, json!({ "branches": many(3), "at_once": 1 }))
        .await;
    let at_work = |_: &Value| chat.at("marks").join("at work 1").exists();
    chat.until(&id, "one works", at_work).await;
    let folder = chat.folder_of(&id);
    // It works on them, so it is none of this one's business.
    tidy(&chat.state, now() + 8 * DAY);
    assert_eq!(states(&chat.group(&id).await)[0], "working");
    assert!(folder.join("start").exists() && folder.join("1/project/half-1").exists());

    other.process.kill().unwrap();
    other.process.wait().unwrap();
    chat.origin = own;
    let begun = tokio::time::Instant::now();
    while folder.join("start").exists() {
        assert!(begun.elapsed() < PATIENCE, "the files to start with stay");
        tokio::time::sleep(Duration::from_millis(50)).await;
        tidy(&chat.state, now());
    }
    let written = fs::read(folder.join("group.json")).unwrap();
    let written: Value = serde_json::from_slice(&written).unwrap();
    assert_eq!(states(&written), ["interrupted"; 3], "{written}");
    assert!(chat.processes().is_empty(), "{:#?}", chat.processes());
    assert!(folder.join("1/project/half-1").exists(), "it can go on");

    tidy(&chat.state, now() + 8 * DAY);
    assert!(!folder.join("1").exists());
    let group = chat.group(&id).await;
    assert_eq!(folders(&group), [None; 3], "{group}");
}

#[tokio::test]
async fn somebody_sees_to_the_branches_once_a_day() {
    let chat = went().await;
    chat.agent("says 'done' 1");
    let event = chat.event_of("c3").await;
    let id = chat.begins(event, json!({})).await;
    let group = chat.ended(&id).await;
    let left = ["start", "2.check", "3.gone-aa"].map(|name| chat.folder_of(&id).join(name));
    let leaves = || {
        left.iter()
            .for_each(|folder| fs::create_dir_all(folder.join("project")).unwrap());
    };
    leaves();
    let gone = chat.data().join("branches").join("bg_1.gone-bb");
    fs::create_dir(&gone).unwrap();
    tidy_when_due(&chat.state).unwrap().await.unwrap();
    assert!(!left.iter().any(|folder| folder.exists()));
    assert_eq!(chat.group(&id).await, group);
    let begun = tokio::time::Instant::now();
    while gone.exists() {
        assert!(begun.elapsed() < PATIENCE);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    leaves();
    assert!(tidy_when_due(&chat.state).is_none(), "it was only just now");
    assert!(left.iter().all(|folder| folder.exists()));
}
