//! Taking back a file, a hunk or a line of what the page showed, and staging a hunk of it.

use super::super::snapshot::{Moment, act};
use super::{Project, git};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Every route that changes a part of what the page shows, with what it takes besides the file.
const PARTS: [(&str, &str); 4] = [
    ("revert-file", "{}"),
    ("revert-hunk", r#"{"hunk_index":0}"#),
    ("revert-line", r#"{"hunk_index":0,"line":1}"#),
    ("stage-hunk", r#"{"hunk_index":0}"#),
];

impl Project {
    /// What the page shows of the file `path`.
    pub(super) async fn seen(&self, path: &str) -> Value {
        let view = self.view().await;
        let files = view["files"].as_array().unwrap();
        let file = files.iter().find(|file| file["path"] == path);
        file.unwrap_or_else(|| panic!("{path} is shown: {view}"))
            .clone()
    }

    /// Ask for a change of the file as the page `seen` it.
    pub(super) async fn change(
        &self,
        route: &str,
        seen: &Value,
        more: Value,
    ) -> (StatusCode, Value) {
        let mut body = json!({
            "path": seen["path"],
            "untracked": seen["untracked"],
            "shown": seen["shown"],
        });
        let more = more.as_object().unwrap().clone();
        body.as_object_mut().unwrap().extend(more);
        self.post(route, body).await
    }

    /// As [`change`](Self::change), for one that works. The answer is the checkpoint with the copy.
    pub(super) async fn changed(&self, route: &str, seen: &Value, more: Value) -> String {
        let (status, answer) = self.change(route, seen, more).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let copy = answer["revert"]["safety_checkpoint"].as_str();
        copy.unwrap_or_else(|| panic!("{answer}")).to_owned()
    }

    fn bytes(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.root().join(name)).unwrap()
    }

    fn put(&self, name: &str, bytes: &[u8]) {
        std::fs::write(self.root().join(name), bytes).unwrap();
    }

    /// The staged changes.
    fn staged(&self) -> String {
        git(&self.root(), &["diff", "--cached"])
    }
}

/// Git names files from the top of the repository, and the project can be a folder of it, with files of the same name as
/// others further up.
#[tokio::test]
async fn in_a_folder_of_a_repository_the_files_of_that_folder_are_meant() {
    let project = Project::open().await;
    let root = project.root();
    let top = root.parent().unwrap();
    std::fs::rename(root.join(".git"), top.join(".git")).unwrap();
    std::fs::write(top.join("a.txt"), "top\n").unwrap();
    git(top, &["add", "-A", "a.txt", "project"]);
    git(top, &["commit", "-q", "-m", "all"]);
    let was = project.read("a.txt").unwrap();
    std::fs::write(top.join("a.txt"), "top 2\n").unwrap();
    project.write("a.txt", "mine\n");
    project.write("new.txt", "new\n");

    let view = project.view().await;
    let shown = view["files"].as_array().unwrap().iter();
    let shown: Vec<_> = shown.map(|file| file["path"].as_str().unwrap()).collect();
    assert_eq!(shown, ["a.txt", "new.txt"], "{view}");
    assert_eq!(view["outside"]["names"][0], "a.txt", "{view}");
    let seen = project.seen("a.txt").await;
    assert!(seen["diff"].as_str().unwrap().contains("+mine"), "{seen}");

    let part = json!({ "hunk_index": 0 });
    let (status, answer) = project.change("stage-hunk", &seen, part).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(project.staged().contains("+mine"));
    assert!(!project.staged().contains("+top 2"));

    let seen = project.seen("a.txt").await;
    project.changed("revert-file", &seen, json!({})).await;
    assert_eq!(project.read("a.txt").unwrap(), was);
    assert!(!root.join("project").exists(), "a copy in the wrong place");
    let above = std::fs::read_to_string(top.join("a.txt")).unwrap();
    assert_eq!(above, "top 2\n");
}

/// Numbered lines, so that changes at both ends are two hunks.
fn lines(first: &str, last: &str) -> String {
    let middle: String = (2..20).map(|n| format!("line {n}\n")).collect();
    format!("{first}\n{middle}{last}\n")
}

#[tokio::test]
async fn a_file_that_changed_since_the_page_showed_it_stays_as_it_is() {
    for (route, more) in PARTS {
        let project = Project::open().await;
        project.write("a.txt", "a2\n");
        let seen = project.seen("a.txt").await;
        // Somebody works on.
        project.write("a.txt", "a3 an hour of work\n");
        let (status, answer) = project
            .change(route, &seen, serde_json::from_str(more).unwrap())
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{route}: {answer}");
        assert_eq!(answer["error"], "changed_since_shown", "{answer}");
        assert_eq!(project.read("a.txt").unwrap(), "a3 an hour of work\n");
        assert_eq!(project.staged(), "", "{route}");
    }
    // The page showed a new file, and there is another one by that name now.
    let project = Project::open().await;
    project.write("new.txt", "a draft\n");
    let seen = project.seen("new.txt").await;
    project.write("new.txt", "the text\n");
    let (status, answer) = project.change("revert-file", &seen, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(project.read("new.txt").unwrap(), "the text\n");
}

/// The last commit is what a file goes back to, so another one is not what the page showed either.
#[tokio::test]
async fn a_file_goes_back_only_to_the_commit_that_the_page_compared_it_with() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    let seen = project.seen("a.txt").await;
    project.write("a.txt", "a3\n");
    project.commit_all();
    project.write("a.txt", "a2\n");
    let (status, answer) = project.change("revert-file", &seen, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(project.read("a.txt").unwrap(), "a2\n");
}

#[tokio::test]
async fn a_page_that_does_not_say_what_it_showed_has_to_be_loaded_again() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    // As the page of 1.31.0 asks.
    let old = [
        (
            "revert-file",
            json!({ "path": "a.txt", "untracked": false }),
        ),
        ("revert-hunk", json!({ "path": "a.txt", "hunk_index": 0 })),
        (
            "revert-line",
            json!({ "path": "a.txt", "line_number": 1, "kind": "add", "content": "+a2" }),
        ),
        ("stage-hunk", json!({ "path": "a.txt", "hunk_index": 0 })),
    ];
    for (route, body) in old {
        let (status, answer) = project.post(route, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{route}: {answer}");
        assert_eq!(answer["error"], "page_outdated", "{answer}");
        let said = answer["message"].as_str().unwrap();
        assert!(said.contains("Reload"), "{said}");
    }
    assert_eq!(project.read("a.txt").unwrap(), "a2\n");
    assert_eq!(project.staged(), "");
}

#[tokio::test]
async fn what_a_revert_takes_away_can_be_brought_back() {
    let edited = lines("first, edited", "last, edited");
    for (route, more, after) in [
        ("revert-file", json!({}), lines("first", "last")),
        (
            "revert-hunk",
            json!({ "hunk_index": 0 }),
            lines("first", "last, edited"),
        ),
        (
            "revert-line",
            json!({ "hunk_index": 0, "line": 1 }),
            edited["first, edited\n".len()..].to_owned(),
        ),
    ] {
        let project = Project::open().await;
        project.write("long.txt", &lines("first", "last"));
        project.commit_all();
        project.write("long.txt", &edited);
        let seen = project.seen("long.txt").await;
        let copy = project.changed(route, &seen, more).await;
        assert_eq!(project.read("long.txt").unwrap(), after, "{route}");

        // The copy is of this file alone, so going back to it leaves later work elsewhere.
        project.write("b.txt", "b2 later\n");
        let back = project.rewind(&copy).await;
        assert_eq!(project.read("long.txt").unwrap(), edited, "{route}");
        assert_eq!(project.read("b.txt").unwrap(), "b2 later\n");
        assert_eq!(back["rewind"]["only_these"], true, "{back}");
    }
}

#[tokio::test]
async fn a_new_file_that_was_deleted_and_an_old_one_that_came_back_can_be_undone() {
    let project = Project::open().await;
    std::fs::create_dir(project.root().join("notes")).unwrap();
    project.write("notes/new.txt", "an hour of work\n");
    let seen = project.seen("notes/new.txt").await;
    let copy = project.changed("revert-file", &seen, json!({})).await;
    assert_eq!(project.read("notes/new.txt"), None);
    project.rewind(&copy).await;
    assert_eq!(project.read("notes/new.txt").unwrap(), "an hour of work\n");

    std::fs::remove_file(project.root().join("a.txt")).unwrap();
    let seen = project.seen("a.txt").await;
    let copy = project.changed("revert-file", &seen, json!({})).await;
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
    project.rewind(&copy).await;
    assert_eq!(project.read("a.txt"), None, "it was deleted before");
}

/// Lines end as the file has them, whatever Git makes of that.
#[tokio::test]
async fn line_ends_and_other_bytes_stay_as_they_are() {
    // What is committed, what the file has then, and what it is without the first line that was removed
    // and without the whole hunk. Lines 0 to 4 of the hunk: `a`, `-b`, `-c`, `+B`, `d`.
    let cases: [(&str, [&[u8]; 4]); 4] = [
        (
            "false",
            [
                b"a\r\nb\r\nc\r\nd\r\n",
                b"a\r\nB\r\nd\r\n",
                b"a\r\nb\r\nB\r\nd\r\n",
                b"a\r\nb\r\nc\r\nd\r\n",
            ],
        ),
        // Git stores these without the CRs and shows them so.
        (
            "true",
            [
                b"a\r\nb\r\nc\r\nd\r\n",
                b"a\r\nB\r\nd\r\n",
                b"a\r\nb\r\nB\r\nd\r\n",
                b"a\r\nb\r\nc\r\nd\r\n",
            ],
        ),
        // Not UTF-8.
        (
            "false",
            [
                b"a\nb\xe9\nc\nd\xe8",
                b"a\nB\nd\xe8",
                b"a\nb\xe9\nB\nd\xe8",
                b"a\nb\xe9\nc\nd\xe8",
            ],
        ),
        // The last line has no end, before and after.
        (
            "false",
            [b"a\nb\nc\nd", b"a\nB\nd", b"a\nb\nB\nd", b"a\nb\nc\nd"],
        ),
    ];
    for (autocrlf, [committed, now, without_line, without_hunk]) in cases {
        let project = Project::open().await;
        git(&project.root(), &["config", "core.autocrlf", autocrlf]);
        project.put("ends.txt", committed);
        project.commit_all();
        project.put("ends.txt", now);
        let seen = project.seen("ends.txt").await;
        let line = json!({ "hunk_index": 0, "line": 1 });
        let copy = project.changed("revert-line", &seen, line).await;
        assert_eq!(project.bytes("ends.txt"), without_line, "{autocrlf}");
        project.rewind(&copy).await;
        assert_eq!(project.bytes("ends.txt"), now);

        let seen = project.seen("ends.txt").await;
        let hunk = json!({ "hunk_index": 0 });
        project.changed("revert-hunk", &seen, hunk).await;
        assert_eq!(project.bytes("ends.txt"), without_hunk, "{autocrlf}");
    }
}

/// A part of a file in another encoding cannot be told from what Git shows, so nothing is guessed.
#[tokio::test]
async fn a_part_that_does_not_fit_the_file_is_refused() {
    let project = Project::open().await;
    let utf16 = |text: &str| -> Vec<u8> {
        let units = text.encode_utf16();
        let units = std::iter::once(0xfeff).chain(units);
        units.flat_map(u16::to_le_bytes).collect()
    };
    project.write(
        ".gitattributes",
        "*.u16 text working-tree-encoding=UTF-16LE-BOM\n",
    );
    project.put("a.u16", &utf16("a\nb\n"));
    project.commit_all();
    project.put("a.u16", &utf16("a\nc\n"));
    let seen = project.seen("a.u16").await;
    for route in ["revert-hunk", "revert-line"] {
        let part = json!({ "hunk_index": 0, "line": 1 });
        let (status, answer) = project.change(route, &seen, part).await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(answer["error"], "part_does_not_fit", "{answer}");
    }
    assert_eq!(project.bytes("a.u16"), utf16("a\nc\n"));
    project.changed("revert-file", &seen, json!({})).await;
    assert_eq!(project.bytes("a.u16"), utf16("a\nb\n"));
}

#[tokio::test]
async fn a_private_file_is_still_private_after_a_revert() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    let only_me = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(project.root().join("a.txt"), only_me).unwrap();
    let seen = project.seen("a.txt").await;
    project.changed("revert-file", &seen, json!({})).await;
    let meta = std::fs::metadata(project.root().join("a.txt")).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
}

#[tokio::test]
async fn a_revert_also_takes_back_what_is_staged_of_the_file() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    project.write("b.txt", "b2\n");
    git(&project.root(), &["add", "."]);
    let seen = project.seen("a.txt").await;
    project.changed("revert-file", &seen, json!({})).await;
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
    let staged = git(&project.root(), &["diff", "--cached", "--name-only"]);
    assert_eq!(staged, "b.txt\n");

    // One that is staged and not committed goes back to what is staged.
    project.write("added.txt", "staged\n");
    git(&project.root(), &["add", "added.txt"]);
    project.write("added.txt", "edited\n");
    let seen = project.seen("added.txt").await;
    project.changed("revert-file", &seen, json!({})).await;
    assert_eq!(project.read("added.txt").unwrap(), "staged\n");
}

/// The page counts the hunks since the last commit, and Git those that are not staged yet.
#[tokio::test]
async fn the_hunk_that_was_clicked_is_staged_when_another_one_is_already() {
    let project = Project::open().await;
    project.write("long.txt", &lines("first", "last"));
    project.commit_all();
    project.write("long.txt", &lines("first, edited", "last, edited"));
    let staged_is = |first, last| {
        let staged = git(&project.root(), &["show", ":long.txt"]);
        assert_eq!(staged, lines(first, last));
    };
    let hunk = |index| json!({ "hunk_index": index });
    let seen = project.seen("long.txt").await;
    let (status, answer) = project.change("stage-hunk", &seen, hunk(0)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    staged_is("first, edited", "last");

    let seen = project.seen("long.txt").await;
    let (status, answer) = project.change("stage-hunk", &seen, hunk(0)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["error"], "stale_hunk", "{answer}");
    staged_is("first, edited", "last");
    let (status, answer) = project.change("stage-hunk", &seen, hunk(1)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    staged_is("first, edited", "last, edited");
}

#[tokio::test]
async fn a_file_that_cannot_be_copied_is_not_deleted() {
    const TOO_LARGE: usize = 8 * 1024 * 1024 + 1;
    let project = Project::open().await;
    project.put("large.bin", &vec![b'x'; TOO_LARGE]);
    project.write("closed.txt", "x\n");
    let closed = project.root().join("closed.txt");
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    for (name, why) in [("large.bin", "8 MiB"), ("closed.txt", "cannot be read")] {
        let seen = project.seen(name).await;
        let (status, answer) = project.change("revert-file", &seen, json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(answer["error"], "no_copy", "{answer}");
        assert!(answer["message"].as_str().unwrap().contains(why));
        assert!(project.root().join(name).exists(), "{name}");
    }
}

/// Clicking away at single lines does not use up the checkpoints that undo a rewind.
#[tokio::test]
async fn copies_of_reverts_are_counted_apart() {
    let project = Project::open().await;
    let saved = project.checkpoint("good").await;
    project.write("b.txt", "b2\n");
    let undo = project.rewind(&saved).await;
    for _ in 0..22 {
        project.write("a.txt", "a2\n");
        let seen = project.seen("a.txt").await;
        project.changed("revert-file", &seen, json!({})).await;
    }
    let view = project.view().await;
    let list = view["checkpoints"].as_array().unwrap();
    let ids: Vec<&Value> = list.iter().map(|entry| &entry["id"]).collect();
    assert!(ids.contains(&&json!(saved)) && ids.contains(&&undo["rewind"]["safety_checkpoint"]));
    assert_eq!(ids.len(), 22, "20 copies of reverts: {ids:?}");
    assert_eq!(list[0]["label"], "Before reverting a.txt");
}

/// Files are put back meanwhile, so what the page showed is old when that is done.
#[tokio::test]
async fn a_revert_and_a_stage_wait_for_a_rewind() {
    for (route, more) in PARTS {
        let project = Project::open().await;
        let saved = project.checkpoint("good").await;
        project.write("a.txt", "a2\n");
        let seen = project.seen("a.txt").await;
        let (rewind, held) = project.held_rewind(&saved).await;
        let more = serde_json::from_str(more).unwrap();
        let mut change = Box::pin(project.change(route, &seen, more));
        let early = tokio::time::timeout(std::time::Duration::from_millis(1500), &mut change);
        let early = early.await;
        drop(held);
        let (status, answer) = rewind.await.unwrap();
        assert!(early.is_err(), "{route} did not wait");
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (status, answer) = change.await;
        assert_eq!(status, StatusCode::CONFLICT, "{route}: {answer}");
        assert_eq!(answer["error"], "changed_since_shown", "{answer}");
        assert_eq!(project.read("a.txt").unwrap(), "a1\n");
    }
}

/// Git takes such a name for a pattern unless it is told not to.
#[tokio::test]
async fn a_file_with_a_star_in_its_name_is_the_only_one_that_goes_back() {
    let project = Project::open().await;
    project.write("*.txt", "one\n");
    project.commit_all();
    project.write("*.txt", "two\n");
    project.write("b.txt", "b2 an hour of work\n");
    let seen = project.seen("*.txt").await;
    let (status, answer) = project
        .change("stage-hunk", &seen, json!({ "hunk_index": 0 }))
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let seen = project.seen("*.txt").await;
    project.changed("revert-file", &seen, json!({})).await;
    assert_eq!(project.read("*.txt").unwrap(), "one\n");
    assert_eq!(project.read("b.txt").unwrap(), "b2 an hour of work\n");
}

/// Have `edit` happen when the file is written, after the last look at it.
fn while_it_is_written(edit: impl FnOnce() + 'static) {
    let mut edit = Some(edit);
    act(move |moment, _| {
        if moment == Moment::Looked
            && let Some(edit) = edit.take()
        {
            edit();
        }
        Ok(())
    });
}

#[tokio::test]
async fn an_edit_while_a_revert_writes_is_kept() {
    for (route, more) in &PARTS[..3] {
        let project = Project::open().await;
        project.write("a.txt", "a2\n");
        let seen = project.seen("a.txt").await;
        let file = project.root().join("a.txt");
        while_it_is_written(move || std::fs::write(file, "an hour of work\n").unwrap());
        let more = serde_json::from_str(more).unwrap();
        let (status, answer) = project.change(route, &seen, more).await;
        assert_eq!(project.read("a.txt").unwrap(), "an hour of work\n");
        assert_ne!(status, StatusCode::OK, "{route}: {answer}");
        assert_eq!(answer["error"], "revert_failed", "{answer}");
        assert_eq!(answer["put_back"], true, "{answer}");
        assert!(answer["message"].as_str().unwrap().contains("`a.txt`"));
    }
    // A new file is deleted only as it was copied.
    let project = Project::open().await;
    project.write("new.txt", "a draft\n");
    let seen = project.seen("new.txt").await;
    let file = project.root().join("new.txt");
    while_it_is_written(move || std::fs::write(file, "the text\n").unwrap());
    let (status, answer) = project.change("revert-file", &seen, json!({})).await;
    assert_ne!(status, StatusCode::OK, "{answer}");
    assert_eq!(project.read("new.txt").unwrap(), "the text\n");
}

/// A full disk says so, and the file is as it was.
#[tokio::test]
async fn a_revert_that_cannot_write_changes_nothing() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    let seen = project.seen("a.txt").await;
    act(|moment, _| match moment {
        Moment::Writing => Err(std::io::ErrorKind::StorageFull.into()),
        _ => Ok(()),
    });
    let (status, answer) = project.change("revert-file", &seen, json!({})).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    assert_eq!(project.read("a.txt").unwrap(), "a2\n");
    let there = std::fs::read_dir(project.root()).unwrap();
    assert_eq!(there.count(), 3, "`.git`, `a.txt` and `b.txt`");
}

/// The copy has the file, so the answer says when something else was staged of it.
#[tokio::test]
async fn an_answer_says_what_the_copy_does_not_have() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    git(&project.root(), &["add", "."]);
    let seen = project.seen("a.txt").await;
    let (_, answer) = project.change("revert-file", &seen, json!({})).await;
    assert_eq!(answer["revert"]["staged_was_other"], false, "{answer}");

    project.write("a.txt", "a2 staged\n");
    git(&project.root(), &["add", "."]);
    project.write("a.txt", "a3\n");
    let seen = project.seen("a.txt").await;
    let (_, answer) = project.change("revert-file", &seen, json!({})).await;
    assert_eq!(answer["revert"]["staged_was_other"], true, "{answer}");
    assert_eq!(answer["revert"]["still_staged"], Value::Null, "{answer}");

    // Another Git is at work.
    project.write("a.txt", "a4\n");
    git(&project.root(), &["add", "."]);
    let seen = project.seen("a.txt").await;
    project.write(".git/index.lock", "");
    let (status, answer) = project.change("revert-file", &seen, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let said = answer["revert"]["still_staged"].as_str().expect("why");
    assert!(said.contains("index.lock"), "{said}");
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
}

#[tokio::test]
async fn a_button_that_would_do_nothing_says_so() {
    let project = Project::open().await;
    project.write("added.txt", "new\n");
    git(&project.root(), &["add", "added.txt"]);
    let seen = project.seen("added.txt").await;
    let (status, answer) = project.change("revert-file", &seen, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["error"], "nothing_to_revert", "{answer}");
    // Without all that was added to it, it is not there, as `git apply --reverse` has it.
    let hunk = json!({ "hunk_index": 0 });
    let copy = project.changed("revert-hunk", &seen, hunk).await;
    assert_eq!(project.read("added.txt"), None);
    project.rewind(&copy).await;
    assert_eq!(project.read("added.txt").unwrap(), "new\n");
}

#[tokio::test]
async fn links_go_back_as_links() {
    let project = Project::open().await;
    let link = project.root().join("link");
    std::os::unix::fs::symlink("a.txt", &link).unwrap();
    project.commit_all();
    std::fs::remove_file(&link).unwrap();
    project.write("link", "a file\n");
    let seen = project.seen("link").await;
    for route in ["revert-hunk", "revert-line"] {
        let part = json!({ "hunk_index": 0, "line": 0 });
        let (status, answer) = project.change(route, &seen, part).await;
        assert!(status.is_client_error(), "{answer}");
    }
    let copy = project.changed("revert-file", &seen, json!({})).await;
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("a.txt"));
    project.rewind(&copy).await;
    assert_eq!(project.read("link").unwrap(), "a file\n");
    assert!(!link.is_symlink());

    // One that is new leads somewhere that no copy has.
    std::os::unix::fs::symlink("b.txt", project.root().join("new")).unwrap();
    let seen = project.seen("new").await;
    let (status, answer) = project.change("revert-file", &seen, json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert!(project.root().join("new").is_symlink());
}

/// A revert of one file does not make the files whole that a rewind left half way.
#[tokio::test]
async fn a_revert_leaves_the_mark_of_a_rewind_that_stopped() {
    let project = Project::open().await;
    let saved = project.checkpoint("good").await;
    project.write("b.txt", "b2\n");
    let copy = project.rewind(&saved).await["rewind"]["safety_checkpoint"].clone();
    let mark = project.kept_in().join("unfinished-rewind");
    std::fs::write(&mark, copy.as_str().unwrap()).unwrap();
    project.write("a.txt", "a2\n");
    let seen = project.seen("a.txt").await;
    project.changed("revert-file", &seen, json!({})).await;
    assert_eq!(std::fs::read_to_string(mark).unwrap(), copy);
}

/// Git shows no diff of the other files when it cannot read one of them.
#[tokio::test]
async fn a_file_that_cannot_be_read_does_not_keep_others_from_going_back() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    project.write("b.txt", "b2 longer\n");
    let closed = project.root().join("b.txt");
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    let seen = project.seen("b.txt").await;
    let (status, answer) = project.change("revert-file", &seen, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    let seen = project.seen("a.txt").await;
    project.changed("revert-file", &seen, json!({})).await;
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(project.read("b.txt").unwrap(), "b2 longer\n");
}
