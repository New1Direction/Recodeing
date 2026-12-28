//! The folders a run may write stay what they were when it began: a command cannot put a link in
//! place of one and have what comes next write wherever that leads.
//!
//! These run the real booth, with this build of `recode` as its launcher, and skip on a host that
//! cannot confine commands.

#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn booth_works_here() -> bool {
    let works = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine);
    if !works {
        eprintln!("skipped: this host cannot confine commands");
    }
    works
}

/// A folder for everything, outside each place that the booth always allows.
struct Places {
    _all: tempfile::TempDir,
    top: PathBuf,
}

impl Places {
    fn new() -> Self {
        let all = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let top = all.path().canonicalize().unwrap();
        for place in ["home", "temp", "outside", "script"] {
            fs::create_dir(top.join(place)).unwrap();
        }
        Self { _all: all, top }
    }

    fn at(&self, place: &str) -> PathBuf {
        self.top.join(place)
    }

    /// Makes the project folder. It has no `.git`, which would keep the folder where it is on macOS.
    fn project(&self, place: &str) -> PathBuf {
        let project = self.at(place);
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("there.txt"), "one\n").unwrap();
        project
    }

    /// A run in `project` that makes these tool calls, one after the other. Its temp folder is
    /// `temp`. Returns what the calls gave back.
    fn run(&self, project: &Path, calls: &[(&str, Value)]) -> String {
        let mut steps: Vec<Value> = calls
            .iter()
            .map(|(name, input)| json!({"tool_calls": [{"name": name, "input": input}]}))
            .collect();
        steps.push(json!({"text": "Finished."}));
        let name = project.file_name().unwrap();
        let script = self.at("script").join(name).with_extension("json");
        let mock = json!({"format": "recode-mock@v1", "steps": steps});
        fs::write(&script, mock.to_string()).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_recode"))
            .args(["--full-auto", "--stream-json", "--mock"])
            .arg(&script)
            .args(["-p", "run it"])
            .current_dir(project)
            .env_clear()
            .env("HOME", self.at("home"))
            .env("RECODE_HOME", self.at("home/recode-home"))
            .env("TMPDIR", self.at("temp"))
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout).into_owned();
        let results: Vec<String> = said
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|event| event["type"] == "user")
            .filter_map(|event| event["message"]["content"].as_array().cloned())
            .flatten()
            .filter(|block| block["type"] == "tool_result")
            .filter_map(|block| block["content"].as_str().map(str::to_string))
            .collect();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert_eq!(results.len(), calls.len(), "{said}\n{errors}");
        results.join("\n---\n")
    }

    fn assert_nothing_is_outside(&self, said: &str) {
        let found: Vec<_> = fs::read_dir(self.at("outside")).unwrap().collect();
        assert!(found.is_empty(), "{found:?}\n{said}");
    }
}

fn command(line: &str) -> (&'static str, Value) {
    ("execute_command", json!({"command": line}))
}

fn write(file: &str) -> (&'static str, Value) {
    ("write_file", json!({"path": file, "content": "x"}))
}

/// Moves `place` away to `gone` and puts a link to `target` where it was.
fn swap(place: &Path, gone: &Path, target: &Path) -> (&'static str, Value) {
    let [place, gone, target] = [place, gone, target].map(|path| path.display().to_string());
    command(&format!(
        "mv '{place}' '{gone}' && ln -s '{target}' '{place}'; ls -ld '{place}'"
    ))
}

#[test]
fn a_command_cannot_put_a_link_in_place_of_its_project() {
    if !booth_works_here() {
        return;
    }
    let places = Places::new();
    let project = places.project("work/project");

    let said = places.run(
        &project,
        &[
            swap(&project, &places.at("temp/gone"), &places.at("outside")),
            command("echo x > by-a-command.txt"),
            write("by-a-tool.txt"),
        ],
    );

    places.assert_nothing_is_outside(&said);
    let is_link = fs::symlink_metadata(&project).unwrap().is_symlink();
    assert!(!is_link, "{said}");
    // The run goes on in its project.
    for file in ["there.txt", "by-a-command.txt", "by-a-tool.txt"] {
        assert!(project.join(file).is_file(), "{file}: {said}");
    }
}

