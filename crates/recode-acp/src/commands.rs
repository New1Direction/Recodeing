//! The slash commands an editor offers in a session: undoing and redoing what a turn did to the
//! project's files. The client sends one as an ordinary prompt; it is answered here, and no model
//! is asked.
//!
//! # Limits
//!
//! - Only a prompt that is the command and nothing else counts. With a file attached or a word in
//!   front it is a message for the model.
//! - The answer is shown and not saved: the model does not see it, and `session/load` does not
//!   repeat it.
//! - Going back to an earlier message is not offered: the protocol has no way to take messages out
//!   of the client's view.

use agent_client_protocol::v1::schema::{
    AvailableCommand, AvailableCommandInput, AvailableCommandsUpdate, ContentBlock, ContentChunk,
    SessionUpdate, UnstructuredCommandInput,
};
use recode_agent::recovery::{Recovery, RecoveryError};
use recode_tape::redact::redact_string;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// With what followed it: an ID, `list` or nothing.
    Undo(String),
    Redo,
}

/// What the client is told it can offer.
pub(crate) fn offered() -> SessionUpdate {
    let hint = UnstructuredCommandInput::new("list, or the ID of a turn; empty for the last turn");
    SessionUpdate::AvailableCommandsUpdate(AvailableCommandsUpdate::new(vec![
        AvailableCommand::new("undo", "Take back the files a turn changed")
            .input(AvailableCommandInput::Unstructured(hint)),
        AvailableCommand::new("redo", "Put the files of the last undo forward again"),
    ]))
}

/// The command that a prompt is, if it is one.
pub(crate) fn asked(blocks: &[ContentBlock]) -> Option<Command> {
    let [ContentBlock::Text(text)] = blocks else {
        return None;
    };
    let line = text.text.trim();
    let (command, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    match (command, rest.trim()) {
        ("/undo", rest) => Some(Command::Undo(rest.to_owned())),
        ("/redo", "") => Some(Command::Redo),
        _ => None,
    }
}

/// Does what was asked and gives the message to show, a refusal too.
pub(crate) async fn run(
    recovery: Result<Recovery, RecoveryError>,
    command: Command,
) -> SessionUpdate {
    let done = match (recovery, command) {
        (Ok(recovery), Command::Undo(arg)) => recovery.undo_command(Some(&arg)).await,
        (Ok(recovery), Command::Redo) => recovery.redo_command().await,
        (Err(error), _) => Err(error),
    };
    let text = done.unwrap_or_else(|error| error.to_string());
    say(&text)
}

/// A message that is Recodeing's and not the model's, for what the person has to see.
pub(crate) fn say(text: &str) -> SessionUpdate {
    let text = redact_string(text).0;
    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(text)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::ResourceLink;

    #[test]
    fn a_prompt_that_is_only_the_command_is_one() {
        let asked = |text: &str| asked(&[ContentBlock::from(text)]);
        assert_eq!(asked("/undo"), Some(Command::Undo("".into())));
        assert_eq!(asked(" /undo  list \n"), Some(Command::Undo("list".into())));
        assert_eq!(asked("/redo"), Some(Command::Redo));
        for text in ["undo", "please /undo", "/undone", "/redo it all", "/rewind"] {
            assert_eq!(asked(text), None, "{text}");
        }
    }

    #[test]
    fn a_prompt_with_a_file_is_for_the_model() {
        let link = ResourceLink::new("a", "file:///project/a");
        let blocks = [
            ContentBlock::from("/undo"),
            ContentBlock::ResourceLink(link),
        ];
        assert_eq!(asked(&blocks), None);
        assert_eq!(asked(&[]), None);
    }
}
