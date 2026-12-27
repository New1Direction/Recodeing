//! `/undo`, `/redo` and `/rewind` in the plain chat, typed at the real program's prompt with a
//! scripted model. None of them may reach the model.
#![cfg(unix)]

#[path = "common/chat.rs"]
mod chat;
#[path = "common/project.rs"]
mod project;

use chat::Chat;
use project::{OPEN, Project, runs};
use recode_core::{Message, MessageKind};
use serde_json::{Value, json};

fn writes(numbers: &[&str]) -> Vec<Value> {
    let turn = |n: &&str| runs(&format!("echo {n} > a"), &format!("Wrote {n}."));
    numbers.iter().flat_map(turn).collect()
}

/// What the person and the model said in a conversation; 0 is the newest one.
fn texts(project: &Project, take: usize) -> Vec<String> {
    let messages = project.store().messages(&project.takes()[take]).unwrap();
    let messages = messages.iter().map(|stored| &stored.message);
    let said = messages.filter(|message| message.meta.kind == MessageKind::Normal);
    let texts = said.map(Message::text);
    texts.filter(|text| !text.is_empty()).collect()
}

#[test]
fn undo_and_redo_say_what_the_terminal_says_and_send_nothing() {
    let project = Project::new();
    let mut chat = Chat::start(&project, json!(writes(&["1", "2"])), &[]);
    assert!(
        chat.says("/undo")
            .contains("[Nothing to undo in this project yet.]")
    );
    chat.says("Write 1");
    chat.says("Write 2");
    let listed = chat.says("/undo list");
    assert!(
        listed.contains("Undo stack (2) · Redo stack (0):"),
        "{listed}"
    );
    assert!(listed.contains(" — Write 2 (1 file(s))"), "{listed}");

    let undone = chat.says("/undo");
    assert!(undone.contains("↩ Undid turn-"), "{undone}");
    assert!(
        undone.contains("(1 file(s) restored: a). Run `/redo` to re-apply."),
        "{undone}"
    );
    assert_eq!(project.read("a"), "1\n");
    let redone = chat.says("/redo");
    assert!(redone.contains("(1 file(s) re-applied)."), "{redone}");
    assert_eq!(project.read("a"), "2\n");

    project.write("a", "2\nand a line of mine\n");
    let refused = chat.says("/undo");
    assert!(refused.contains("nothing was undone"), "{refused}");
    assert_eq!(project.read("a"), "2\nand a line of mine\n");
    let unknown = chat.says("/undo turn-1");
    assert!(
        unknown.contains("no undo checkpoint `turn-1` found"),
        "{unknown}"
    );
    assert_eq!(project.read("mine"), "nobody touches this\n");

    assert_eq!(chat.quits(), "Wrote 1.\nWrote 2.\n");
    assert_eq!(project.requests(), 4, "two turns of two requests each");
}

#[test]
fn rewind_goes_back_to_before_a_message_and_the_chat_goes_on_from_there() {
    let project = Project::new();
    let mut steps = writes(&["1", "2"]);
    steps.push(json!({"text": "Another way, then."}));
    let mut chat = Chat::start(&project, json!(steps), &[]);
    let nothing = chat.says("/rewind");
    assert!(nothing.contains("There is no message of yours to go back to yet."));
    chat.says("Write 1");
    chat.says("Write 2");
    let first = project.takes().remove(0);
    let whole = project.store().messages(&first).unwrap();

    let listed = chat.says("/rewind");
    assert!(
        listed.contains("  1. Write 2  (just now · 1 file)"),
        "{listed}"
    );
    assert!(
        listed.contains("  2. Write 1  (just now · 1 file)"),
        "{listed}"
    );
    let back = chat.says("/rewind 2");
    assert!(
        back.contains("Went back to before “Write 1”. a went back; /redo brings it forward."),
        "{back}"
    );
    assert!(
        back.contains(&format!("recode --resume {first}\n")),
        "{back}"
    );
    assert!(back.contains("Your message was:\nWrite 1\n"), "{back}");
    assert_eq!(project.read("a"), "0\n");

    chat.says("Do it otherwise");
    assert!(chat.quits().ends_with("Another way, then.\n"));
    assert_eq!(project.takes().len(), 2);
    assert_eq!(
        texts(&project, 0),
        ["Do it otherwise", "Another way, then."]
    );
    assert_eq!(project.store().messages(&first).unwrap(), whole);
    assert_eq!(project.requests(), 5);
    assert_eq!(project.read("mine"), "nobody touches this\n");
}

#[test]
fn a_rewind_that_would_lose_work_is_refused_and_the_conversation_can_go_alone() {
    let project = Project::new();
    let mut chat = Chat::start(&project, json!(writes(&["1"])), &[]);
    chat.says("Write 1");
    project.write("a", "1\nand a line of mine\n");

    let refused = chat.says("/rewind 1");
    assert!(
        refused.contains("`a` changed after the agent's turn"),
        "{refused}"
    );
    assert!(
        refused.contains("leave your files: /rewind 1 chat"),
        "{refused}"
    );
    assert_eq!(project.takes().len(), 1);

    let back = chat.says("/rewind 1 chat");
    assert!(back.contains("Your files stay as they are."), "{back}");
    assert_eq!(project.read("a"), "1\nand a line of mine\n");
    assert_eq!(project.takes().len(), 2);

    for wrong in ["/rewind 0", "/rewind last", "/rewind 1 files"] {
        assert!(chat.says(wrong).contains("Usage: /rewind"), "{wrong}");
    }
    let far = chat.says("/rewind 9");
    assert!(
        far.contains("There are 0 messages of yours to go back to"),
        "{far}"
    );
    chat.quits();
    assert_eq!(project.requests(), 2);
}

#[test]
fn a_chat_that_is_not_saved_cannot_go_back_and_help_names_the_commands() {
    let project = Project::new();
    let steps = json!([{"text": "Hello."}]);
    let mut chat = Chat::start(&project, steps, &["--no-save"]);
    let help = chat.says("/help");
    for command in ["/undo [list|ID]", "/redo ", "/rewind [n] [chat]"] {
        assert!(help.contains(command), "{command}: {help}");
    }
    chat.says("Hi");
    assert!(
        chat.says("/rewind")
            .contains("this conversation is not saved")
    );
    assert!(
        chat.says("/undo")
            .contains("Nothing to undo in this project yet.")
    );
    assert_eq!(chat.quits(), "Hello.\n");
}

/// With a real connection, because the name of a scripted model is not kept. Nothing is sent to it.
#[test]
fn a_model_that_could_not_be_saved_for_the_next_start_is_used_and_the_person_is_told() {
    let project = Project::new();
    let args = [&OPEN[..], &["--provider", "anthropic", "--model", "first"]].concat();
    let mut command = project.recode(&args);
    command.env("ANTHROPIC_API_KEY", "not-a-real-key");
    let mut chat = Chat::of(command);
    let file = project.home().join("recode-home/config/settings.json");

    let kept = chat.says("/model second");
    assert!(
        kept.contains("switched active model to anthropic / second"),
        "{kept}"
    );
    assert!(!kept.contains("forgotten"), "{kept}");
    assert!(std::fs::read_to_string(&file).unwrap().contains("second"));

    std::fs::write(&file, "{ \"ui\": ").unwrap();
    let lost = chat.says("/model third");
    assert!(
        lost.contains("switched active model to anthropic / third"),
        "{lost}"
    );
    assert!(
        lost.contains("forgotten when Recodeing ends") && lost.contains("settings.json"),
        "{lost}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ \"ui\": ");
}