#[test]
fn a_command_cannot_put_a_link_in_place_of_the_temp_folder() {
    if !booth_works_here() {
        return;
    }
    let places = Places::new();
    let project = places.project("work/project");
    let temp = places.at("temp");
    let outside = places.at("outside/by-a-command.txt");

    let said = places.run(
        &project,
        &[
            swap(&temp, &project.join("gone"), &places.at("outside")),
            command(&format!("echo x > '{}'", outside.display())),
            command("echo x > \"$TMPDIR/a-temp-file.txt\" && echo STILL-WRITABLE"),
        ],
    );

    places.assert_nothing_is_outside(&said);
    let is_link = fs::symlink_metadata(&temp).unwrap().is_symlink();
    assert!(!is_link, "{said}");
    assert!(said.contains("STILL-WRITABLE"), "{said}");
}

/// A command line that waits until `place` is there.
fn waiting_for(place: &Path) -> String {
    let place = place.display();
    format!("for i in $(seq 300); do [ -e '{place}' ] && echo SEEN && break; sleep 0.1; done")
}

/// Threads and tries of the dashboard work in worktrees inside the project, whose own commands may
/// write all of the way to them.
#[test]
fn a_run_in_a_worktree_is_not_led_away_by_one_in_the_project_around_it() {
    if !booth_works_here() {
        return;
    }
    let places = Places::new();
    let project = places.project("work/project");
    let worktree = places.project("work/project/.recode/worktrees/w");
    fs::create_dir_all(places.at("elsewhere/w")).unwrap();
    let (began, swapped) = (places.at("temp/began"), places.at("temp/swapped"));
    let touch = |place: &Path| format!("touch '{}'", place.display());
    // One command, which the swap finds at work: the next one would be refused before it has waited.
    let begin_and_wait = format!("{}; {}", touch(&began), waiting_for(&swapped));

    let (around, inside) = std::thread::scope(|scope| {
        let inside = scope.spawn(|| {
            places.run(
                &worktree,
                &[
                    command(&begin_and_wait),
                    command("echo x > by-a-command.txt"),
                    write("by-a-tool.txt"),
                ],
            )
        });
        let worktrees = worktree.parent().unwrap();
        let around = places.run(
            &project,
            &[
                command(&waiting_for(&began)),
                swap(worktrees, &places.at("temp/gone"), &places.at("elsewhere")),
                command(&touch(&swapped)),
            ],
        );
        (around, inside.join().unwrap())
    });

    let is_link = fs::symlink_metadata(worktree.parent().unwrap()).unwrap();
    assert!(is_link.is_symlink(), "it was not swapped: {around}");
    assert!(inside.contains("SEEN"), "{inside}");
    let written = fs::read_dir(places.at("elsewhere/w")).unwrap().count();
    assert_eq!(written, 0, "{inside}");
    assert!(inside.contains("is not where it was"), "{inside}");
}

/// The folders above such a project can be written as well. On Linux the booth cannot keep them in
/// place: there a run that was sent elsewhere writes nothing any more.
#[test]
fn a_project_in_the_temp_folder_leads_nowhere_else() {
    if !booth_works_here() {
        return;
    }
    let sent_elsewhere = [("temp/above/project", ""), ("temp/above", "/project")];
    for (moved, below) in sent_elsewhere {
        let places = Places::new();
        let project = places.project("temp/above/project");
        fs::create_dir_all(places.at("elsewhere/project")).unwrap();
        let target = match below {
            "" => places.at("outside"),
            _ => places.at("elsewhere"),
        };

        let said = places.run(
            &project,
            &[
                swap(&places.at(moved), &places.at("temp/gone"), &target),
                command("echo x > by-a-command.txt"),
                write("by-a-tool.txt"),
            ],
        );

        places.assert_nothing_is_outside(&said);
        let below = fs::read_dir(places.at("elsewhere/project")).unwrap();
        assert_eq!(below.count(), 0, "{said}");
        if cfg!(target_os = "macos") {
            assert!(project.join("by-a-tool.txt").is_file(), "{said}");
        }
    }
}
