//! The plain chat of the real `recode`, typed at line by line. It needs `common/project.rs` beside it.

#![allow(dead_code)]

use crate::project::{OPEN, PATIENCE, Project};
use serde_json::Value;
use std::io::{Read as _, Write as _};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

/// A plain chat whose person waits for the prompt before typing the next line.
pub struct Chat {
    child: Child,
    stdin: Option<ChildStdin>,
    heard: Receiver<String>,
}

impl Chat {
    pub fn start(project: &Project, steps: Value, more: &[&str]) -> Self {
        let script = project.script(steps);
        let args = [&OPEN[..], &["--mock", script.to_str().unwrap()], more].concat();
        Self::of(project.recode(&args))
    }

    /// The chat that `command` starts.
    pub fn of(mut command: Command) -> Self {
        let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
        let (tell, heard) = channel();
        let mut stderr = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(count) = stderr.read(&mut buffer) {
                let text = String::from_utf8_lossy(&buffer[..count]).into_owned();
                if count == 0 || tell.send(text).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        let chat = Self {
            child,
            stdin,
            heard,
        };
        chat.until_prompt();
        chat
    }

    /// What stderr said until the program asks for the next line.
    pub fn until_prompt(&self) -> String {
        let deadline = Instant::now() + PATIENCE;
        let mut text = String::new();
        while !text.ends_with("recode> ") {
            let left = deadline.saturating_duration_since(Instant::now());
            let more = self.heard.recv_timeout(left);
            text.push_str(&more.unwrap_or_else(|_| panic!("no prompt came: {text}")));
        }
        text
    }

    /// Types a line and returns what stderr said about it.
    pub fn says(&mut self, line: &str) -> String {
        writeln!(self.stdin.as_mut().unwrap(), "{line}").unwrap();
        self.until_prompt()
    }

    /// Ends the chat, which must have gone well, and returns the answers it printed.
    pub fn quits(mut self) -> String {
        drop(self.stdin.take());
        let mut answers = String::new();
        let mut stdout = self.child.stdout.take().unwrap();
        stdout.read_to_string(&mut answers).unwrap();
        assert!(self.child.wait().unwrap().success(), "{answers}");
        answers
    }
}
