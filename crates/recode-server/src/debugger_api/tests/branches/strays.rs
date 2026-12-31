//! Programs that put themselves in the background, as a database does: without a parent and in a session of their own,
//! nobody finds them any more but by the sandbox that they are in.

use super::again::Other;
use super::check::{has_a_sandbox, verdicts};
use super::*;

/// A line that leaves such a program running and prints its number. By itself it would end after a minute.
fn leaves_one(chat: &Recorded) -> String {
    let program = crate::worktree_api::verify::launcher().unwrap();
    // The last word is only there for `processes`, which goes by it.
    format!(
        "'{}' __helper leave '{}'",
        program.display(),
        chat.at("").display()
    )
}

/// The same for the script of an agent, whose commands have a sandbox for the folder that it works in.
fn leaves_one_in_a_sandbox(chat: &Recorded) -> String {
    let program = crate::worktree_api::verify::launcher().unwrap();
    let sandbox = r#"__jail --mode rw --net deny --rw "$(pwd -P)" --"#;
    format!("'{}' {sandbox} {}", program.display(), leaves_one(chat))
}

#[tokio::test]
async fn what_a_check_leaves_running_ends_with_the_check() {
    if !has_a_sandbox() {
        return;
    }
    let chat = went().await;
    chat.agent("printf 'new\\n' > new.txt; says 'done' 1");
    let event = chat.event_of("c3").await;
    let check = format!("[ -e new.txt ] && {}", leaves_one(&chat));
    let id = chat.begins(event, json!({ "check": check })).await;
    let group = chat.ended(&id).await;
    assert_eq!(verdicts(&group), ["passed"], "{group}");
    let said = group["branches"][0]["verdict"]["text"].as_str().unwrap();
    assert!(
        said.trim().parse::<u32>().is_ok_and(|left| left > 1),
        "{said}"
    );
    assert!(chat.processes().is_empty(), "{:#?}", chat.processes());
}

#[tokio::test]
async fn what_an_agent_leaves_running_ends_with_the_agent() {
    if !has_a_sandbox() {
        return;
    }
    let chat = went().await;
    let leaves = leaves_one_in_a_sandbox(&chat);
    chat.agent(&format!(
        r#"{leaves} > "$marks/left $n" && : > "$marks/at work $n"; waits_for "go $n"
        printf 'new\n' > new.txt; says 'done' 1"#
    ));
    let event = chat.event_of("c3").await;
    let id = chat
        .begins(event, json!({ "branches": many(2), "at_once": 2 }))
        .await;
    let at_work = |n: u32| chat.at("marks").join(format!("at work {n}")).exists();
    chat.until(&id, "both have left one", |_| at_work(1) && at_work(2))
        .await;
    let left = |line: &String| line.contains("__helper leave");
    let running = chat.processes();
    assert_eq!(
        running.iter().filter(|line| left(line)).count(),
        2,
        "{running:#?}"
    );

    // One ends by itself, the other one is stopped.
    chat.mark("go 1");
    chat.asks_of(&id, "stop", json!({ "branch": 2 })).await;
    let group = chat.ended(&id).await;
    assert_eq!(states(&group), ["done", "stopped"], "{group}");
    assert!(chat.processes().is_empty(), "{:#?}", chat.processes());
}

#[tokio::test]
async fn what_a_killed_dashboard_left_running_ends_when_somebody_looks() {
    if !has_a_sandbox() {
        return;
    }
    let mut chat = went().await;
    chat.agent("printf 'new\\n' > new.txt; says 'done' 1");
    let event = chat.event_of("c3").await;
    let check = format!(
        "{} > left.txt; i=0; while [ $i -lt 150 ]; do i=$((i+1)); sleep 0.2; done",
        leaves_one(&chat)
    );
    let mut other = Other::of(&chat);
    let own = std::mem::replace(&mut chat.origin, other.origin.clone());
    let id = chat.begins(event, json!({ "check": check })).await;
    let left = chat.folder_of(&id).join("1.check/project/left.txt");
    chat.until(&id, "its check has left one", |_| {
        fs::read_to_string(&left).is_ok_and(|text| text.ends_with('\n'))
    })
    .await;
    other.process.kill().unwrap();
    other.process.wait().unwrap();
    // The check itself, and what it left.
    assert!(chat.processes().len() >= 2, "{:#?}", chat.processes());

    chat.origin = own;
    let group = chat.group(&id).await;
    assert_eq!(states(&group), ["interrupted"], "{group}");
    assert!(chat.processes().is_empty(), "{:#?}", chat.processes());
}
