//! Which files a chat's agent changed, as its own lines tell. The people in the other open chats are told, since
//! all of them work in the same folder.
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

use super::{Chat, event};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use tokio::time::Instant;

const MAX_TOLD: usize = 100;
/// How many changes are remembered to tell whose they are.
const MAX_CLAIMS: usize = 1_000;

/// The calls under way: when each began, and the files it names. The result of an edit does not name all of them.
#[derive(Default)]
pub(super) struct Calls(HashMap<String, (Instant, Vec<String>)>);

/// Files that changed during a call.
pub(super) struct Changed {
    files: Vec<String>,
    /// When the call began, if it is only known that they changed while it ran.
    since: Option<Instant>,
}

impl Calls {
    /// What was changed when `line` was written: nothing, unless it is the result of a call.
    pub(super) fn changed_by(&mut self, line: &Value) -> Option<Changed> {
        if line["subtype"] == "tool_started" {
            let id = line["tool_use_id"].as_str()?.to_owned();
            let files = named(&line["name"], &line["input"]);
            self.0.insert(id, (Instant::now(), files));
            return None;
        }
        let result = &line["message"]["content"][0];
        if line["type"] != "user" || result["type"] != "tool_result" {
            return None;
        }
        let (began, named) = self.0.remove(result["tool_use_id"].as_str()?)?;
        let tool = &line["tool"];
        // A command that failed can have changed files, too.
        let kinds = ["added", "modified", "deleted"];
        let found = kinds.map(|kind| texts(&tool["data"]["changed_files"][kind]));
        let found: Vec<String> = found.into_iter().flatten().collect();
        let (files, since) = match (found.is_empty(), result["is_error"] == true) {
            (false, _) => (found, Some(began)),
            (true, true) => return None,
            (true, false) if named.is_empty() && tool["display"]["kind"] == "diff" => {
                (vec![tool["display"]["path"].as_str()?.to_owned()], None)
            }
            (true, false) => (named, None),
        };
        (!files.is_empty()).then_some(Changed { files, since })
    }
}

/// Which chat changed what, the newest last.
#[derive(Default)]
pub(super) struct Claims(Mutex<VecDeque<(Instant, String, String)>>);

impl Claims {
    /// Keep that the chat `by` made this change, and return the files in it that are not another chat's.
    pub(super) fn claim(&self, by: &str, changed: Changed) -> Vec<String> {
        let mut claims = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Changed { mut files, since } = changed;
        if let Some(since) = since {
            files.retain(|file| {
                let mut newest = claims.iter().rev().take_while(|(at, ..)| *at >= since);
                !newest.any(|(_, chat, claimed)| chat != by && claimed == file)
            });
        }
        let now = Instant::now();
        claims.extend(files.iter().map(|file| (now, by.to_owned(), file.clone())));
        let over = claims.len().saturating_sub(MAX_CLAIMS);
        claims.drain(..over);
        files
    }
}

/// The files that a call to the tool `name` changes if it works.
fn named(name: &Value, input: &Value) -> Vec<String> {
    let edits = ["write_file", "delete_file", "patch"];
    if !edits.iter().any(|edit| name == edit) || input["dry_run"] == true {
        return Vec::new();
    }
    let edits = input["edits"].as_array().into_iter().flatten();
    let paths = edits.map(|edit| &edit["path"]).chain([&input["path"]]);
    let paths = paths.filter_map(Value::as_str);
    paths.map(str::to_owned).collect()
}

fn texts(list: &Value) -> impl Iterator<Item = String> {
    let texts = list.as_array().into_iter().flatten();
    texts.filter_map(Value::as_str).map(str::to_owned)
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
        // Applied by the number of its review, so the call names no file.
        let reviewed = json!({"dry_run": false, "review_id": "1"});
        assert_eq!(changed("patch", reviewed, false, shown), ["2 files"]);
        let files = json!({"added": ["c.txt"], "modified": ["d.txt"], "deleted": []});
        let tool = json!({"data": {"changed_files": files}});
        let ran = changed("execute_command", json!({}), true, tool);
        assert_eq!(ran, ["c.txt", "d.txt"]);
    }

    #[test]
    fn what_changed_nothing_is_not_told() {
        let edits = json!({"dry_run": false, "edits": [{"path": "a.txt"}]});
        assert!(changed("patch", edits, true, json!({})).is_empty());
        let look = json!({"dry_run": true, "edits": [{"path": "a.txt"}]});
        assert!(changed("patch", look, false, json!({})).is_empty());
        let read = json!({"path": "a.txt"});
        assert!(changed("read_file", read, false, json!({})).is_empty());
        let said =
            json!({"type": "user", "message": {"content": [{"type": "text", "text": "hi"}]}});
        assert!(Calls::default().changed_by(&said).is_none());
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
