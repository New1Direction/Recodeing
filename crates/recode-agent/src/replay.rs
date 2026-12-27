//! A saved conversation as the person saw it, for a front end that shows it again.
//!
//! # Limits
//!
//! - Notices and permission questions are not saved with the messages, so they are not here.
//! - Files are not looked at: a result is what a tool said at the time.

use crate::mentions::prompt_as_typed;
use crate::rewind::is_copy;
use crate::session::blocking;
use crate::{AgentError, require_clean};
use recode_core::{Block, Message, MessageKind, Role, TakeId};
use recode_store::Store;
use serde_json::Value;
use std::sync::Arc;

/// Stands in for text that an older version saved and this one would not.
const WITHHELD: &str = "[not shown: this text looks like it holds a credential]";

/// The whole conversation from its first message, also the part that a summary replaced for the
/// model: what the person wrote, without what was added to it; what the model wrote; its tool
/// calls and their results. What only the model reads (guidance, summaries, helper reports) is
/// left out.
pub async fn shown_messages(store: Arc<Store>, take: TakeId) -> Result<Vec<Message>, AgentError> {
    blocking(store, move |db| {
        let bounces = db.bounces(&take)?;
        let stored = db.messages(&take)?.into_iter();
        let seen = stored.filter(|message| !is_copy(message, &bounces));
        seen.filter_map(|stored| shown(stored.message).transpose())
            .collect()
    })
    .await
}

fn shown(message: Message) -> Result<Option<Message>, AgentError> {
    let kind = message.meta.kind;
    let blocks = match message.role {
        Role::Assistant => message.blocks,
        Role::User if kind == MessageKind::ToolResults => message.blocks,
        Role::User if kind.is_written_by_person() => {
            let typed = Block::text(prompt_as_typed(&message));
            let attached = message.blocks.into_iter();
            let attached = attached.filter(|block| block.as_text().is_none());
            std::iter::once(typed).chain(attached).collect()
        }
        Role::User | Role::System => return Ok(None),
    };
    let blocks = blocks.into_iter().map(without_credentials);
    let blocks = blocks.collect::<Result<_, _>>()?;
    Ok(Some(Message { blocks, ..message }))
}

fn without_credentials(block: Block) -> Result<Block, AgentError> {
    if require_clean(&serde_json::to_value(&block)?).is_ok() {
        return Ok(block);
    }
    Ok(match block {
        Block::ToolCall { id, name, .. } => Block::ToolCall {
            id,
            name,
            input: Value::Null,
        },
        Block::ToolResult {
            call_id, is_error, ..
        } => Block::tool_result_text(call_id, WITHHELD, is_error),
        _ => Block::text(WITHHELD),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::{Gain, ModelRef};
    use recode_store::NewTake;
    use serde_json::json;

    fn call(command: &str) -> Block {
        Block::ToolCall {
            id: "c1".into(),
            name: "execute_command".into(),
            input: json!({"command": command}),
        }
    }

    fn assistant(blocks: Vec<Block>) -> Message {
        Message {
            role: Role::Assistant,
            blocks,
            ..Message::user("")
        }
    }

    #[tokio::test]
    async fn only_what_the_person_saw_comes_back_in_its_order() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let new = NewTake::new("/w", "/w", Gain::Hot, ModelRef::new("mock", "m"));
        let take = store.create_take(&new).unwrap().id;
        let said = [
            Message::user("look at @a now\n\n[Inline file reference: a]\nsecret plans"),
            Message::user("guidance").with_kind(MessageKind::Harness),
            assistant(vec![Block::text("Running it."), call("ls")]),
            Message::tool_results(vec![Block::tool_result_text("c1", "a", false)]),
            Message::user("a summary").with_kind(MessageKind::BounceSummary),
            Message::user("and this").with_kind(MessageKind::PunchIn),
            Message::user("a report").with_kind(MessageKind::HelperReport),
            assistant(vec![Block::text("Done.")]),
        ];
        store.append_messages(&take, &said).unwrap();
        let shown = shown_messages(store, take).await.unwrap();
        let texts: Vec<String> = shown.iter().map(Message::text).collect();
        let first = texts[0].trim_end();
        assert_eq!(first, "look at @a now", "{texts:?}");
        assert_eq!(shown[1].blocks, said[2].blocks);
        assert_eq!(shown[2].blocks, said[3].blocks);
        assert_eq!(texts[3..], ["and this", "Done."], "{texts:?}");
    }

    #[test]
    fn a_credential_saved_by_an_older_version_is_not_shown() {
        let key = format!("sk-ant-api03-{}", "a1B2".repeat(20));
        let message = assistant(vec![
            Block::text("before"),
            Block::text(format!("the key is {key}")),
            call(&format!("export KEY={key}")),
            Block::tool_result_text("c1", &key, true),
        ]);
        let shown = shown(message).unwrap().unwrap();
        assert!(!serde_json::to_string(&shown).unwrap().contains(&key));
        assert_eq!(shown.blocks[0], Block::text("before"));
        assert_eq!(shown.blocks[1], Block::text(WITHHELD));
        let result = Block::tool_result_text("c1", WITHHELD, true);
        assert_eq!(shown.blocks[3], result);
    }
}
