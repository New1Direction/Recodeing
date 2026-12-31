//! What agents changed in a folder without a repository: shown, taken back, kept, and saved in checkpoints.

use crate::Place;
use recode_ext::turn_undo::TurnUndoGuard;
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

/// A folder `notes` without a repository, with `list.txt` of forty lines, `old.txt`, and what a program made.
pub async fn notes() -> (Place, PathBuf) {
    let place = Place::open("notes").await;
    let folder = place.home.join("notes");
    fill(&folder);
    (place, folder)
}

pub fn fill(folder: &Path) {
    let lines: Vec<String> = (1..=40).map(|line| format!("line {line}\n")).collect();
    fs::write(folder.join("list.txt"), lines.concat()).unwrap();
    fs::write(folder.join("old.txt"), "old\n").unwrap();
    fs::create_dir_all(folder.join("node_modules/x")).unwrap();
    fs::write(folder.join("node_modules/x/index.js"), "made\n").unwrap();
}

/// A turn of an agent in `folder` that does `work`.
pub fn turn(place: &Place, folder: &Path, work: impl FnOnce()) {
    let guard = TurnUndoGuard::capture(folder, &place.data.join("undo"), "Change things");
    work();
    drop(guard);
}

pub fn swap(file: &Path, old: &str, new: &str) {
    let text = fs::read_to_string(file).unwrap();
    assert!(text.contains(old), "{old:?} is in {text:?}");
    fs::write(file, text.replacen(old, new, 1)).unwrap();
}

fn an_agent_changed_three_files(place: &Place, folder: &Path) {
    turn(place, folder, || {
        swap(&folder.join("list.txt"), "line 2\n", "LINE TWO\n");
        swap(&folder.join("list.txt"), "line 30\n", "LINE THIRTY\n");
        fs::write(folder.join("new.txt"), "new\n").unwrap();
        fs::remove_file(folder.join("old.txt")).unwrap();
    });
}

/// The file `name` as the page shows it.
pub fn file<'a>(changes: &'a Value, name: &str) -> &'a Value {
    let files = changes["files"].as_array().unwrap();
    let found = files.iter().find(|file| file["path"] == name);
    found.unwrap_or_else(|| panic!("{name} is not in {files:?}"))
}

/// The lines of the change of a file, each with its sign.
pub fn lines(file: &Value) -> String {
    let hunks = file["hunks"].as_array().unwrap().iter();
    let lines = hunks.flat_map(|hunk| hunk["lines"].as_array().unwrap());
    lines
        .map(|line| format!("{}\n", line.as_str().unwrap()))
        .collect()
}

pub fn names(changes: &Value) -> Vec<&str> {
    let files = changes["files"].as_array().unwrap().iter();
    let mut names: Vec<&str> = files.filter_map(|file| file["path"].as_str()).collect();
    names.sort_unstable();
    names
}

/// Everything in `folder`, without what is in its folders.
pub fn in_folder(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap().flatten();
    let mut names: Vec<String> = entries
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    names
}

#[tokio::test]
async fn what_an_agent_changed_is_shown_with_its_diff() {
    let (place, folder) = notes().await;
    let changes = place.get("/api/changes").await;
    assert_eq!(names(&changes), [""; 0], "nobody changed anything yet");
    assert_eq!(changes["is_git_repo"], false);

    an_agent_changed_three_files(&place, &folder);
    let changes = place.get("/api/changes").await;
    assert_eq!(names(&changes), ["list.txt", "new.txt", "old.txt"]);
    let list = file(&changes, "list.txt");
    assert_eq!(
        (&list["status"], &list["added"], &list["removed"]),
        (&json!("M"), &json!(2), &json!(2))
    );
    let diff = lines(list);
    for line in ["-line 2\n", "+LINE TWO\n", "-line 30\n", "+LINE THIRTY\n"] {
        assert!(diff.contains(line), "{line:?} is in {diff}");
    }
    assert_eq!(list["hunks"].as_array().unwrap().len(), 2);
    assert_eq!(file(&changes, "new.txt")["untracked"], true);
    assert_eq!(file(&changes, "old.txt")["status"], "D");
    // Whoever looks at the folder finds only what was there and what the agent made.
    assert_eq!(in_folder(&folder), ["list.txt", "new.txt", "node_modules"]);

    let one = place.get("/api/changes?file=new.txt").await;
    assert_eq!(one["files"], json!([file(&changes, "new.txt")]));
    let other = place.ask("/api/changes?file=node_modules").await;
    assert_eq!(other["error"], "not_changed", "{other}");
}

