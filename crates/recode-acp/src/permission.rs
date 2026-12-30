//! A permission request as an ACP client sees it: the answers it is offered, and what its reply means.

use agent_client_protocol::v1::schema::{
    PermissionOption, PermissionOptionKind, RequestPermissionOutcome, RequestPermissionResponse,
};
use recode_core::Answer;

/// The option id the client selects to let one call run.
pub(crate) const ALLOW_ONCE: &str = "allow_once";
/// The option id the client selects to refuse one call.
pub(crate) const REJECT_ONCE: &str = "reject_once";
pub(crate) const ALLOW_NETWORK: &str = "allow_network";

/// The answers offered for a permission request: once and no, and the network for the folder where the gate offers
/// that. It keeps the command in the sandbox. An "always" that lets a program out of it is not offered here.
pub(crate) fn permission_options(question: &recode_core::Question) -> Vec<PermissionOption> {
    let mut options = vec![PermissionOption::new(
        ALLOW_ONCE,
        "Allow",
        PermissionOptionKind::AllowOnce,
    )];
    let network = recode_gate::OPTION_ALLOW_NETWORK;
    if question.options.iter().any(|option| option == network) {
        let kind = PermissionOptionKind::AllowAlways;
        options.push(PermissionOption::new(ALLOW_NETWORK, network, kind));
    }
    options.push(PermissionOption::new(
        REJECT_ONCE,
        "Deny",
        PermissionOptionKind::RejectOnce,
    ));
    options
}

/// Recodeing's answer for the client's reply to a permission request. Only a selected
/// `allow_once` or `allow_network` allows. A cancelled request counts as closed without an answer; an unknown
/// option or a failed request counts as nobody being able to answer. Each of those denies.
pub(crate) fn permission_answer<E>(reply: Result<RequestPermissionResponse, E>) -> Answer {
    match reply.map(|response| response.outcome) {
        Ok(RequestPermissionOutcome::Selected(selected)) => match &*selected.option_id.0 {
            ALLOW_ONCE => Answer::Chose {
                value: recode_gate::OPTION_ALLOW_ONCE.into(),
            },
            ALLOW_NETWORK => Answer::Chose {
                value: recode_gate::OPTION_ALLOW_NETWORK.into(),
            },
            REJECT_ONCE => Answer::Chose {
                value: recode_gate::OPTION_DENY.into(),
            },
            _ => Answer::Unavailable,
        },
        Ok(RequestPermissionOutcome::Cancelled) => Answer::Dismissed,
        Ok(_) | Err(_) => Answer::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::SelectedPermissionOutcome;

    fn selected(option: &str) -> Result<RequestPermissionResponse, ()> {
        Ok(RequestPermissionResponse::new(
            RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option.to_owned())),
        ))
    }

    #[test]
    fn only_a_selected_allow_once_allows() {
        assert_eq!(
            permission_answer(selected(ALLOW_ONCE)),
            Answer::Chose {
                value: recode_gate::OPTION_ALLOW_ONCE.into()
            }
        );
        assert_eq!(
            permission_answer(selected(REJECT_ONCE)),
            Answer::Chose {
                value: recode_gate::OPTION_DENY.into()
            }
        );
    }

    #[test]
    fn unknown_cancelled_and_failed_permission_answers_deny() {
        assert_eq!(
            permission_answer(selected("allow_always")),
            Answer::Unavailable
        );
        assert_eq!(
            permission_answer(selected("Allow once")),
            Answer::Unavailable
        );
        assert_eq!(
            permission_answer::<()>(Ok(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled
            ))),
            Answer::Dismissed
        );
        assert_eq!(
            permission_answer::<&str>(Err("connection closed")),
            Answer::Unavailable
        );
    }

    #[test]
    fn the_options_are_allow_once_and_deny_only() {
        let mut question = recode_core::Question {
            kind: recode_core::QuestionKind::Permission,
            title: "Run it?".into(),
            detail: None,
            options: ["Allow once", "Always allow npm outside the sandbox", "Deny"]
                .map(String::from)
                .to_vec(),
            allow_other: false,
        };
        let options = permission_options(&question);
        let ids: Vec<_> = options.iter().map(|o| o.option_id.0.to_string()).collect();
        assert_eq!(ids, [ALLOW_ONCE, REJECT_ONCE]);
        assert_eq!(options[0].kind, PermissionOptionKind::AllowOnce);
        assert_eq!(options[1].kind, PermissionOptionKind::RejectOnce);

        // Where the gate offers the network for the folder, so does the editor.
        let network = recode_gate::OPTION_ALLOW_NETWORK;
        question.options.insert(1, network.into());
        let options = permission_options(&question);
        let ids: Vec<_> = options.iter().map(|o| o.option_id.0.to_string()).collect();
        assert_eq!(ids, [ALLOW_ONCE, ALLOW_NETWORK, REJECT_ONCE]);
        assert_eq!(options[1].name, network);
        assert_eq!(options[1].kind, PermissionOptionKind::AllowAlways);
        let answer = permission_answer(selected(ALLOW_NETWORK));
        assert_eq!(
            answer,
            Answer::Chose {
                value: network.into()
            }
        );
    }
}
