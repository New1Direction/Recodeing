//! The conversation as Codex takes it, and its answers as Recodeing saves them.
//!
//! Both are items of OpenAI's Responses API, so what is saved is the same as with an API key or from the plan itself, and
//! a chat can go on with any of them.

use super::super::CONNECTION;
use crate::openai_responses_impl::{Shape, input_messages, tool_result_output};
use crate::openai_tools::GROUP;
use recode_core::content::Part;
use recode_core::{Block, Channel, LlmError, Message, MessageKind, ModelRequest, Role, ToolSpec};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The group that Codex offers a program's tools in.
const GROUP_AT_CODEX: &str = "functions";
const LONGEST_NAME: usize = 64;
/// How long a task may take, as with an API key.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// The name of a tool for Codex, which keeps some for itself and refuses a program's tool that has one of them.
fn name_at_codex(name: &str) -> String {
    let is_taken = ["exec_command", "shell_command", "mcp"].contains(&name);
    let is_plain = |c: &char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    let is_fine = name.len() <= LONGEST_NAME && name.chars().all(|c| is_plain(&c));
    if is_fine && !is_taken && !name.starts_with("mcp__") {
        return name.to_owned();
    }
    let plain = name.chars().map(|c| if is_plain(&c) { c } else { '_' });
    let other: String = "tool_".chars().chain(plain).collect();
    if is_fine && other.len() <= LONGEST_NAME {
        return other;
    }
    // Two long names may begin alike.
    let digest = Sha256::digest(name.as_bytes());
    let mark: String = digest[..5]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let begins: String = other.chars().take(LONGEST_NAME - mark.len() - 1).collect();
    format!("{begins}_{mark}")
}

/// The tools of a request, as a thread is opened with them.
pub(super) fn tools(offered: &[ToolSpec]) -> Vec<Value> {
    let offered = offered.iter().filter(|tool| !tool.deferred);
    offered
        .map(|tool| {
            json!({
                "type": "function", "name": name_at_codex(&tool.name),
                "description": tool.description, "inputSchema": tool.input_schema
            })
        })
        .collect()
}

/// Our name of the tool that Codex calls `name`, when it was offered.
pub(super) fn our_name<'a>(name: &str, offered: &'a [ToolSpec]) -> Option<&'a str> {
    let mut offered = offered.iter().filter(|tool| !tool.deferred);
    let tool = offered.find(|tool| name_at_codex(&tool.name) == name)?;
    Some(&tool.name)
}

/// The whole conversation of `request`.
pub(super) fn of(request: &ModelRequest) -> Result<Vec<Value>, LlmError> {
    let items = input_messages(request, Shape::ChatGptPlan)?.into_iter();
    items
        .filter_map(|item| for_codex(item).transpose())
        .collect()
}

/// The same of some messages alone.
pub(super) fn of_messages(messages: &[Message]) -> Result<Vec<Value>, LlmError> {
    of(&ModelRequest::simple(
        "",
        Channel::Main,
        "",
        messages.to_vec(),
    ))
}

/// An item of the plan's own requests in the form that Codex takes, or `None` for one that Codex has no use for.
fn for_codex(mut item: Value) -> Result<Option<Value>, LlmError> {
    if item.get("type").is_none() {
        item["type"] = json!("message");
    }
    match item["type"].as_str().unwrap_or_default() {
        "message" => {
            let is_said_by_model = item["role"] == "assistant";
            if let Some(text) = item["content"].as_str() {
                let kind = if is_said_by_model {
                    "output_text"
                } else {
                    "input_text"
                };
                item["content"] = json!([{"type": kind, "text": text}]);
            }
            for part in item["content"].as_array_mut().into_iter().flatten() {
                if part["type"] == "refusal" {
                    *part = json!({"type": "output_text", "text": part["refusal"]});
                }
                if part["type"] == "input_file" {
                    return Err(no_files(part["filename"].as_str().unwrap_or("a file")));
                }
            }
        }
        "function_call" => {
            let name = item["name"].as_str().unwrap_or_default();
            item["name"] = json!(name_at_codex(name));
            item["namespace"] = json!(GROUP_AT_CODEX);
        }
        "function_call_output" | "reasoning" | "web_search_call" => {}
        // The clock and the time limit of a request with an API key. Codex tells the time in another way.
        _ => return Ok(None),
    }
    Ok(Some(item))
}

fn no_files(name: &str) -> LlmError {
    LlmError::Plan {
        connection: CONNECTION.into(),
        code: "codex_takes_no_files".into(),
        message: format!(
            "Persistent mode with a ChatGPT plan goes through the Codex program, which takes no files, and this chat has {name}. Nothing was sent. Choose another effort, or begin a new chat and name the file's path in the task"
        ),
    }
}

/// An item that OpenAI sent through Codex, as it is saved.
pub(super) fn saved(mut item: Value, offered: &[ToolSpec]) -> Value {
    if let Some(fields) = item.as_object_mut() {
        fields.remove("internal_chat_message_metadata_passthrough");
        fields.retain(|_, value| !value.is_null());
        // Codex made these numbers up, and OpenAI does not know them.
        if fields.get("role").is_some_and(|role| role != "assistant") {
            fields.remove("id");
        }
    }
    if item["type"] == "function_call" {
        let name = item["name"].as_str().unwrap_or_default();
        if let Some(name) = our_name(name, offered) {
            item["name"] = json!(name);
        }
        item["namespace"] = json!(GROUP);
    }
    item
}

