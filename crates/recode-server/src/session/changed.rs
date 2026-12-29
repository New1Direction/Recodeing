//! Which files a chat's agent changed, as its own lines tell. The people in the other open chats are told, since
//! all of them work in the same folder, and an undo in one chat leaves alone what another one changed.
//!
//! # Limits
//!
//! - Of a command it is known as far as the agent reports it: not in files that Git ignores, for example.
//! - The agent finds what a command changed by looking at the folder before and after. A file that another chat
//!   changed meanwhile is taken to be that one's. Of two commands that ran at once, the one that ended first gets
//!   the file, which can be the wrong one.
//! - A chat is told of a file once until its next message, and of [`MAX_TOLD`] files at most. Then it is told that
//!   there are more.
//! - What a person, a bot or another program changes is not told.
//! - The newest [`MAX_CLAIMS`] changes since the start of the dashboard are known. An undo takes any other file that
//!   changed while the turn ran for the turn's own.

use super::{Chat, event};
use crate::swarm_runtime::now_ms;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::RangeInclusive;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio::time::Instant;

const MAX_TOLD: usize = 100;
/// How many changes are remembered to tell whose they are.
const MAX_CLAIMS: usize = 10_000;

/// When something was: by the clock that never jumps, and in milliseconds since the Unix epoch, as turns are kept.
#[derive(Clone, Copy)]
struct Moment(Instant, u64);

impl Moment {
    fn now() -> Self {
        Self(Instant::now(), now_ms())
    }
}

/// A call under way.
struct Call {
    began: Moment,
    /// The files that it names. The result of an edit does not name all of them.
    files: Vec<String>,
    /// It only shows what a patch would change.
    only_shows: bool,
}

/// The calls of an agent.
#[derive(Default)]
pub(super) struct Calls {
    project: PathBuf,
    under_way: HashMap<String, Call>,
    /// The files of each patch that was shown, by the number with which it can be applied.
    shown: HashMap<String, Vec<String>>,
}

/// Files that changed during a call.
pub(super) struct Changed {
    files: Vec<String>,
    /// When the call began.
    began: Moment,
    /// It is only known that they changed while it ran.
    found: bool,
}

impl Calls {
    pub(super) fn in_project(project: PathBuf) -> Self {
        Self {
            project,
            ..Self::default()
        }
    }

    /// What was changed when `line` was written: nothing, unless it is the result of a call.
    pub(super) fn changed_by(&mut self, line: &Value) -> Option<Changed> {
        if line["subtype"] == "tool_started" {
            let id = line["tool_use_id"].as_str()?.to_owned();
            let call = self.begun(&line["name"], &line["input"]);
            self.under_way.insert(id, call);
            return None;
        }
        let result = &line["message"]["content"][0];
        if line["type"] != "user" || result["type"] != "tool_result" {
            return None;
        }
        let call = self.under_way.remove(result["tool_use_id"].as_str()?)?;
        let tool = &line["tool"];
        if call.only_shows {
            let number = tool["data"]["review_id"].as_str()?;
            self.shown.insert(number.to_owned(), call.files);
            return None;
        }
        // A command that failed can have changed files, too.
        let kinds = ["added", "modified", "deleted"];
        let found = kinds.map(|kind| texts(&tool["data"]["changed_files"][kind]));
        let found: Vec<String> = found.into_iter().flatten().collect();
        let (files, found) = match (found.is_empty(), result["is_error"] == true) {
            (false, _) => (found, true),
            (true, true) => return None,
            (true, false) if call.files.is_empty() && tool["display"]["kind"] == "diff" => {
                (vec![tool["display"]["path"].as_str()?.to_owned()], false)
            }
            (true, false) => (call.files, false),
        };
        let began = call.began;
        (!files.is_empty()).then_some(Changed {
            files,
            began,
            found,
        })
    }

    fn begun(&self, name: &Value, input: &Value) -> Call {
        let edits = ["write_file", "delete_file", "patch"];
        let files = if edits.iter().any(|edit| name == edit) {
            let edits = input["edits"].as_array().into_iter().flatten();
            let paths = edits.map(|edit| &edit["path"]).chain([&input["path"]]);
            let paths = paths.filter_map(Value::as_str);
            paths.map(|path| in_project(&self.project, path)).collect()
        } else {
            Vec::new()
        };
        let shown = input["review_id"].as_str().and_then(|n| self.shown.get(n));
        Call {
            began: Moment::now(),
            files: match shown {
                Some(shown) if files.is_empty() => shown.clone(),
                _ => files,
            },
            only_shows: name == "patch" && input["dry_run"] != false,
        }
    }
}

/// `path` as the list of turns has it, if it is in the project.
fn in_project(project: &Path, path: &str) -> String {
    let path = Path::new(path);
    let path = path.strip_prefix(project).unwrap_or(path);
    let parts = path.components().filter(|part| *part != Component::CurDir);
    let path: PathBuf = parts.collect();
    path.to_string_lossy().into_owned()
}

