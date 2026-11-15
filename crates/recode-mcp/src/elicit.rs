//! Answering a server that asks for input in the middle of a call (MCP "elicitation").
//!
//! A server may ask the person a question while one of its tools runs. Simple forms are put to
//! the person through [`Asker`] (in the product, [`recode_core::Host::ask`]), one question per
//! field. Everything else is declined, and so is every request when nobody is watching.
//!
//! | The server asks for | What happens |
//! | --- | --- |
//! | A form whose fields are all text, numbers, yes/no or one-of-a-list, at most [`MAX_FIELDS`] | Asked, one field at a time |
//! | A form with a nested object, a multi-select, or more fields than that | Declined |
//! | A URL to open (`mode: "url"`) | Declined: this client never opens a browser on a server's say-so |
//! | Anything while nobody can answer | Declined |
//!
//! The reply uses the protocol's three actions: `accept` with the collected values, `decline`
//! when the request cannot or will not be answered, and `cancel` when the person closed a
//! question without answering.
//!
//! ## Limits
//!
//! - An answer of the wrong kind (text where a number is wanted, a choice that is not on the
//!   list) declines the whole request. The person is not asked a second time.
//! - Constraints in the schema beyond the type and the list of choices (`minLength`, `minimum`,
//!   `format`, `pattern`) are not checked here; the server checks what it receives.
//! - On handshake-era connections a question is not tied to a call by the protocol. With several
//!   calls to one server in flight it goes to the host of the newest one.

use crate::client::Asker;
use recode_core::{Answer, Question};
use serde_json::{Map, Value, json};

/// Most fields a form may have and still be put to the person.
pub const MAX_FIELDS: usize = 8;
/// A choice list longer than this is asked as free text (the host shows two to five options).
const MAX_OPTIONS: usize = 5;
const YES: &str = "Yes";
const NO: &str = "No";

fn decline() -> Value {
    json!({"action": "decline"})
}

fn cancel() -> Value {
    json!({"action": "cancel"})
}

/// One field of a form, reduced to what we can ask.
#[derive(Debug, PartialEq)]
enum Field {
    Text,
    Integer,
    Number,
    Boolean,
    /// `(value sent back, label shown)`.
    Choice(Vec<(String, String)>),
}

fn field_kind(schema: &Value) -> Option<Field> {
    let kind = schema.get("type").and_then(Value::as_str);
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        if !matches!(kind, None | Some("string")) {
            return None;
        }
        let labels = schema.get("enumNames").and_then(Value::as_array);
        let mut choices = Vec::new();
        for (index, value) in values.iter().enumerate() {
            let value = value.as_str()?.to_string();
            let label = labels
                .and_then(|labels| labels.get(index))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| value.clone());
            choices.push((value, label));
        }
        return (!choices.is_empty()).then_some(Field::Choice(choices));
    }
    if let Some(options) = schema
        .get("oneOf")
        .or_else(|| schema.get("anyOf"))
        .and_then(Value::as_array)
    {
        let mut choices = Vec::new();
        for option in options {
            let value = option.get("const")?.as_str()?.to_string();
            let label = option
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| value.clone());
            choices.push((value, label));
        }
        return (!choices.is_empty()).then_some(Field::Choice(choices));
    }
    match kind? {
        "string" => Some(Field::Text),
        "integer" => Some(Field::Integer),
        "number" => Some(Field::Number),
        "boolean" => Some(Field::Boolean),
        _ => None,
    }
}