#[tokio::test]
async fn a_change_is_taken_back_whole_or_in_part() {
    let (place, folder) = notes().await;
    an_agent_changed_three_files(&place, &folder);
    let list = || fs::read_to_string(folder.join("list.txt")).unwrap();
    let shown = |changes: &Value, name: &str| file(changes, name)["shown"].clone();

    let changes = place.get("/api/changes").await;
    let before = shown(&changes, "list.txt");
    let part = json!({ "path": "list.txt", "shown": before, "hunk_index": 1 });
    let changes = place.post("/api/changes/revert-hunk", part).await;
    assert!(list().contains("LINE TWO\n") && list().contains("line 30\n"));

    // The page still showed the file as it was before that.
    let late = json!({ "path": "list.txt", "shown": before, "hunk_index": 0 });
    let (status, refused) = place.try_post("/api/changes/revert-hunk", late).await;
    assert_eq!(
        (status, &refused["error"]),
        (StatusCode::CONFLICT, &json!("changed_since_shown"))
    );

    let lines = file(&changes, "list.txt")["hunks"][0]["lines"].clone();
    let lines = lines.as_array().unwrap();
    let added = lines.iter().position(|line| line == "+LINE TWO").unwrap();
    let line = json!({
        "path": "list.txt", "shown": shown(&changes, "list.txt"), "hunk_index": 0, "line": added,
    });
    let changes = place.post("/api/changes/revert-line", line).await;
    assert!(!list().contains("LINE TWO") && !list().contains("line 2\n"));

    for name in ["list.txt", "new.txt", "old.txt"] {
        let changes = match name {
            "list.txt" => changes.clone(),
            _ => place.get("/api/changes").await,
        };
        let whole = json!({ "path": name, "shown": shown(&changes, name) });
        place.post("/api/changes/revert-file", whole).await;
    }
    let changes = place.get("/api/changes").await;
    assert_eq!(names(&changes), [""; 0]);
    assert!(list().contains("line 2\n") && list().contains("line 30\n"));
    assert_eq!(in_folder(&folder), ["list.txt", "node_modules", "old.txt"]);
}

#[tokio::test]
async fn undo_of_a_revert_undoes_that_one_and_not_what_came_after_it() {
    let (place, folder) = notes().await;
    an_agent_changed_three_files(&place, &folder);
    let changes = place.get("/api/changes").await;
    let shown = &file(&changes, "new.txt")["shown"];
    let whole = json!({ "path": "new.txt", "shown": shown });
    let changes = place.post("/api/changes/revert-file", whole).await;
    let id = changes["revert"]["undo"].as_str();
    let id = id.unwrap_or_else(|| panic!("there is no id in {}", changes["revert"]));
    assert!(!folder.join("new.txt").exists());

    turn(&place, &folder, || {
        swap(&folder.join("list.txt"), "line 9\n", "line nine\n")
    });
    place.post("/api/undo/apply", json!({ "id": id })).await;
    assert_eq!(fs::read_to_string(folder.join("new.txt")).unwrap(), "new\n");
    let list = fs::read_to_string(folder.join("list.txt")).unwrap();
    assert!(list.contains("line nine\n"), "the agent's work stays");
}

#[tokio::test]
async fn kept_changes_are_the_new_start() {
    let (place, folder) = notes().await;
    an_agent_changed_three_files(&place, &folder);
    let changes = place.post("/api/changes/keep", json!({})).await;
    assert_eq!(names(&changes), [""; 0]);
    assert!(
        folder.join("new.txt").exists(),
        "the files stay as they are"
    );

    turn(&place, &folder, || {
        swap(&folder.join("list.txt"), "LINE TWO\n", "line two\n")
    });
    let changes = place.get("/api/changes").await;
    assert_eq!(names(&changes), ["list.txt"]);
    let diff = lines(file(&changes, "list.txt"));
    assert!(
        diff.contains("-LINE TWO\n") && !diff.contains("THIRTY\n+"),
        "{diff}"
    );
}

