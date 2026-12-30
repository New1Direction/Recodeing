//! Asking the person on the plain terminal: for a permission, or to choose an answer.

use crate::plain_chat::bounded_input_line;
use crate::terminal::terminal_safe;
use recode_core::{Answer, Question};
use recode_gate::OPTION_ALLOW_NETWORK;
use std::io::{self, Write};

pub(crate) fn prompt_permission(question: &Question) -> Answer {
    eprintln!("\n{}", terminal_safe(&question.title));
    if let Some(detail) = &question.detail {
        eprintln!("{}", terminal_safe(detail));
    }
    let offers_network = question.options.iter().any(|o| o == OPTION_ALLOW_NETWORK);
    match offers_network {
        true => eprint!("Allow? [y/N, or network for \"{OPTION_ALLOW_NETWORK}\"] "),
        false => eprint!("Allow? [y/N] "),
    }
    if io::stderr().flush().is_err() {
        return Answer::Unavailable;
    }
    let mut answer = String::new();
    match io::stdin().read_line(&mut answer) {
        Ok(0) | Err(_) => Answer::Unavailable,
        Ok(_) => Answer::Chose {
            value: typed_permission(&answer, offers_network),
        },
    }
}

/// What was typed, as the gate reads it. `network` is short for the answer of that name where it is offered.
fn typed_permission(typed: &str, offers_network: bool) -> String {
    match typed.trim() {
        word if offers_network && word.eq_ignore_ascii_case("network") => {
            OPTION_ALLOW_NETWORK.to_string()
        }
        typed => typed.to_string(),
    }
}

pub(crate) fn prompt_choice(question: &Question) -> Answer {
    eprintln!("\n[assistant question; this is not a permission request]");
    eprintln!("{}", terminal_safe(&question.title));
    if let Some(detail) = &question.detail {
        eprintln!("{}", terminal_safe(detail));
    }
    for (index, option) in question.options.iter().enumerate() {
        eprintln!("{}. {}", index + 1, terminal_safe(option));
    }
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    for _ in 0..3 {
        if question.allow_other {
            eprint!("Choose a number or type another answer (blank cancels): ");
        } else {
            eprint!("Choose a number (blank cancels): ");
        }
        if io::stderr().flush().is_err() {
            return Answer::Unavailable;
        }
        match bounded_input_line(&mut reader) {
            Ok(Some(line)) => match parse_choice_answer(question, &line) {
                Some(answer) => return answer,
                None => eprintln!("[invalid answer; try again]"),
            },
            Ok(None) | Err(_) => return Answer::Unavailable,
        }
    }
    Answer::Unavailable
}

fn parse_choice_answer(question: &Question, line: &str) -> Option<Answer> {
    let value = line.trim();
    if value.is_empty() {
        return Some(Answer::Dismissed);
    }
    if value.len() > 2048
        || value.chars().any(|ch| {
            ch.is_control()
                || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return None;
    }
    if value.chars().all(|ch| ch.is_ascii_digit()) && !question.options.is_empty() {
        let index = value.parse::<usize>().ok()?.checked_sub(1)?;
        return question.options.get(index).map(|option| Answer::Chose {
            value: option.clone(),
        });
    }
    if question.allow_other || question.options.iter().any(|option| option == value) {
        return Some(Answer::Chose {
            value: value.to_owned(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::QuestionKind;

    fn question(allow_other: bool) -> Question {
        Question {
            kind: QuestionKind::Choice,
            title: "Choose".into(),
            detail: None,
            options: vec!["SQLite".into(), "Postgres".into()],
            allow_other,
        }
    }

    #[test]
    fn choice_input_requires_an_offered_option_when_other_is_disabled() {
        let question = question(false);
        assert_eq!(
            parse_choice_answer(&question, "2\n"),
            Some(Answer::Chose {
                value: "Postgres".into()
            })
        );
        assert_eq!(
            parse_choice_answer(&question, "SQLite"),
            Some(Answer::Chose {
                value: "SQLite".into()
            })
        );
        assert_eq!(
            parse_choice_answer(&question, "\n"),
            Some(Answer::Dismissed)
        );
        assert_eq!(parse_choice_answer(&question, "9"), None);
        assert_eq!(parse_choice_answer(&question, "something else"), None);
    }

    #[test]
    fn other_answers_are_bounded_and_numeric_input_stays_a_choice() {
        let question = question(true);
        assert_eq!(
            parse_choice_answer(&question, "MariaDB"),
            Some(Answer::Chose {
                value: "MariaDB".into()
            })
        );
        assert_eq!(parse_choice_answer(&question, "3"), None);
        assert_eq!(parse_choice_answer(&question, "0"), None);
        assert_eq!(parse_choice_answer(&question, "1\u{202e}"), None);
        assert_eq!(parse_choice_answer(&question, &"a".repeat(2049)), None);
    }
}
