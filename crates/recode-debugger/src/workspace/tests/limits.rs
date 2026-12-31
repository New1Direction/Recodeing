//! What the recording does not know about a project, and says so.

use super::*;

const SECRET: &str = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";

#[test]
fn a_file_that_can_hold_credentials_is_never_copied() {
    let place = plain();
    place.write(".env", "TOKEN=hunter2");
    place.write("keys/server.pem", "hunter2");
    let mut chat = Chat::new(place, "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| {
        chat.write(".env", "TOKEN=hunter2-changed");
        chat.write("keys/new.key", "hunter2");
        fs::remove_file(chat.project.join("keys/server.pem")).unwrap();
    });
    chat.end(turn);
    let found = sh(&chat.folder, "grep -r hunter2 . || echo nothing");
    assert_eq!(found, "nothing\n");
    let index = chat.index();
    let moment = chat.moment(&index, "rn_1.2");
    let held = |path: &str| moment.files[path].held.clone();
    let without = |held: Held<'_>, length: u64| matches!(held, Held::Without { why: Why::Private, bytes, time: Some(_), shown: None } if bytes == length);
    assert!(without(held(".env"), 21));
    assert!(without(held("keys/new.key"), 7));
    assert_eq!(held("keys/server.pem"), Held::Gone);
    // What was in it is not known at any time, and that is said.
    assert!(without(
        chat.moment(&index, "rn_1.1").files["keys/server.pem"]
            .held
            .clone(),
        7
    ));
}

#[test]
fn a_file_with_a_credential_in_it_is_kept_without_it_and_only_for_reading() {
    let place = filled();
    place.write(
        "src/one.rs",
        &format!("const KEY: &str = \"{SECRET}\";\n// one\n"),
    );
    place.git(&["commit", "-qam", "a key"]);
    place.write("mine.txt", &format!("{SECRET}\nline\n"));
    place.write("mine.bin", "");
    fs::write(
        place.top().join("mine.bin"),
        [b"\xff\x00 ", SECRET.as_bytes()].concat(),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(30));
    place.git(&["update-index", "-q", "--really-refresh"]);
    let mut chat = Chat::new(place, "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| {
        chat.write(
            "src/one.rs",
            format!("const KEY: &str = \"{SECRET}\";\n// two\n"),
        );
    });
    chat.call(&mut turn, |chat| chat.write("src/one.rs", "// none\n"));
    chat.end(turn);
    let found = sh(
        &chat.folder,
        "grep -rac abcdefghijklmnopqrstuvwxyz . || true",
    );
    assert!(found.lines().all(|line| line.ends_with(":0")), "{found}");

    let index = chat.index();
    let held = |id: &str, path: &str| chat.moment(&index, id).files[path].held.clone();
    let shown = |held: Held<'_>| {
        let Held::Without {
            why: Why::Secret,
            bytes,
            time: Some(_),
            shown,
        } = held
        else {
            panic!("{held:?}");
        };
        let text = shown.map(|shown| index.content(&Held::Copy(shown)).unwrap());
        (bytes, text.map(|text| String::from_utf8(text).unwrap()))
    };
    let (bytes, text) = shown(held("rn_1.1", "mine.txt"));
    assert_eq!(bytes, SECRET.len() as u64 + 6);
    assert!(text.is_some_and(|text| text.ends_with("\nline\n")));
    assert_eq!(
        shown(held("rn_1.1", "mine.bin")),
        (SECRET.len() as u64 + 3, None)
    );
    // Git has it as it was before the first call, and nothing has it as it was between the two.
    let before = held("rn_1.1", "src/one.rs");
    let id = chat.place.git(&["rev-parse", "HEAD:src/one.rs"]);
    assert_eq!(before, Held::Git(id.into()));
    let (_, text) = shown(held("rn_1.2", "src/one.rs"));
    assert!(text.is_some_and(|text| text.starts_with("const KEY") && text.ends_with("// two\n")));
    assert_eq!(
        index.content(&held("rn_1.3", "src/one.rs")).unwrap(),
        b"// none\n"
    );
}