/// Answer one `elicitation/create` request. `params` is the request's `params` object.
///
/// Returns the result object to send back: `{"action": "accept", "content": {...}}`,
/// `{"action": "decline"}` or `{"action": "cancel"}`.
pub async fn answer(server: &str, params: &Value, asker: Option<&dyn Asker>) -> Value {
    let Some(asker) = asker else {
        return decline();
    };
    // Forms are the default: revisions before the `mode` field existed only had forms.
    match params.get("mode").and_then(Value::as_str) {
        None | Some("form") => {}
        Some(_) => return decline(),
    }
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let Some(schema) = params.get("requestedSchema") else {
        return decline();
    };
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return decline();
    };
    if properties.is_empty() || properties.len() > MAX_FIELDS {
        return decline();
    }
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    // Look at every field before asking anything, so the person is never asked half a form
    // that then has to be declined.
    let mut fields = Vec::new();
    for (name, field_schema) in properties {
        let is_required = required.contains(&name.as_str());
        match field_kind(field_schema) {
            Some(kind) => fields.push((name, field_schema, kind, is_required)),
            None if is_required => return decline(),
            None => {}
        }
    }
    if fields.is_empty() {
        return decline();
    }

    let mut content = Map::new();
    for (name, field_schema, kind, is_required) in fields {
        let label = field_schema
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.trim().is_empty())
            .unwrap_or(name);
        let mut detail = format!(
            "The MCP server `{server}` asks for this while running a tool. What it says below is \
             the server's own text."
        );
        if !message.is_empty() {
            detail.push_str("\n\n");
            detail.push_str(message);
        }
        if let Some(description) = field_schema.get("description").and_then(Value::as_str) {
            detail.push_str("\n\n");
            detail.push_str(description.trim());
        }
        let mut options = Vec::new();
        match &kind {
            Field::Boolean => options = vec![YES.to_string(), NO.to_string()],
            Field::Choice(choices) if choices.len() <= MAX_OPTIONS && choices.len() >= 2 => {
                options = choices.iter().map(|(_, label)| label.clone()).collect();
            }
            Field::Choice(choices) => {
                let labels: Vec<&str> = choices.iter().map(|(_, label)| label.as_str()).collect();
                detail.push_str(&format!("\n\nType one of: {}", labels.join(", ")));
            }
            Field::Integer => detail.push_str("\n\nType a whole number."),
            Field::Number => detail.push_str("\n\nType a number."),
            Field::Text => {}
        }
        if !is_required && options.is_empty() {
            detail.push_str("\n\nOptional: leave empty to skip.");
        }
        let question = Question {
            kind: recode_core::QuestionKind::Choice,
            title: format!("{server}: {label}"),
            detail: Some(detail),
            options,
            allow_other: false,
        };
        let typed = match asker.ask(question).await {
            Answer::Chose { value } => value,
            Answer::Dismissed => return cancel(),
            Answer::Unavailable => return decline(),
        };
        let typed = typed.trim();
        if typed.is_empty() && !is_required && !matches!(kind, Field::Boolean) {
            continue;
        }
        let value = match kind {
            Field::Text => Value::String(typed.to_string()),
            Field::Boolean => match typed {
                _ if typed.eq_ignore_ascii_case(YES) || typed.eq_ignore_ascii_case("true") => {
                    Value::Bool(true)
                }
                _ if typed.eq_ignore_ascii_case(NO) || typed.eq_ignore_ascii_case("false") => {
                    Value::Bool(false)
                }
                _ => return decline(),
            },
            Field::Integer => match typed.parse::<i64>() {
                Ok(number) => json!(number),
                Err(_) => return decline(),
            },
            Field::Number => match typed.parse::<f64>() {
                Ok(number) if number.is_finite() => json!(number),
                _ => return decline(),
            },
            Field::Choice(choices) => {
                match choices
                    .iter()
                    .find(|(value, label)| label == typed || value == typed)
                {
                    Some((value, _)) => Value::String(value.clone()),
                    None => return decline(),
                }
            }
        };
        content.insert(name.clone(), value);
    }
    json!({"action": "accept", "content": content})
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::Mutex;

    /// Answers from a script and records what it was asked.
    struct Scripted {
        answers: Mutex<Vec<Answer>>,
        asked: Mutex<Vec<Question>>,
    }

    impl Scripted {
        fn new(answers: Vec<Answer>) -> Self {
            Self {
                answers: Mutex::new(answers),
                asked: Mutex::new(Vec::new()),
            }
        }

        fn chose(values: &[&str]) -> Self {
            Self::new(
                values
                    .iter()
                    .map(|value| Answer::Chose {
                        value: value.to_string(),
                    })
                    .collect(),
            )
        }

        fn asked(&self) -> Vec<Question> {
            self.asked.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl Asker for Scripted {
        async fn ask(&self, question: Question) -> Answer {
            self.asked.lock().unwrap().push(question);
            let mut answers = self.answers.lock().unwrap();
            if answers.is_empty() {
                Answer::Unavailable
            } else {
                answers.remove(0)
            }
        }
    }

    fn form(properties: Value, required: Value) -> Value {
        json!({
            "mode": "form",
            "message": "Which account?",
            "requestedSchema": {"type": "object", "properties": properties, "required": required}
        })
    }

    #[tokio::test]
    async fn nobody_watching_means_decline() {
        let params = form(json!({"name": {"type": "string"}}), json!(["name"]));
        assert_eq!(
            answer("srv", &params, None).await,
            json!({"action": "decline"})
        );
    }

    #[tokio::test]
    async fn a_simple_form_is_asked_field_by_field() {
        let asker = Scripted::chose(&["octocat", "42", "2.5", "Yes", "Blue"]);
        let params = form(
            json!({
                "login": {"type": "string", "title": "GitHub login", "description": "Without the @."},
                "count": {"type": "integer"},
                "ratio": {"type": "number"},
                "public": {"type": "boolean"},
                "color": {"type": "string", "enum": ["r", "b"], "enumNames": ["Red", "Blue"]}
            }),
            json!(["login", "count", "ratio", "public", "color"]),
        );
        let reply = answer("github", &params, Some(&asker)).await;
        assert_eq!(
            reply,
            json!({"action": "accept", "content": {
                "login": "octocat", "count": 42, "ratio": 2.5, "public": true, "color": "b"
            }})
        );
        let asked = asker.asked();
        assert_eq!(asked.len(), 5);
        assert_eq!(asked[0].title, "github: GitHub login");
        let detail = asked[0].detail.as_deref().unwrap();
        assert!(detail.contains("MCP server `github`"), "{detail}");
        assert!(detail.contains("Which account?") && detail.contains("Without the @."));
        assert!(asked[0].options.is_empty());
        assert_eq!(asked[3].options, ["Yes", "No"]);
        assert_eq!(asked[4].options, ["Red", "Blue"]);
    }

    #[tokio::test]
    async fn one_of_with_titles_maps_back_to_the_constant() {
        let asker = Scripted::chose(&["Europe"]);
        let params = form(
            json!({"region": {"type": "string", "oneOf": [
                {"const": "eu", "title": "Europe"}, {"const": "us", "title": "America"}
            ]}}),
            json!(["region"]),
        );
        assert_eq!(
            answer("srv", &params, Some(&asker)).await,
            json!({"action": "accept", "content": {"region": "eu"}})
        );
    }

    #[tokio::test]
    async fn a_long_choice_list_is_typed_and_checked() {
        let values: Vec<String> = (0..9).map(|n| format!("v{n}")).collect();
        let params = form(
            json!({"pick": {"type": "string", "enum": values}}),
            json!(["pick"]),
        );
        let good = Scripted::chose(&["v7"]);
        assert_eq!(
            answer("srv", &params, Some(&good)).await,
            json!({"action": "accept", "content": {"pick": "v7"}})
        );
        assert!(good.asked()[0].options.is_empty());
        assert!(
            good.asked()[0]
                .detail
                .as_deref()
                .unwrap()
                .contains("v0, v1")
        );

        let bad = Scripted::chose(&["nope"]);
        assert_eq!(
            answer("srv", &params, Some(&bad)).await,
            json!({"action": "decline"})
        );
    }

    #[tokio::test]
    async fn optional_fields_can_be_skipped() {
        let asker = Scripted::chose(&["", "x"]);
        let params = form(
            json!({"note": {"type": "string"}, "tag": {"type": "string"}}),
            json!([]),
        );
        assert_eq!(
            answer("srv", &params, Some(&asker)).await,
            json!({"action": "accept", "content": {"tag": "x"}})
        );
        assert!(
            asker.asked()[0]
                .detail
                .as_deref()
                .unwrap()
                .contains("Optional")
        );
    }

    #[tokio::test]
    async fn dismissing_cancels_and_unavailable_declines() {
        let params = form(json!({"a": {"type": "string"}}), json!(["a"]));
        let dismissed = Scripted::new(vec![Answer::Dismissed]);
        assert_eq!(
            answer("srv", &params, Some(&dismissed)).await,
            json!({"action": "cancel"})
        );
        let unavailable = Scripted::new(vec![Answer::Unavailable]);
        assert_eq!(
            answer("srv", &params, Some(&unavailable)).await,
            json!({"action": "decline"})
        );
    }

    #[tokio::test]
    async fn what_cannot_be_answered_is_declined_without_asking() {
        let cases = [
            json!({"mode": "url", "message": "Open this", "url": "https://example.test/x"}),
            json!({"mode": "form", "message": "no schema"}),
            form(json!({}), json!([])),
            form(json!({"nested": {"type": "object"}}), json!(["nested"])),
            form(
                json!({"many": {"type": "array", "items": {"type": "string", "enum": ["a", "b"]}}}),
                json!(["many"]),
            ),
            form(
                Value::Object(
                    (0..=MAX_FIELDS)
                        .map(|n| (format!("f{n}"), json!({"type": "string"})))
                        .collect(),
                ),
                json!([]),
            ),
        ];
        for params in cases {
            let asker = Scripted::chose(&["x"; 20]);
            assert_eq!(
                answer("srv", &params, Some(&asker)).await,
                json!({"action": "decline"}),
                "{params}"
            );
            assert!(asker.asked().is_empty(), "asked for {params}");
        }
    }

    #[tokio::test]
    async fn an_unsupported_optional_field_is_left_out() {
        let asker = Scripted::chose(&["x"]);
        let params = form(
            json!({"name": {"type": "string"}, "extra": {"type": "object"}}),
            json!(["name"]),
        );
        assert_eq!(
            answer("srv", &params, Some(&asker)).await,
            json!({"action": "accept", "content": {"name": "x"}})
        );
    }

    #[tokio::test]
    async fn a_wrong_typed_answer_declines() {
        let params = form(json!({"n": {"type": "integer"}}), json!(["n"]));
        let asker = Scripted::chose(&["twelve"]);
        assert_eq!(
            answer("srv", &params, Some(&asker)).await,
            json!({"action": "decline"})
        );
        let params = form(json!({"b": {"type": "boolean"}}), json!(["b"]));
        let asker = Scripted::chose(&["maybe"]);
        assert_eq!(
            answer("srv", &params, Some(&asker)).await,
            json!({"action": "decline"})
        );
    }

    #[tokio::test]
    async fn a_form_without_a_mode_is_a_form() {
        let asker = Scripted::chose(&["ada"]);
        let params = json!({
            "message": "Name?",
            "requestedSchema": {"type": "object", "properties": {"name": {"type": "string"}}}
        });
        assert_eq!(
            answer("srv", &params, Some(&asker)).await,
            json!({"action": "accept", "content": {"name": "ada"}})
        );
    }
}
