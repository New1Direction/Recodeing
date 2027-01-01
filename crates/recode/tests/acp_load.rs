//! `session/load` and the `/undo` and `/redo` commands of `recode acp`, spoken to as an editor
//! does: one JSON line at a time over stdin and stdout, with a scripted model.
#![cfg(unix)]

#[path = "common/project.rs"]
mod project;

use project::{OPEN, PATIENCE, Project, WAITS, runs};
use recode_core::TakeId;
use serde_json::{Value, json};
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, channel};

struct Editor {
    child: Child,
    stdin: ChildStdin,
    heard: Receiver<Value>,
    asked: u64,
}

impl Editor {
    /// Starts `recode acp` with a script of what the model may say, and shakes hands.
    fn start(project: &Project, steps: Value, more: &[&str]) -> (Self, Value) {
        let script = project.script(steps);
        let script = script.to_str().unwrap();
        let args = [&["acp"][..], &OPEN, &["--mock", script], more].concat();
        let mut command = project.recode_in(project.home(), &args);
        command.stdin(Stdio::piped()).stderr(Stdio::null());
        let mut child = command.spawn().unwrap();
        let (tell, heard) = channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if tell.send(serde_json::from_str(&line).unwrap()).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take().unwrap();
        let mut editor = Self {
            child,
            stdin,
            heard,
            asked: 0,
        };
        let (_, hello) = editor.ask(
            "initialize",
            json!({"protocolVersion": 1, "clientCapabilities": {}}),
        );
        (editor, hello["result"]["agentCapabilities"].clone())
    }

    fn next(&self) -> Value {
        self.heard.recv_timeout(PATIENCE).expect("no answer came")
    }

    /// Sends a request. Returns the updates that came before its answer, and the answer.
    fn ask(&mut self, method: &str, params: Value) -> (Vec<Value>, Value) {
        let id = self.send(method, params);
        self.answer(id)
    }

    /// Sends a request without waiting for its answer, and returns its id.
    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.asked += 1;
        let request =
            json!({"jsonrpc": "2.0", "id": self.asked, "method": method, "params": params});
        writeln!(self.stdin, "{request}").unwrap();
        self.asked
    }

    /// The updates that come before the answer to the request `id`, and the answer.
    fn answer(&self, id: u64) -> (Vec<Value>, Value) {
        let mut updates = Vec::new();
        loop {
            let line = self.next();
            if line["id"] == id {
                return (updates, line);
            }
            updates.push(line["params"]["update"].clone());
        }
    }

    /// Opens a new session in the project, up to the commands it offers.
    fn new_session(&mut self, project: &Project) -> String {
        let params = json!({"cwd": project.root, "mcpServers": []});
        let (_, opened) = self.ask("session/new", params);
        assert_eq!(self.next_kind(), "available_commands_update");
        opened["result"]["sessionId"].as_str().unwrap().to_owned()
    }

    fn next_kind(&self) -> String {
        let kind = &self.next()["params"]["update"]["sessionUpdate"];
        kind.as_str().unwrap().to_owned()
    }

    fn load(&mut self, id: &str, cwd: &Path) -> (Vec<Value>, Value) {
        let params = json!({"sessionId": id, "cwd": cwd, "mcpServers": []});
        self.ask("session/load", params)
    }

    /// The code and the message of a refused load, which shows nothing.
    fn refused(&mut self, id: &str, cwd: &Path) -> (String, String) {
        let (updates, answer) = self.load(id, cwd);
        assert_eq!(updates, Vec::<Value>::new());
        let text = |value: &Value| value.as_str().unwrap_or_else(|| panic!("{answer}")).into();
        let error = &answer["error"];
        (text(&error["data"]["code"]), text(&error["message"]))
    }

    /// Sends a prompt that ends its turn, and returns what the agent said.
    fn prompt(&mut self, id: &str, text: &str) -> String {
        let (updates, answer) = self.ask("session/prompt", prompt(id, text));
        assert_eq!(answer["result"]["stopReason"], "end_turn", "{answer}");
        agent_text(&updates)
    }

    fn close(self) {
        let Self {
            mut child, stdin, ..
        } = self;
        drop(stdin);
        assert!(child.wait().unwrap().success());
    }
}

