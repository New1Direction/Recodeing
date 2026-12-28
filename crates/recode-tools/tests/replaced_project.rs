//! A project folder that is not the one a run began in: a command, or anybody else, put a link in
//! its place. The tools leave everything alone that the link leads to.

#![cfg(unix)]

use recode_core::{ToolCall, ToolOutput};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

const THERE: &str = "one\n";

/// A project, and a folder beside it that looks the same.
struct Places {
    _temp: tempfile::TempDir,
    top: PathBuf,
}

impl Places {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        for place in ["above/project", "outside/project"] {
            fs::create_dir_all(top.join(place)).unwrap();
            fs::write(top.join(place).join("there.txt"), THERE).unwrap();
        }
        Self { _temp: temp, top }
    }

    fn project(&self) -> PathBuf {
        self.top.join("above/project")
    }

    /// Moves `place` away and puts a link to `target` where it was.
    fn replace(&self, place: &str, target: &str) {
        fs::rename(self.top.join(place), self.top.join("moved")).unwrap();
        symlink(self.top.join(target), self.top.join(place)).unwrap();
    }

    /// Nothing outside is different from how it was made.
    fn assert_outside_is_untouched(&self, after: &str) {
        let outside = self.top.join("outside/project");
        let names: Vec<_> = fs::read_dir(&outside)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["there.txt"], "after {after}");
        let text = fs::read_to_string(outside.join("there.txt")).unwrap();
        assert_eq!(text, THERE, "after {after}");
    }
}

fn call(name: &str, input: Value) -> ToolCall {
    ToolCall {
        id: name.into(),
        name: name.into(),
        input,
    }
}

fn result(output: &ToolOutput) -> Result<String, String> {
    if output.is_error {
        Err(output.text())
    } else {
        Ok(output.text())
    }
}

fn run(root: &Path, call: &ToolCall) -> Result<String, String> {
    result(&recode_tools::prepare(call, root)?.run(root))
}

/// The calls that write a file of the project at `root`, a patch with the id of its review.
fn calls_that_write(root: &Path) -> Vec<ToolCall> {
    let reviewed = |edit: Value| {
        let look = call("patch", json!({"dry_run": true, "edits": [edit.clone()]}));
        let looked = recode_tools::prepare(&look, root).unwrap().run(root);
        let id = looked.data["review_id"].as_str().expect("a review");
        call(
            "patch",
            json!({"dry_run": false, "review_id": id, "edits": [edit]}),
        )
    };
    vec![
        call("write_file", json!({"path": "new.txt", "content": "x"})),
        call("write_file", json!({"path": "there.txt", "content": "x"})),
        call("write_file", json!({"path": "a/new.txt", "content": "x"})),
        reviewed(json!({"path": "there.txt", "old_text": "one", "new_text": "x"})),
        reviewed(json!({"path": "new.txt", "op": "create", "content": "x"})),
        reviewed(json!({"path": "there.txt", "op": "delete"})),
    ]
}

/// Nothing is written once `place` is a link to `target`, and the reason says so.
fn assert_nothing_is_written(place: &str, target: &str) {
    let places = Places::new();
    let root = places.project();
    let calls = calls_that_write(&root);
    // Looked at before the project is replaced, and run after it.
    let ready: Vec<_> = calls
        .iter()
        .map(|call| recode_tools::prepare(call, &root).unwrap())
        .collect();
    places.replace(place, target);

    for (call, ready) in calls.iter().zip(ready) {
        let refused = result(&ready.run(&root)).unwrap_err();
        places.assert_outside_is_untouched(&format!("{call:?}, which was ready: {refused}"));

        let refused = run(&root, call).unwrap_err();
        places.assert_outside_is_untouched(&format!("{call:?}: {refused}"));
    }
    let new = root.join("new.txt");
    let refused = recode_tools::write_bytes(&root, &new, b"x").unwrap_err();
    assert!(refused.contains("is not where it was"), "{refused}");
    places.assert_outside_is_untouched("write_bytes");
    assert!(recode_tools::project_file(&root, "there.txt").is_err());
}

#[test]
fn nothing_is_written_through_a_link_in_place_of_the_project() {
    assert_nothing_is_written("above/project", "outside/project");
}

/// The project can be a worktree inside another one, whose commands may write all of the way to it.
#[test]
fn nothing_is_written_through_a_link_in_place_of_a_folder_above_the_project() {
    assert_nothing_is_written("above", "outside");
}

/// The link can lead to a folder with no such project in it. None is made there.
#[test]
fn no_project_is_made_where_a_link_leads() {
    let places = Places::new();
    let root = places.project();
    fs::create_dir(places.top.join("empty")).unwrap();
    places.replace("above", "empty");

    let write = call("write_file", json!({"path": "new.txt", "content": "x"}));
    let refused = run(&root, &write).unwrap_err();

    assert!(refused.contains("project"), "{refused}");
    assert!(!places.top.join("empty/project").exists());
}

#[test]
fn the_project_itself_is_written_as_before() {
    let count = calls_that_write(&Places::new().project()).len();
    for number in 0..count {
        let places = Places::new();
        let root = places.project();
        let call = calls_that_write(&root).swap_remove(number);

        run(&root, &call).unwrap_or_else(|why| panic!("{call:?}: {why}"));

        places.assert_outside_is_untouched("a write in the project");
    }
}

#[test]
fn a_sandbox_gets_nothing_of_what_a_link_leads_to() {
    let places = Places::new();
    let project = places.project();
    assert!(recode_tools::sandbox::stage_workspace(&project).is_ok());
    places.replace("above", "outside");

    let staged = recode_tools::sandbox::stage_workspace(&project);

    assert!(staged.err().unwrap().contains("is not where it was"));
}