/// What `messages` say about the calls in `waiting`, in that order, as Codex takes an answer. `None` unless all of them
/// and no others are answered.
pub(super) fn answers(messages: &[Message], waiting: &[(Value, String)]) -> Option<Vec<Value>> {
    let blocks = messages.iter().flat_map(|message| &message.blocks);
    let results: Vec<_> = blocks
        .filter_map(|block| match block {
            Block::ToolResult {
                call_id,
                is_error,
                parts,
            } => Some((call_id, answer(parts, *is_error))),
            _ => None,
        })
        .collect();
    if results.len() != waiting.len() {
        return None;
    }
    let answer_to = |call: &String| results.iter().find(|(id, _)| *id == call);
    waiting
        .iter()
        .map(|(_, call)| answer_to(call).map(|(_, answer)| answer.clone()))
        .collect()
}

/// The result of a tool. The model reads the same as on the direct way.
fn answer(parts: &[Part], is_error: bool) -> Value {
    let words = |text: &Value| json!({"type": "inputText", "text": text});
    let content: Vec<Value> = match tool_result_output(parts, is_error) {
        Value::Array(parts) => parts
            .iter()
            .map(|part| match part["type"].as_str() {
                Some("input_image") => json!({"type": "inputImage", "imageUrl": part["image_url"]}),
                _ => words(&part["text"]),
            })
            .collect(),
        text => vec![words(&text)],
    };
    json!({"success": !is_error, "contentItems": content})
}

/// The place of the message that gave the task which is worked on.
fn task(messages: &[Message]) -> Option<usize> {
    messages.iter().rposition(|message| {
        message.role == Role::User
            && matches!(message.meta.kind, MessageKind::Normal | MessageKind::LineUp)
    })
}

/// How long that task may take. Without a date on it, it was given now.
pub(super) fn until(messages: &[Message]) -> SystemTime {
    let given = task(messages).map(|at| messages[at].meta.created_ms);
    let given = given.filter(|at| *at > 0);
    let given = given.and_then(|at| UNIX_EPOCH.checked_add(Duration::from_millis(at)));
    given.unwrap_or_else(SystemTime::now) + DAY
}

/// What the model has to be told about that, unless a reply to this task has it. An isolated thread of Codex says nothing
/// about it.
pub(super) fn new_deadline(until: SystemTime, messages: &[Message]) -> Option<Value> {
    let text = format!(
        "The person chose persistent mode for this task. It may take until {}.",
        utc(until)
    );
    let words = json!([{"type": "input_text", "text": text}]);
    let deadline = json!({"type": "message", "role": "developer", "content": words});
    let replies = messages[task(messages).unwrap_or_default()..].iter();
    let mut told = replies
        .filter_map(|reply| reply.origin.as_ref()?.wire.as_array())
        .flatten();
    (!told.any(|item| *item == deadline)).then_some(deadline)
}

/// `2027-01-02 22:30 UTC`. The date is Howard Hinnant's "civil from days".
fn utc(at: SystemTime) -> String {
    let seconds = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let (days, minutes) = (seconds / 86_400, seconds % 86_400 / 60);
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let (year, month) = match month {
        0..=9 => (era * 400 + year, month + 3),
        _ => (era * 400 + year + 1, month - 9),
    };
    let (hour, minute) = (minutes / 60, minutes % 60);
    format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_told_as_its_date() {
        for (seconds, told) in [
            (0, "1970-01-01 00:00 UTC"),
            (951_782_399, "2000-02-28 23:59 UTC"),
            (951_782_400, "2000-02-29 00:00 UTC"),
            (1_798_761_599, "2026-12-31 23:59 UTC"),
            (1_798_761_600, "2027-01-01 00:00 UTC"),
            (1_835_395_140, "2028-02-28 23:59 UTC"),
            (1_835_481_600, "2028-03-01 00:00 UTC"),
        ] {
            let at = UNIX_EPOCH + Duration::from_secs(seconds);
            assert_eq!(utc(at), told);
        }
    }

    /// Codex waits for an answer to each of its questions, so a conversation that has other ones is not this run's.
    #[test]
    fn every_waiting_call_is_answered_and_no_other() {
        let result = |call: &str| Block::tool_result_text(call, call, false);
        let waiting = [(json!(7), "b".to_owned()), (json!(8), "a".to_owned())];
        let of = |blocks: Vec<Block>| {
            let answers = answers(&[Message::tool_results(blocks)], &waiting)?;
            let words = answers
                .iter()
                .map(|answer| answer["contentItems"][0]["text"].clone());
            Some(words.collect::<Vec<_>>())
        };
        assert_eq!(
            of(vec![result("a"), result("b")]),
            Some(vec![json!("b"), json!("a")])
        );
        assert_eq!(of(vec![result("a")]), None);
        assert_eq!(of(vec![result("a"), result("b"), result("c")]), None);
        assert_eq!(of(vec![result("a"), result("c")]), None);
    }

    #[test]
    fn a_task_without_a_date_was_given_now() {
        let until = until(&[Message::user("go")]);
        let left = until.duration_since(SystemTime::now()).unwrap();
        assert!(left > DAY - Duration::from_secs(60), "{left:?}");
    }

    /// Names that differ only at their end stay apart, and a letter that Codex does not take is no reason to fail.
    #[test]
    fn every_name_is_one_that_codex_takes() {
        let long = |end: &str| format!("mcp__server__{}{end}", "x".repeat(70));
        let names = [
            long("a"),
            long("b"),
            "b\u{fc}cher.lesen".into(),
            "b_cher_lesen".into(),
        ];
        let at_codex: Vec<_> = names.iter().map(|name| name_at_codex(name)).collect();
        for (at, name) in at_codex.iter().enumerate() {
            assert!(name.len() <= LONGEST_NAME && name.is_ascii(), "{name}");
            assert!(!at_codex[..at].contains(name), "{at_codex:?}");
        }
        assert_eq!(at_codex[3], "b_cher_lesen");
    }
}
