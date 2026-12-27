//! What a request is told when one of Recodeing's own state files could not be read or changed, and
//! what a background job logs about it.

use crate::{Shared, json_response};
use axum::http::StatusCode;
use axum::response::Response;
use recode_core::Coded;
use recode_ext::settings::SettingsError;
use recode_ext::state_file::StateFileError;
use serde_json::{Value, json};
use std::fmt;
use std::sync::{Mutex, PoisonError};

/// What a person is told about a choice that holds now and could not be saved.
pub(crate) fn not_kept(error: &SettingsError) -> String {
    format!("This choice is forgotten when Recodeing ends, because it could not be saved: {error}")
}

/// Why a request was not carried out.
#[derive(Debug)]
pub(crate) enum Refusal {
    /// The state file could not be read or changed. It is as it was.
    File(StateFileError),
    /// There is no data folder to keep the state file in.
    NoFolder,
    /// Something else, as it is answered.
    Other(StatusCode, Value),
}

impl Refusal {
    /// An answer that has only an `error`.
    pub(crate) fn new(status: StatusCode, error: &str) -> Self {
        Self::Other(status, json!({ "error": error }))
    }

    pub(crate) fn answer(self, state: &Shared) -> Response {
        self.answer_with(state, json!({}))
    }

    /// The answer to somebody who may not be the person: it does not say where the file is.
    pub(crate) fn answer_visitor(self, state: &Shared) -> Response {
        let Self::File(error) = &self else {
            return self.answer(state);
        };
        let message = "Something Recodeing keeps on this computer cannot be read or saved now.";
        let body = json!({ "error": error.code(), "message": message });
        json_response(state, StatusCode::INTERNAL_SERVER_ERROR, body)
    }

    /// The answer, with the fields of `more` added: what was done all the same.
    pub(crate) fn answer_with(self, state: &Shared, more: Value) -> Response {
        let (status, body) = self.into_answer(more);
        json_response(state, status, body)
    }

    /// As [`answer_with`](Self::answer_with), before it is sent.
    pub(crate) fn into_answer(self, more: Value) -> (StatusCode, Value) {
        let message = self.to_string();
        let failed = StatusCode::INTERNAL_SERVER_ERROR;
        let (status, mut body) = match self {
            Self::File(error) => (failed, error_view(&error)),
            Self::NoFolder => (failed, json!({ "error": "no_dirs", "message": message })),
            Self::Other(status, body) => (status, body),
        };
        if let (Value::Object(body), Value::Object(more)) = (&mut body, more) {
            body.extend(more);
        }
        (status, body)
    }
}

/// What is wrong with a state file, for an answer that has the rest all the same.
pub(crate) fn error_view(error: &StateFileError) -> Value {
    json!({ "error": error.code(), "message": error.to_string() })
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(error) => error.fmt(f),
            Self::NoFolder => f.write_str("Recodeing's data folder is not available."),
            Self::Other(_, body) => {
                let text = body.get("message").or_else(|| body.get("error"));
                f.write_str(text.and_then(Value::as_str).unwrap_or_default())
            }
        }
    }
}

impl From<StateFileError> for Refusal {
    fn from(error: StateFileError) -> Self {
        Self::File(error)
    }
}

impl From<String> for Refusal {
    fn from(error: String) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, &error)
    }
}

pub(crate) fn respond(state: &Shared, result: Result<Value, Refusal>) -> Response {
    match result {
        Ok(body) => json_response(state, StatusCode::OK, body),
        Err(refusal) => refusal.answer(state),
    }
}

/// What stops a background job now. It is logged when it begins or changes, not at every tick.
#[derive(Default)]
pub(crate) struct Trouble(Mutex<Option<String>>);

impl Trouble {
    pub(crate) fn note<E: fmt::Display>(&self, job: &str, result: &Result<(), E>) {
        let now = result.as_ref().err().map(ToString::to_string);
        if let Some(error) = self.begins(now) {
            tracing::warn!(job, %error, "a background job could not do its work");
        }
    }

    /// Remembers what is wrong now. Returns it when it was not already wrong before.
    fn begins(&self, now: Option<String>) -> Option<String> {
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let is_new = *last != now;
        last.clone_from(&now);
        now.filter(|_| is_new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trouble_is_told_once_until_it_changes_or_ends() {
        let trouble = Trouble::default();
        let told = ["damaged", "damaged", "", "damaged", "busy"].map(|now| {
            let now = Some(now.to_owned()).filter(|now| !now.is_empty());
            trouble.begins(now).is_some()
        });
        assert_eq!(told, [true, false, false, true, true]);
    }
}