fn prompt(id: &str, text: &str) -> Value {
    json!({"sessionId": id, "prompt": [{"type": "text", "text": text}]})
}

fn agent_text(updates: &[Value]) -> String {
    let agent = updates
        .iter()
        .filter(|update| update["sessionUpdate"] == "agent_message_chunk");
    agent
        .filter_map(|update| update["content"]["text"].as_str())
        .collect()
}

/// A saved conversation in which the model ran a command.
fn saved(project: &Project) -> TakeId {
    let steps = json!([
        {"text": "Writing it.", "tool_calls": [
            {"id": "c1", "name": "execute_command", "input": {"command": "echo 1 > a; echo wrote"}}
        ]},
        {"text": "It is written."}
    ]);
    project.turn("Write a", steps, &[]);
    project.takes().remove(0)
}

fn stored(project: &Project, take: &TakeId) -> usize {
    project.store().messages(take).unwrap().len()
}

#[test]
fn a_saved_conversation_is_shown_again_and_the_next_prompt_goes_on() {
    let project = Project::new();
    let take = saved(&project);
    let (messages, requests) = (stored(&project, &take), project.requests());
    let steps = json!([{"text": "Going on."}]);
    let (mut editor, can) = Editor::start(&project, steps, &[]);
    assert_eq!(can["loadSession"], true);

    let (updates, answer) = editor.load(take.as_str(), &project.root);
    assert!(answer["result"].is_object(), "{answer}");
    let kinds: Vec<&str> = updates
        .iter()
        .map(|update| update["sessionUpdate"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "user_message_chunk",
            "agent_message_chunk",
            "tool_call",
            "tool_call_update",
            "agent_message_chunk",
        ]
    );
    assert_eq!(updates[0]["content"]["text"], "Write a");
    assert_eq!(updates[1]["content"]["text"], "Writing it.");
    assert_eq!(updates[2]["toolCallId"], "c1");
    assert_eq!(updates[2]["rawInput"]["command"], "echo 1 > a; echo wrote");
    assert_eq!(updates[3]["toolCallId"], "c1");
    assert_eq!(updates[3]["status"], "completed");
    assert!(updates[3]["content"].to_string().contains("wrote"));
    assert_eq!(updates[4]["content"]["text"], "It is written.");
    assert_eq!(editor.next_kind(), "available_commands_update");

    // Opening asked no model, ran nothing and wrote nothing.
    assert_eq!(project.requests(), requests);
    assert_eq!(stored(&project, &take), messages);

    assert_eq!(editor.prompt(take.as_str(), "And then?"), "Going on.");
    assert_eq!(project.takes(), std::slice::from_ref(&take));
    assert_eq!(stored(&project, &take), messages + 2);

    // An editor can close the thread and open it again on the same connection.
    let (updates, answer) = editor.load(take.as_str(), &project.root);
    assert!(answer["result"].is_object(), "{answer}");
    assert!(agent_text(&updates).ends_with("It is written.Going on."));
    editor.close();
}

#[test]
fn a_session_that_cannot_go_on_here_is_refused_with_the_reasons_code() {
    let project = Project::new();
    let take = saved(&project);
    let messages = stored(&project, &take);
    let (mut editor, _) = Editor::start(&project, json!([]), &[]);

    let strange = TakeId::new();
    let beginning = &take.as_str()[..12];
    for unknown in [strange.as_str(), beginning, "not a session", ""] {
        let (code, message) = editor.refused(unknown, &project.root);
        assert_eq!(code, "unknown_session", "{unknown}: {message}");
        assert!(message.contains("--no-save"), "{message}");
    }
    let (code, _) = editor.refused(take.as_str(), project.home());
    assert_eq!(code, "session_other_project");
    let (code, _) = editor.refused(take.as_str(), Path::new("project"));
    assert_eq!(code, "cwd_not_absolute");

    assert_eq!(stored(&project, &take), messages);
    editor.close();
}