#[tokio::test]
async fn what_cannot_be_shown_is_said() {
    let (place, folder) = notes().await;
    fs::write(folder.join("large.txt"), "x".repeat(600 * 1024)).unwrap();
    fs::write(folder.join("picture.bin"), [0, 1, 2]).unwrap();
    turn(&place, &folder, || {
        fs::write(folder.join("large.txt"), "small\n").unwrap();
        fs::write(folder.join("picture.bin"), [0, 1, 3]).unwrap();
    });
    let changes = place.get("/api/changes").await;
    assert_eq!(names(&changes), ["picture.bin"]);
    let picture = file(&changes, "picture.bin");
    assert!(
        picture["diff"].as_str().unwrap().contains("not text"),
        "{picture}"
    );
    let notes = changes["notes"].to_string();
    assert!(
        notes.contains("large.txt") && notes.contains("no copy"),
        "{notes}"
    );

    // It is still taken back as a whole.
    let whole = json!({ "path": "picture.bin", "shown": picture["shown"] });
    place.post("/api/changes/revert-file", whole).await;
    assert_eq!(fs::read(folder.join("picture.bin")).unwrap(), [0, 1, 2]);
}

#[tokio::test]
async fn a_folder_without_commits_has_none_to_make() {
    let (place, folder) = notes().await;
    an_agent_changed_three_files(&place, &folder);
    let changes = place.get("/api/changes").await;
    let shown = &file(&changes, "list.txt")["shown"];
    for (route, body) in [
        ("/api/changes/commit", json!({ "message": "Add things" })),
        ("/api/changes/push", json!({})),
        (
            "/api/changes/stage-hunk",
            json!({ "path": "list.txt", "shown": shown, "hunk_index": 0 }),
        ),
    ] {
        let (status, refused) = place.try_post(route, body).await;
        assert_eq!(
            (status, &refused["error"]),
            (StatusCode::BAD_REQUEST, &json!("not_available")),
            "{route}"
        );
    }
    let review = place.post("/api/changes/review", json!({})).await;
    assert_ne!(
        review["summary"].as_str().unwrap_or_default(),
        "",
        "{review}"
    );
    place.get("/api/changes/pr-status").await;
}

#[tokio::test]
async fn a_checkpoint_is_made_and_gone_back_to() {
    let (place, folder) = notes().await;
    fs::create_dir(folder.join("deep")).unwrap();
    fs::write(folder.join("deep/plan.md"), "plan\n").unwrap();
    fs::write(folder.join(".env"), "KEY=1\n").unwrap();
    let saved = place
        .post("/api/changes/checkpoint", json!({ "label": "good" }))
        .await;
    let checkpoint = &saved["checkpoints"][0];
    assert_eq!(
        (&checkpoint["label"], &checkpoint["left_out"]),
        (&json!("good"), &json!(1)),
        "{saved}"
    );

    fs::write(folder.join("deep/plan.md"), "worse\n").unwrap();
    fs::remove_file(folder.join("old.txt")).unwrap();
    fs::write(folder.join("node_modules/x/index.js"), "made again\n").unwrap();
    let back = json!({ "checkpoint_id": checkpoint["id"] });
    let went = place.post("/api/changes/rewind", back).await;
    assert_eq!(went["rewind"]["restored"], 2, "{went}");
    assert_eq!(
        fs::read_to_string(folder.join("deep/plan.md")).unwrap(),
        "plan\n"
    );
    assert_eq!(fs::read_to_string(folder.join("old.txt")).unwrap(), "old\n");
    let made = fs::read_to_string(folder.join("node_modules/x/index.js")).unwrap();
    assert_eq!(made, "made again\n");

    // The copy that was made first brings the later state back.
    let copy = json!({ "checkpoint_id": went["rewind"]["safety_checkpoint"] });
    place.post("/api/changes/rewind", copy).await;
    assert_eq!(
        fs::read_to_string(folder.join("deep/plan.md")).unwrap(),
        "worse\n"
    );
    assert_eq!(
        in_folder(&folder),
        [".env", "deep", "list.txt", "node_modules"]
    );
}

#[tokio::test]
async fn a_folder_that_is_too_large_for_a_checkpoint_says_so() {
    let place = Place::open("").await;
    let (status, refused) = place.try_post("/api/changes/checkpoint", json!({})).await;
    assert_eq!(
        (status, &refused["error"]),
        (StatusCode::CONFLICT, &json!("folder_too_large"))
    );
    let said = refused["message"].as_str().unwrap();
    assert!(
        said.contains("too large for a checkpoint") && said.contains("home folder"),
        "{said}"
    );
}