fn texts(list: &Value) -> impl Iterator<Item = String> {
    let texts = list.as_array().into_iter().flatten();
    texts.filter_map(Value::as_str).map(str::to_owned)
}

/// The agent of the conversation `by` changed `file`.
struct Claim {
    began: Moment,
    made: Moment,
    by: String,
    file: String,
}

/// Which conversation changed what, the newest last.
#[derive(Default)]
pub(super) struct Claims(Mutex<VecDeque<Claim>>);

/// Whose the changes since the beginning of a turn are.
#[derive(Default)]
pub(crate) struct Whose {
    /// These files were changed by others and not by the turn.
    pub(crate) others: HashSet<String>,
    /// The turn changed these, and others did so while it ran.
    pub(crate) both: HashSet<String>,
}

impl Claims {
    fn all(&self) -> MutexGuard<'_, VecDeque<Claim>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keep that the agent of the conversation `by` made this change, and return the files in it that are not
    /// another's.
    pub(super) fn claim(&self, by: &str, changed: Changed) -> Vec<String> {
        let mut claims = self.all();
        let Changed {
            mut files,
            began,
            found,
        } = changed;
        if found {
            let meanwhile = claims.iter().rev().take_while(|one| one.made.0 >= began.0);
            let others = meanwhile.filter(|one| one.by != by);
            let others: HashSet<&str> = others.map(|one| one.file.as_str()).collect();
            files.retain(|file| !others.contains(file.as_str()));
        }
        let made = Moment::now();
        claims.extend(files.iter().map(|file| Claim {
            began,
            made,
            by: by.to_owned(),
            file: file.clone(),
        }));
        let over = claims.len().saturating_sub(MAX_CLAIMS);
        claims.drain(..over);
        files
    }

    /// Whose the changes since the beginning of a turn of the conversation `by` are. `ran` is when it began and
    /// ended.
    pub(super) fn whose(&self, by: &str, ran: &RangeInclusive<u64>) -> Whose {
        let claims = self.all();
        let (mut own, mut others) = (HashSet::new(), HashSet::new());
        let mut others_meanwhile = HashSet::new();
        for one in claims.iter().filter(|one| one.made.1 >= *ran.start()) {
            let meanwhile = one.began.1 <= *ran.end();
            if one.by != by {
                others.insert(one.file.clone());
                if meanwhile {
                    others_meanwhile.insert(one.file.clone());
                }
            } else if meanwhile {
                own.insert(one.file.clone());
            }
        }
        Whose {
            others: &others - &own,
            both: &own & &others_meanwhile,
        }
    }
}