/// Up to 1.37.0 neither the same session nor its saved copy went on after a turn that failed.
#[test]
fn a_session_goes_on_after_a_turn_that_failed_and_so_does_its_saved_copy() {
    let project = Project::new();
    let cut = json!({"text": "Half of an answer that broke off.", "chunks": 6,
        "error": {"code": "network_error", "mid_stream": true}});
    let failing = json!([cut.clone(), {"text": "Here again."}, cut]);
    let (mut editor, _) = Editor::start(&project, failing, &[]);
    let here = editor.new_session(&project);
    let (_, answer) = editor.ask("session/prompt", prompt(&here, "One"));
    assert_eq!(answer["error"]["data"]["code"], "network_error", "{answer}");
    assert_eq!(editor.prompt(&here, "Two"), "Here again.");
    let (shown, answer) = editor.ask("session/prompt", prompt(&here, "Three"));
    assert!(answer["error"].is_object(), "{answer}");
    let shown = agent_text(&shown);
    assert!(shown.starts_with("Half of"), "{shown}");
    editor.close();

    let steps = json!([{"text": "And once more."}]);
    let (mut editor, _) = Editor::start(&project, steps, &[]);
    let (updates, answer) = editor.load(&here, &project.root);
    assert!(answer["result"].is_object(), "{answer}");
    // What was on the screen when it broke off is there, once.
    assert!(agent_text(&updates).ends_with(&format!("Here again.{shown}")));
    assert_eq!(editor.next_kind(), "available_commands_update");
    assert_eq!(editor.prompt(&here, "Four"), "And once more.");
    editor.close();
}

#[test]
fn a_session_at_work_elsewhere_is_refused_and_one_whose_process_died_says_so() {
    let project = Project::new();
    let steps = json!(runs(WAITS, "Waited."));
    let mut other = project.turn_command("Wait", steps, &[]).spawn().unwrap();
    project.wait_for("started");
    let take = project.takes().remove(0);
    let (mut editor, _) = Editor::start(&project, json!([{"text": "Going on."}]), &[]);
    let (code, message) = editor.refused(take.as_str(), &project.root);
    assert_eq!(code, "session_busy", "{message}");

    other.kill().unwrap();
    other.wait().unwrap();
    let (updates, answer) = editor.load(take.as_str(), &project.root);
    assert!(answer["result"].is_object(), "{answer}");
    let result = updates
        .iter()
        .find(|update| update["sessionUpdate"] == "tool_call_update")
        .unwrap();
    assert_eq!(result["status"], "failed");
    assert!(result.to_string().contains("Its outcome is unknown"));
    let notice = agent_text(&updates);
    assert!(notice.contains("The last turn was cut off"), "{notice}");
    assert!(notice.contains("execute_command"), "{notice}");
    assert_eq!(editor.next_kind(), "available_commands_update");
    assert_eq!(editor.prompt(take.as_str(), "Go on"), "Going on.");
    project.write("go", "");
    editor.close();
}

#[test]
fn without_saving_no_session_is_offered_or_opened_again() {
    let project = Project::new();
    let take = saved(&project);
    let steps = json!([{"text": "Still here."}]);
    let (mut editor, can) = Editor::start(&project, steps, &["--no-save"]);
    assert_ne!(can["loadSession"], true);
    let (code, _) = editor.refused(take.as_str(), &project.root);
    assert_eq!(code, "session_not_saved");
    let here = editor.new_session(&project);
    assert_eq!(editor.refused(&here, &project.root).0, "session_not_saved");
    // The refusal left the open session as it was.
    assert_eq!(editor.prompt(&here, "Hello"), "Still here.");
    editor.close();
}

/// The rules, the hooks and the ceiling are in that file, so nothing starts without them.
#[test]
fn no_session_opens_while_a_settings_file_cannot_be_read() {
    let project = Project::new();
    let take = saved(&project);
    let steps = json!([{"text": "Still here."}]);
    let (mut editor, _) = Editor::start(&project, steps, &[]);
    project.write(".recode/settings.json", "{\"limits\": {} \"ui\": {}}");

    let params = json!({"cwd": project.root, "mcpServers": []});
    let (_, opened) = editor.ask("session/new", params);
    let error = &opened["error"];
    assert_eq!(error["data"]["code"], "settings_parse_error", "{opened}");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains(".recode/settings.json:1:"), "{message}");
    let (code, _) = editor.refused(take.as_str(), &project.root);
    assert_eq!(code, "settings_parse_error");

    // The file is read again for each session, so the editor need not be restarted.
    project.write(".recode/settings.json", "{}");
    let id = editor.new_session(&project);
    assert_eq!(editor.prompt(&id, "Hello"), "Still here.");
    editor.close();
}

