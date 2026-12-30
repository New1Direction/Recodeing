//! What became of the messages that the agent of a chat was handed: which still wait, and which it took last. The pages
//! hear of that as it happens. A page that was away for more than a thousand lines (`history.rs`) is told again: else it
//! would take what waits for lost, and could not tell of the rest whether it was run.
//!
//! # Limits
//!
//! - A message is known by its text when the agent takes it, as on the page (`ui/dashboard/11-waiting.js`). Of two that
//!   say the same the one that was handed over first is taken first.
//! - One that a hook refuses is said to wait until the agent has nothing to do.
//! - Of the messages that were taken only the last [`MAX_TAKEN`] are known. A page that was away for more of them than
//!   that takes an older one for lost.

use serde_json::Value;
use std::collections::VecDeque;

const MAX_TAKEN: usize = 1_000;

struct Message {
    /// What the pages were told of it.
    told: Value,
    /// The agent was told to stop after it was handed over.
    is_stopped: bool,
}

#[derive(Default)]
pub(super) struct Handed {
    waiting: Vec<Message>,
    /// The names of those that the agent took, the last one at the end.
    taken: VecDeque<Value>,
}

impl Handed {
    pub(super) fn add(&mut self, told: &str) {
        let told = serde_json::from_str(told).unwrap_or_default();
        self.waiting.push(Message {
            told,
            is_stopped: false,
        });
    }

    pub(super) fn stop(&mut self) {
        for message in &mut self.waiting {
            message.is_stopped = true;
        }
    }

    /// The agent says that it takes a message, has no room for one, or has stopped: then it drops what came before.
    pub(super) fn hear(&mut self, said: &Value) {
        match said["subtype"].as_str().or(said["type"].as_str()) {
            Some("user") => {
                let text = said["message"]["content"][0]["text"].as_str();
                let is_it = |text| self.waiting.iter().position(|one| one.is_in(text));
                if let Some(at) = text.and_then(is_it) {
                    let message = self.waiting.remove(at);
                    self.taken.push_back(message.told["id"].clone());
                    if self.taken.len() > MAX_TAKEN {
                        self.taken.pop_front();
                    }
                }
            }
            Some("input_error") => {
                self.waiting
                    .retain(|one| one.told["input_line"] != said["line"]);
            }
            Some("turn_finished") if said["stop_reason"] == "cancelled" => {
                self.waiting.retain(|one| !one.is_stopped);
            }
            _ => {}
        }
    }

    /// The agent ended, or has nothing to do.
    pub(super) fn drop_waiting(&mut self) {
        self.waiting.clear();
    }

    /// What the pages were told of those that still wait, the oldest first.
    pub(super) fn told(&self) -> impl Iterator<Item = String> {
        self.waiting.iter().map(|one| one.told.to_string())
    }

    pub(super) fn taken(&self) -> Value {
        self.taken.iter().cloned().collect()
    }
}

impl Message {
    /// Whether the agent took this one when it says `text`. What the files say that it names comes after it.
    fn is_in(&self, text: &str) -> bool {
        let own = self.told["text"].as_str();
        let rest = own.and_then(|own| text.strip_prefix(own));
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with("\n\n[Inline "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The agent was handed `texts`, each as a line of its own.
    fn handed(texts: &[&str]) -> Handed {
        let mut handed = Handed::default();
        for (at, text) in texts.iter().enumerate() {
            handed.add(&json!({"id": at, "text": text, "input_line": at + 1}).to_string());
        }
        handed
    }

    fn waiting(handed: &Handed) -> Vec<u64> {
        let id = |told: String| serde_json::from_str::<Value>(&told).unwrap()["id"].as_u64();
        handed.told().map(|told| id(told).unwrap()).collect()
    }

    fn takes(handed: &mut Handed, text: &str) {
        let content = json!([{"type": "text", "text": text}]);
        handed.hear(&json!({"type": "user", "message": {"content": content}}));
    }

    #[test]
    fn a_message_waits_until_the_agent_takes_it() {
        let mut handed = handed(&["go on", "read @a.txt", "go on", "go"]);
        takes(&mut handed, "go on");
        assert_eq!(
            waiting(&handed),
            [1, 2, 3],
            "the first of two that say the same"
        );
        takes(
            &mut handed,
            "read @a.txt\n\n[Inline file a.txt]\nwhat it says",
        );
        assert_eq!(waiting(&handed), [2, 3]);
        takes(&mut handed, "go on and on");
        assert_eq!(waiting(&handed), [2, 3], "another one, from elsewhere");
        let result = json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "go"}]}});
        handed.hear(&result);
        assert_eq!(waiting(&handed), [2, 3], "the result of a call");
        assert_eq!(handed.taken(), json!([0, 1]));
        handed.drop_waiting();
        assert!(waiting(&handed).is_empty());
        assert_eq!(handed.taken(), json!([0, 1]), "they were run");
    }

    #[test]
    fn only_the_last_messages_that_were_taken_are_known() {
        let texts: Vec<String> = (0..=MAX_TAKEN).map(|at| format!("message {at}")).collect();
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let mut handed = handed(&texts);
        for text in texts {
            takes(&mut handed, text);
        }
        let taken = handed.taken();
        assert_eq!(taken.as_array().map(Vec::len), Some(MAX_TAKEN));
        let ends = (&taken[0], &taken[MAX_TAKEN - 1]);
        assert_eq!(ends, (&json!(1), &json!(MAX_TAKEN)));
    }

    #[test]
    fn a_message_that_the_agent_has_no_room_for_does_not_wait() {
        let mut handed = handed(&["one", "two"]);
        handed.hear(&json!({"type": "system", "subtype": "input_error", "line": 2}));
        assert_eq!(waiting(&handed), [0]);
    }

    #[test]
    fn a_stop_drops_what_came_before_it() {
        let ends =
            |why: &str| json!({"type": "system", "subtype": "turn_finished", "stop_reason": why});
        for (why, left) in [("cancelled", vec![2]), ("end_turn", vec![0, 1, 2])] {
            let mut handed = handed(&["one", "two"]);
            handed.stop();
            handed.add(&json!({"id": 2, "text": "after it", "input_line": 4}).to_string());
            handed.hear(&ends(why));
            assert_eq!(waiting(&handed), left, "{why}");
        }
    }
}
