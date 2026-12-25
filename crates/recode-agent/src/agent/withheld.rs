//! A reply that holds something shaped like a credential is not used, and the model is asked again.
//!
//! Such a reply is never saved, sent back, shown as an answer or run. It used to end the turn and
//! the conversation with it, although most of the time the text is a constant, a label or an
//! example. Now the person is told, and the model gets a message that says which shape was found, so
//! that it can write the same thing in another way. The message never repeats the text itself.
//!
//! This is a new request with one more message in it, not the same request sent twice.
//!
//! # Limits
//!
//! - [`MOST_TRIES`] times in one turn. After that the turn stops and says why.
//! - Each time costs a whole reply more.
//! - The message can lead a model that means to write a real credential to hide its shape. It could do
//!   that before: the check knows shapes, not secrets.
//! - Details of why the provider stopped are not the model's to change. If they hold such a shape, the
//!   turn stops at once.

use crate::*;
use recode_core::{Completion, MessageKind};
use std::collections::BTreeSet;

/// How often in one turn the model is asked for another reply.
const MOST_TRIES: usize = 2;

/// What a rule of the redactor looks for, in words that hold no such text themselves.
fn shape(rule: &str) -> &'static str {
    match rule {
        "env_assignment" => {
            "a name in capitals that ends in PASSWORD, SECRET, TOKEN, API_KEY or the like, with a value after it"
        }
        "json_secret_field" => {
            "a quoted field called password, secret, token or the like, with a quoted value"
        }
        "sensitive_key" => "a value in a field called password, secret, token or the like",
        "url_credentials" => "a user name and a password in a URL",
        "bearer_token" => "a bearer token",
        "private_key_block" => "a private key",
        "jwt" => "a signed web token (JWT)",
        _ => "a key in the form a provider gives out",
    }
}

fn shapes(message: &Message) -> Result<String, AgentError> {
    let found: BTreeSet<&str> = recode_tape::redact::scan(&serde_json::to_value(message)?)
        .iter()
        .map(|finding| shape(finding.rule))
        .collect();
    Ok(found.into_iter().collect::<Vec<_>>().join("; and "))
}

impl Agent {
    /// Leaves an unclean reply out of the conversation and asks for another one, or stops the turn:
    /// after [`MOST_TRIES`], and when this was the last request the turn may make.
    pub(crate) async fn withhold_reply(
        &mut self,
        completion: &Completion,
        last_request: bool,
        on_update: &mut impl FnMut(Update<'_>),
    ) -> Result<(), AgentError> {
        require_clean(&serde_json::to_value(&completion.stop)?)?;
        let found = shapes(&completion.message)?;
        if last_request || self.withheld_replies >= MOST_TRIES {
            return Err(AgentError::ReplyWithheld(found));
        }
        self.withheld_replies += 1;
        on_update(Update::Notice(&format!(
            "The reply looked like it held a credential ({found}), so it was not saved or run. Asking for another one ({} of {MOST_TRIES}).",
            self.withheld_replies
        )));
        let message = Message::user(format!(
            "[Recodeing] Your last reply was not saved or run, and you cannot see it: it held {found}. That is blocked because it can be a credential.\n\
             - If it is a constant, a label or an example, give the whole reply again and write that part in another way: another name, or no value in an example.\n\
             - If it stands for a real credential, never write the credential, in any form. Refer to it, as in `${{NAME}}` or `os.environ[\"NAME\"]`, or ask the person to put it in place."
        ))
        .with_kind(MessageKind::Harness);
        self.append_message(&message).await?;
        self.messages.push(message);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_said_about_a_rule_never_sets_the_check_off_itself() {
        for rule in recode_tape::redact::rule_ids() {
            assert!(recode_tape::redact::is_clean_str(shape(rule)), "{rule}");
        }
    }
}