#[test]
fn undo_and_redo_are_answered_without_the_model() {
    let project = Project::new();
    let steps = json!(runs("echo 1 > a", "Wrote it."));
    let (mut editor, _) = Editor::start(&project, steps, &[]);
    let params = json!({"cwd": project.root, "mcpServers": []});
    let (_, opened) = editor.ask("session/new", params);
    let session = opened["result"]["sessionId"].as_str().unwrap();
    let offered = editor.next()["params"]["update"]["availableCommands"].clone();
    let names: Vec<&str> = offered
        .as_array()
        .unwrap()
        .iter()
        .map(|command| command["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["undo", "redo"]);

    let nothing = editor.prompt(session, "/undo");
    assert_eq!(nothing, "Nothing to undo in this project yet.");
    editor.prompt(session, "Write a");
    assert_eq!(project.read("a"), "1\n");
    let messages = stored(&project, &project.takes()[0]);

    let listed = editor.prompt(session, "/undo list");
    assert!(listed.contains(" — Write a (1 file(s))"), "{listed}");
    let undone = editor.prompt(session, "/undo");
    assert!(undone.starts_with("↩ Undid turn-"), "{undone}");
    assert_eq!(project.read("a"), "0\n");
    let redone = editor.prompt(session, "/redo");
    assert!(redone.starts_with("↪ Redid turn-"), "{redone}");
    project.write("a", "1\nand a line of mine\n");
    let refused = editor.prompt(session, "/undo");
    assert!(refused.contains("nothing was undone"), "{refused}");
    assert_eq!(project.read("a"), "1\nand a line of mine\n");
    assert_eq!(project.read("mine"), "nobody touches this\n");

    assert_eq!(project.requests(), 2, "the turn's own two requests");
    assert_eq!(stored(&project, &project.takes()[0]), messages);
    editor.close();
}

#[test]
fn a_session_with_a_prompt_running_is_not_loaded_over_it() {
    let project = Project::new();
    let steps = json!(runs(WAITS, "Waited."));
    let (mut editor, _) = Editor::start(&project, steps, &[]);
    let session = editor.new_session(&project);
    let running = editor.send("session/prompt", prompt(&session, "Wait"));
    project.wait_for("started");

    let (_, answer) = editor.load(&session, &project.root);
    assert_eq!(answer["error"]["data"]["code"], "prompt_running");
    project.write("go", "");
    let (updates, answer) = editor.answer(running);
    assert_eq!(answer["result"]["stopReason"], "end_turn", "{answer}");
    assert_eq!(agent_text(&updates), "Waited.");
    let (updates, _) = editor.load(&session, &project.root);
    assert_eq!(agent_text(&updates), "Waited.");
    editor.close();
}

#[test]
fn of_two_programs_with_one_session_the_second_to_write_loads_it_again() {
    let project = Project::new();
    let take = saved(&project);
    let steps = json!([{"text": "Going on."}]);
    let (mut first, _) = Editor::start(&project, steps.clone(), &[]);
    let (mut second, _) = Editor::start(&project, steps, &[]);
    for editor in [&mut first, &mut second] {
        let (_, answer) = editor.load(take.as_str(), &project.root);
        assert!(answer["result"].is_object(), "{answer}");
        assert_eq!(editor.next_kind(), "available_commands_update");
    }
    assert_eq!(first.prompt(take.as_str(), "First"), "Going on.");
    let requests = project.requests();

    let (_, answer) = second.ask("session/prompt", prompt(take.as_str(), "Second"));
    assert_eq!(answer["error"]["data"]["code"], "session_error", "{answer}");
    assert_eq!(project.requests(), requests, "a refused prompt was sent");
    let (updates, answer) = second.load(take.as_str(), &project.root);
    assert!(answer["result"].is_object(), "{answer}");
    assert!(agent_text(&updates).ends_with("Going on."));
    assert_eq!(second.next_kind(), "available_commands_update");
    assert_eq!(second.prompt(take.as_str(), "Second"), "Going on.");
    first.close();
    second.close();
}