impl Chat {
    /// Tell the pages of this chat that the agent of the chat `by` changed `files`.
    pub(super) async fn tell_of_changes(&self, by: &str, files: &[String]) {
        let mut guard = self.inner.lock().await;
        // An agent that has not begun knows no file yet, so nothing it knows can be out of date.
        if guard.active_take_id.is_none() || guard.told.len() >= MAX_TOLD {
            return;
        }
        let mut new = Vec::new();
        for file in files {
            if guard.told.len() < MAX_TOLD && guard.told.insert((by.to_owned(), file.clone())) {
                new.push(file);
            }
        }
        if !new.is_empty() {
            let more = guard.told.len() >= MAX_TOLD;
            let told = json!({"chat": by, "files": new, "more": more});
            guard.record(event("changed_elsewhere", told)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(id: &str, name: &str, input: Value) -> Value {
        json!({"type": "system", "subtype": "tool_started", "tool_use_id": id, "name": name, "input": input})
    }

    fn done(id: &str, is_error: bool, tool: Value) -> Value {
        let result = json!({"type": "tool_result", "tool_use_id": id, "is_error": is_error});
        json!({"type": "user", "message": {"content": [result]}, "tool": tool})
    }

    /// What a call is known to have changed once it is done.
    fn changed(name: &str, input: Value, is_error: bool, tool: Value) -> Vec<String> {
        let mut calls = Calls::default();
        assert!(calls.changed_by(&started("a", name, input)).is_none());
        let changed = calls.changed_by(&done("a", is_error, tool));
        changed.map(|changed| changed.files).unwrap_or_default()
    }

    #[test]
    fn the_result_of_an_edit_or_a_command_says_which_files_changed() {
        let write = json!({"path": "a.txt", "content": ""});
        assert_eq!(changed("write_file", write, false, json!({})), ["a.txt"]);
        let edits = json!({"dry_run": false, "edits": [{"path": "a.txt"}, {"path": "b.txt"}]});
        let shown = json!({"display": {"kind": "diff", "path": "2 files"}});
        let patched = changed("patch", edits, false, shown.clone());
        assert_eq!(patched, ["a.txt", "b.txt"]);
        // Applied by the number of its preview, so the call names no file.
        let reviewed = json!({"dry_run": false, "review_id": "1"});
        let edits = json!({"edits": [{"path": "a.txt"}, {"path": "b.txt"}]});
        let mut calls = Calls::default();
        let mut call = |input: &Value, tool: Value| {
            calls.changed_by(&started("a", "patch", input.clone()));
            let changed = calls.changed_by(&done("a", false, tool));
            changed.map(|changed| changed.files)
        };
        assert_eq!(call(&reviewed, shown.clone()).unwrap(), ["2 files"]);
        assert!(call(&edits, json!({"data": {"review_id": "1"}})).is_none());
        assert_eq!(call(&reviewed, shown).unwrap(), ["a.txt", "b.txt"]);
        let files = json!({"added": ["c.txt"], "modified": ["d.txt"], "deleted": []});
        let tool = json!({"data": {"changed_files": files}});
        let ran = changed("execute_command", json!({}), true, tool);
        assert_eq!(ran, ["c.txt", "d.txt"]);
    }

    #[test]
    fn what_changed_nothing_is_not_told() {
        let edits = json!({"dry_run": false, "edits": [{"path": "a.txt"}]});
        assert!(changed("patch", edits, true, json!({})).is_empty());
        // A patch that does not say so is only a preview.
        for look in [json!({"dry_run": true}), json!({})] {
            let mut look = look;
            look["edits"] = json!([{"path": "a.txt"}]);
            assert!(changed("patch", look, false, json!({})).is_empty());
        }
        let read = json!({"path": "a.txt"});
        assert!(changed("read_file", read, false, json!({})).is_empty());
        let said =
            json!({"type": "user", "message": {"content": [{"type": "text", "text": "hi"}]}});
        assert!(Calls::default().changed_by(&said).is_none());
    }

    #[test]
    fn a_file_has_one_name_however_the_agent_writes_it() {
        let mut calls = Calls::in_project("/home/me/project".into());
        for path in ["src/a.txt", "./src//a.txt", "/home/me/project/src/a.txt"] {
            calls.changed_by(&started("a", "write_file", json!({"path": path})));
            let changed = calls.changed_by(&done("a", false, json!({}))).unwrap();
            assert_eq!(changed.files, ["src/a.txt"]);
        }
        calls.changed_by(&started("a", "write_file", json!({"path": "/tmp/a.txt"})));
        let changed = calls.changed_by(&done("a", false, json!({}))).unwrap();
        assert_eq!(changed.files, ["/tmp/a.txt"]);
    }

    #[test]
    fn a_turns_changes_are_told_from_those_of_others() {
        // Calls of a turn from 100 to 200, and of others, each with its beginning and end.
        let claims = Claims::default();
        let calls = [
            ("one", 110, 120, "own"),
            ("two", 90, 100, "began before the turn"),
            ("two", 80, 99, "ended before the turn"),
            ("two", 200, 210, "ended after the turn"),
            ("two", 130, 140, "both"),
            ("one", 150, 160, "both"),
            ("one", 170, 180, "changed again later"),
            ("two", 201, 210, "changed again later"),
            ("two", 201, 210, "later"),
            ("two", 140, 150, "changed by the next turn, too"),
            ("one", 300, 310, "changed by the next turn, too"),
        ];
        let now = Instant::now();
        claims
            .all()
            .extend(calls.map(|(by, began, made, file)| Claim {
                began: Moment(now, began),
                made: Moment(now, made),
                by: by.into(),
                file: file.into(),
            }));
        let whose = claims.whose("one", &(100..=200));
        let mut others: Vec<String> = whose.others.into_iter().collect();
        others.sort();
        let expected = [
            "began before the turn",
            "changed by the next turn, too",
            "ended after the turn",
            "later",
        ];
        assert_eq!(others, expected);
        assert_eq!(whose.both.into_iter().collect::<Vec<_>>(), ["both"]);
    }

    #[test]
    fn a_change_that_another_chat_made_while_a_command_ran_is_not_the_commands() {
        let command = |calls: &mut Calls, files: Value| {
            let tool = json!({"data": {"changed_files": {"modified": files}}});
            calls.changed_by(&done("c", false, tool)).unwrap()
        };
        let edit = |claims: &Claims, by: &str| {
            let mut calls = Calls::default();
            calls.changed_by(&started("e", "write_file", json!({"path": "a.txt"})));
            let changed = calls.changed_by(&done("e", false, json!({}))).unwrap();
            assert_eq!(
                claims.claim(by, changed),
                ["a.txt"],
                "an edit says so itself"
            );
        };
        let run = || started("c", "execute_command", json!({}));
        let (claims, mut calls) = (Claims::default(), Calls::default());
        calls.changed_by(&run());
        edit(&claims, "one");
        let seen = command(&mut calls, json!(["a.txt", "b.txt"]));
        assert_eq!(claims.claim("two", seen), ["b.txt"]);
        // What was changed before the command began explains nothing.
        calls.changed_by(&run());
        let seen = command(&mut calls, json!(["a.txt"]));
        assert_eq!(claims.claim("two", seen), ["a.txt"]);
        // Its own edit is its own.
        calls.changed_by(&run());
        edit(&claims, "two");
        let seen = command(&mut calls, json!(["a.txt"]));
        assert_eq!(claims.claim("two", seen), ["a.txt"]);
    }
}
