//! The list of changed files: all of them, with true numbers, and the text of each when it is asked for.

use super::{Project, git};
use reqwest::StatusCode;
use serde_json::{Value, json};

fn numbered(lines: usize, word: &str) -> String {
    (1..=lines).map(|n| format!("{word} {n}\n")).collect()
}

fn named<'a>(view: &'a Value, path: &str) -> &'a Value {
    let mut files = view["files"].as_array().unwrap().iter();
    files.find(|file| file["path"] == path).unwrap()
}

fn lines_of(file: &Value) -> usize {
    let hunks = file["hunks"].as_array().unwrap().iter();
    hunks
        .map(|hunk| hunk["lines"].as_array().unwrap().len())
        .sum()
}

/// A project where all of `names` are kept, and then written again.
async fn changed(names: &[String], text: &str, then: &str) -> Project {
    let project = Project::open().await;
    names.iter().for_each(|name| project.write(name, text));
    git(&project.root(), &["add", "-A"]);
    git(&project.root(), &["commit", "-q", "-m", "more"]);
    names.iter().for_each(|name| project.write(name, then));
    project
}

#[tokio::test]
async fn every_changed_file_is_listed_and_its_text_comes_when_it_is_asked_for() {
    let names: Vec<String> = (10..75).map(|n| format!("f{n}.txt")).collect();
    let project = changed(&names, "one\ntwo\n", "one\n2\n3\n").await;
    let view = project.get("/api/changes").await;
    assert_eq!(view["files"].as_array().unwrap().len(), names.len());
    assert_eq!(view["more_omitted"], false);
    for name in &names {
        let file = named(&view, name);
        assert_eq!([&file["added"], &file["removed"]], [2, 1], "{name}");
    }
    assert_eq!(lines_of(named(&view, "f10.txt")), 4);
    let last = named(&view, "f74.txt");
    assert_eq!((lines_of(last), &last["truncated"]), (0, &json!(true)));

    let asked = project.get("/api/changes?file=f74.txt").await;
    assert_eq!(asked["files"].as_array().unwrap().len(), 1);
    let last = named(&asked, "f74.txt");
    assert_eq!((lines_of(last), &last["truncated"]), (4, &json!(false)));

    let shown = json!({ "path": "f74.txt", "shown": last["shown"], "hunk_index": 0 });
    let (status, said) = project.post("revert-hunk", shown).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(project.read("f74.txt").as_deref(), Some("one\ntwo\n"));

    let gone = project.try_get("/api/changes?file=f74.txt").await;
    let message = "`f74.txt` is as it was. There is nothing to show.";
    assert_eq!(
        (gone.0, &gone.1["message"]),
        (StatusCode::NOT_FOUND, &json!(message))
    );
}

#[tokio::test]
async fn the_numbers_of_a_large_change_are_those_of_all_of_it() {
    let project = changed(
        &["big.txt".to_owned()],
        &numbered(3_000, "old"),
        &numbered(3_100, "new"),
    )
    .await;
    project.write("fresh.txt", &numbered(1_500, "line"));
    let view = project.get("/api/changes").await;
    let big = named(&view, "big.txt");
    assert_eq!([&big["added"], &big["removed"]], [3_100, 3_000]);
    assert_eq!((lines_of(big), &big["truncated"]), (1_000, &json!(true)));
    let fresh = named(&view, "fresh.txt");
    assert_eq!([&fresh["added"], &fresh["removed"]], [1_500, 0]);
    assert_eq!(
        (lines_of(fresh), &fresh["truncated"]),
        (1_000, &json!(true))
    );

    for (name, lines) in [("big.txt", 6_100), ("fresh.txt", 1_500)] {
        let asked = project.get(&format!("/api/changes?file={name}")).await;
        let file = named(&asked, name);
        assert_eq!(
            (lines_of(file), &file["truncated"]),
            (lines, &json!(false)),
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_line_that_begins_like_a_header_counts_and_a_picture_has_no_lines() {
    let project = changed(
        &["q.sql".to_owned()],
        "-- old\nselect 1;\n",
        "++ new\nselect 1;\n",
    )
    .await;
    std::fs::write(
        project.root().join("dot.png"),
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\n\n",
    )
    .unwrap();
    let view = project.get("/api/changes").await;
    let query = named(&view, "q.sql");
    assert_eq!([&query["added"], &query["removed"]], [1, 1]);
    let picture = named(&view, "dot.png");
    assert_eq!([&picture["added"], &picture["removed"]], [0, 0]);
    assert_eq!(picture["hunks"], json!([]));
    assert_eq!(
        picture["diff"],
        "Binary files /dev/null and b/dot.png differ\n"
    );
    assert_eq!(query["diff"], "", "each change is there once");
    assert!(
        picture["shown"].is_string(),
        "it can still be deleted: {picture}"
    );
}

#[tokio::test]
async fn step_by_step_has_new_files_and_names_with_spaces() {
    let project = changed(&["old notes.md".to_owned()], "one\n", "two\n").await;
    project.write("main.rs", "fn begin() {}\n--x\n");
    let paths = |tour: &Value| {
        let steps = tour["steps"].as_array().unwrap().iter();
        let of = |step: &Value| (step["path"].clone(), step["added"].clone());
        steps.map(of).collect::<Vec<_>>()
    };
    let (status, tour) = project.post("tour", json!({ "range": "working" })).await;
    assert_eq!(status, StatusCode::OK, "{tour}");
    let all = [("main.rs", 2), ("old notes.md", 1)];
    let all = all.map(|(path, added)| (json!(path), json!(added)));
    assert_eq!(paths(&tour), all);
    assert_eq!(tour["steps"][0]["headline"], "main.rs: begin");
    assert_eq!(tour["steps"][0]["hunks"][0]["lines"][1], "+--x");
    assert_eq!([&tour["total_added"], &tour["total_removed"]], [3, 1]);

    git(&project.root(), &["add", "-A"]);
    git(&project.root(), &["commit", "-q", "-m", "both"]);
    let (status, tour) = project
        .post("tour", json!({ "range": "HEAD~1..HEAD" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{tour}");
    assert_eq!(paths(&tour), all);
}