/// The name of a file is said nowhere either, and its folder is in doubt instead.
#[test]
fn a_name_with_a_credential_in_it_is_not_written_down() {
    let place = filled();
    place.write(&format!("notes/{SECRET}.txt"), "one");
    place.write("notes/other.txt", "two");
    let mut chat = Chat::new(place, "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| {
        chat.write(&format!("src/{SECRET}.txt"), "three")
    });
    chat.end(turn);
    let found = sh(
        &chat.folder,
        "grep -rac abcdefghijklmnopqrstuvwxyz . || true",
    );
    assert!(found.lines().all(|line| line.ends_with(":0")), "{found}");
    let index = chat.index();
    let folders = |id: &str| chat.moment(&index, id).gaps;
    let notes = Gap::Folder("notes/".into());
    assert_eq!(folders("rn_1.1"), std::slice::from_ref(&notes));
    assert_eq!(folders("rn_1.2"), [notes, Gap::Folder("src/".into())]);
    let first = chat.moment(&index, "rn_1.1");
    assert_eq!(
        index.content(&first.files["notes/other.txt"].held).unwrap(),
        b"two"
    );
}

#[test]
fn a_large_file_is_known_by_its_length_and_time_until_it_changes() {
    let place = plain();
    let large = "z".repeat(MOST_OF_ONE as usize + 5);
    place.write("data.bin", &large);
    let mut chat = Chat::new(place, "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| chat.write("data.bin", "small now"));
    chat.call(&mut turn, |chat| {
        chat.write("data.bin", large.replace('z', "y"))
    });
    chat.end(turn);
    let index = chat.index();
    let held = |id: &str| chat.moment(&index, id).files["data.bin"].held.clone();
    let is_large = |held: &Held<'_>| matches!(held, Held::Without { why: Why::Large, bytes, .. } if *bytes == MOST_OF_ONE + 5);
    assert!(is_large(&held("rn_1.1")), "{:?}", held("rn_1.1"));
    assert_eq!(index.content(&held("rn_1.2")).unwrap(), b"small now");
    assert!(is_large(&held("rn_1.3")));
    assert_ne!(held("rn_1.1"), held("rn_1.3"), "written at another time");
}

#[test]
fn a_home_folder_that_nobody_looks_through_is_in_doubt_and_not_empty() {
    let place = filled();
    let mut chat = Chat::new(place, "");
    let mut turn = chat.turn_with(Look::NamedFiles);
    turn.guard.as_mut().unwrap().capture_before_edit("a.txt");
    chat.call(&mut turn, |chat| chat.write("a.txt", "changed\n"));
    chat.end(turn);
    let index = chat.index();
    let everything = Gap::Folder("./".into());
    let before = chat.moment(&index, "rn_1.1");
    assert_eq!(before.gaps, [everything]);
    // What the call changed is known all the same, before and after it.
    let known: Vec<&String> = before.files.keys().collect();
    assert_eq!(known, ["a.txt"]);
    assert_eq!(
        index.content(&before.files["a.txt"].held).unwrap(),
        b"this is a.txt\n"
    );
    let after = chat.moment(&index, "rn_1.2");
    assert_eq!(
        index.content(&after.files["a.txt"].held).unwrap(),
        b"changed\n"
    );
}

#[test]
fn a_call_after_which_nobody_looked_leaves_a_gap() {
    let mut chat = Chat::new(filled(), "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| chat.write("a.txt", "one\n"));
    chat.trace.note(What::Tool {
        id: "rn_1/cut".into(),
        request: "rn_1.2".into(),
        name: "execute_command".into(),
        label: "work".into(),
        effect: "non_idempotent_effect".into(),
        input: "i".into(),
    });
    turn.guard.as_mut().unwrap().call_begins("execute_command");
    chat.write("b.txt", "two\n");
    chat.request(&mut turn);
    let index = chat.index();
    let cut = index.find("cut").unwrap().unwrap().id;
    assert_eq!(chat.moment(&index, "rn_1.3").gaps, [Gap::Call(cut)]);
    // The end of the turn looks once more, and from then on it is known again.
    drop(turn.guard.take());
    let index = chat.index();
    assert_eq!(chat.moment(&index, "rn_1.2").gaps, []);
    let turn = index.event(cut).unwrap().unwrap().turn.unwrap();
    let after = index.moment_after(turn).unwrap();
    assert_eq!(after.gaps, []);
    assert_eq!(index.content(&after.files["b.txt"].held).unwrap(), b"two\n");
}
