//! What the person's answer to the gate's question comes to.

use super::{
    AskTicket, Decision, Gate, OPTION_ALLOW_COMMAND, OPTION_ALLOW_ONCE, OPTION_DENY, Resolution,
    option_allow_tool,
};
use crate::error::BlockCode;
use crate::outside_sandbox::{OPTION_ALLOW_NETWORK, option_allow_outside_sandbox};
use crate::record::{GateRecord, RecordOutcome};
use recode_core::Answer;
use serde_json::{Value, json};

impl Gate {
    /// Turn the person's answer to an [`AskTicket`] into a final decision, remembering an
    /// approval if they asked for that. Pure apart from the approvals list.
    pub fn resolve(&self, ticket: &AskTicket, answer: &Answer) -> Resolution {
        let allow = |choice: &str| -> Resolution {
            let decision = match (&ticket.input, &ticket.modified_by) {
                (Some(input), by) => Decision::AllowModified {
                    input: input.clone(),
                    by: by.clone().unwrap_or_else(|| "hook".to_string()),
                },
                (None, _) => Decision::Allow,
            };
            Resolution {
                decision,
                record: GateRecord::new(
                    "ask.allow",
                    RecordOutcome::Allow,
                    format!("the person allowed `{}` ({choice})", ticket.tool),
                    json!({"choice": choice}),
                ),
                remembered_outside_sandbox: None,
                network_in_folder: false,
            }
        };
        let deny = |code: BlockCode, event: &str, message: String, note: &str| -> Resolution {
            Resolution {
                decision: Decision::Block {
                    code,
                    message,
                    by: event.to_string(),
                },
                record: GateRecord::block(event, code, note, Value::Null),
                remembered_outside_sandbox: None,
                network_in_folder: false,
            }
        };

        match answer {
            Answer::Chose { value } => {
                let value = value.trim();
                let plain_yes = [
                    "allow once",
                    "allow",
                    "allow_once",
                    "approve",
                    "yes",
                    "y",
                    "ok",
                ]
                .iter()
                .any(|word| value.eq_ignore_ascii_case(word));
                if value == OPTION_ALLOW_ONCE || plain_yes {
                    allow("once")
                } else if value == OPTION_ALLOW_COMMAND && ticket.command.is_some() {
                    match &ticket.command {
                        Some(key) if ticket.leaves_sandbox() => {
                            let approvals = &self.inner.approvals;
                            approvals.allow_outside_sandbox_command(key.clone());
                        }
                        Some(key) => self.inner.approvals.allow_command(key.clone()),
                        None => {}
                    }
                    allow("this exact command for the rest of the take")
                } else if value == OPTION_ALLOW_NETWORK && ticket.offers_network {
                    Resolution {
                        network_in_folder: true,
                        ..allow("in the sandbox, with the network in this folder from now on")
                    }
                } else if let Some(program) = ticket
                    .outside_sandbox_program
                    .as_deref()
                    .filter(|program| value == option_allow_outside_sandbox(program))
                {
                    self.inner.approvals.allow_outside_sandbox_program(program);
                    Resolution {
                        remembered_outside_sandbox: Some(program.to_string()),
                        ..allow("this program outside the sandbox from now on")
                    }
                } else if ticket.offers_tool && value == option_allow_tool(&ticket.tool) {
                    self.inner.approvals.allow_tool(&ticket.tool);
                    allow("this tool for the rest of the take")
                } else if value == OPTION_DENY || value.is_empty() {
                    deny(
                        BlockCode::Denied,
                        "ask.deny",
                        format!(
                            "The person was asked and said no. `{}` did not run. Do not try to get the same result another way; carry on without it or ask the person what they would like instead.",
                            ticket.tool
                        ),
                        "the person said no",
                    )
                } else {
                    deny(
                        BlockCode::Denied,
                        "ask.deny",
                        format!(
                            "The person was asked and did not allow `{}`; it did not run. They answered: {}",
                            ticket.tool, value
                        ),
                        "the person answered in their own words instead of allowing",
                    )
                }
            }
            Answer::Dismissed => deny(
                BlockCode::Denied,
                "ask.deny",
                format!(
                    "The person closed the question without answering, which counts as no. `{}` did not run. Do not retry it unasked.",
                    ticket.tool
                ),
                "the person closed the question",
            ),
            Answer::Unavailable => deny(
                BlockCode::ApprovalUnavailable,
                "ask.unavailable",
                format!(
                    "`{}` needs the person's approval and nobody can be asked right now, so it did not run. Do not retry it. Finish what you can without it and say plainly that this step needs approval.",
                    ticket.tool
                ),
                "nobody could be asked",
            ),
        }
    }
}
