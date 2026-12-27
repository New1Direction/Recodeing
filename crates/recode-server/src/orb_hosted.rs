//! A remote agent on a hosted fleet, a service that takes a task at `POST /v1/orbs`.
//!
//! # Limits
//!
//! - The fleet does not say when an agent ends, and nothing comes back from it by itself.
//! - An answer that was cut off, or an error of the server, leaves open whether the fleet has the task. It
//!   is not sent again then.

use super::super::orb_bundle::{WorkspaceBundle, sendable};
use super::super::orb_store::{RUNNING, UNKNOWN};
use super::{Driver, Ended};
use crate::base64_text;
use reqwest::redirect::Policy;
use reqwest::{Client, StatusCode};
use serde_json::json;
use std::error::Error;
use std::time::Duration;

/// The most of a packed project that goes to a hosted fleet, in a request.
const MOST: u64 = 512 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(20);
/// The most of an answer that is kept.
const MOST_OF_ANSWER: usize = 64 * 1024;
const MOST_REDIRECTS: usize = 5;

/// What became of a task that was sent.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Taken(String),
    /// The fleet does not have it.
    Refused(String),
    /// The fleet may have it.
    Open(String),
}

impl Driver {
    pub(super) async fn on_a_fleet(&self, packed: &WorkspaceBundle) -> Ended {
        let endpoint = match self.config.hosted_endpoint.as_str() {
            "" => std::env::var("RECODE_FLEET_URL").unwrap_or_default(),
            endpoint => endpoint.to_owned(),
        };
        let url = format!("{}/v1/orbs", endpoint.trim_end_matches('/'));
        let project = match sendable(packed, Some(MOST)) {
            Ok(bytes) => base64_text::encode(&bytes),
            Err(why) => return Ended::NotStarted(why),
        };
        let task = json!({
            "orb_id": self.orb.id,
            "repo": self.orb.repo,
            "branch": self.orb.branch,
            "prompt": self.orb.prompt,
            "spend_cap_micro_usd": self.orb.cap_micro_usd(),
            "git_bundle_base64": project,
        });
        self.log(&format!(
            "Submitting thread + Git bundle to Hosted Fleet `{url}`..."
        ));
        if let Err(ended) = self.begins() {
            return ended;
        }
        match hand_over(&url, &self.secrets.hosted_api_token, task.to_string()).await {
            Answer::Taken(said) => {
                self.log_output(said.as_bytes());
                self.log("The fleet took the task. It does not tell Recodeing when it ends.");
                Ended::In(RUNNING)
            }
            Answer::Refused(why) => Ended::NotStarted(format!("Nothing was started: {why}")),
            Answer::Open(why) => {
                self.log_output(why.as_bytes());
                self.log("The fleet may have taken the task.");
                Ended::In(UNKNOWN)
            }
        }
    }
}

/// Sends `task` once.
async fn hand_over(url: &str, token: &str, task: String) -> Answer {
    // Only these two keep the task. After the others the next address would get an empty question, and its
    // answer would say nothing about the task.
    let follow = Policy::custom(|attempt| {
        let keeps_it = [307, 308].contains(&attempt.status().as_u16());
        if keeps_it && attempt.previous().len() <= MOST_REDIRECTS {
            attempt.follow()
        } else {
            attempt.stop()
        }
    });
    let client = match Client::builder()
        .redirect(follow)
        .timeout(TIME_LIMIT)
        .build()
    {
        Ok(client) => client,
        Err(error) => return Answer::Refused(reason(&error)),
    };
    let request = client
        .post(url)
        .header("content-type", "application/json")
        .body(task);
    let request = match token {
        "" => request,
        token => request.bearer_auth(token),
    };
    let mut response = match request.send().await {
        Ok(response) => response,
        Err(error) if error.is_connect() || error.is_builder() => {
            return Answer::Refused(reason(&error));
        }
        Err(error) => return Answer::Open(format!("There was no answer: {}", reason(&error))),
    };
    let status = response.status();
    let mut said = Vec::new();
    while said.len() < MOST_OF_ANSWER {
        match response.chunk().await {
            Ok(Some(more)) => said.extend_from_slice(&more),
            // The status is what counts, and it is known.
            Ok(None) | Err(_) => break,
        }
    }
    said.truncate(MOST_OF_ANSWER);
    let said = String::from_utf8_lossy(&said).into_owned();
    match status {
        _ if status.is_success() => Answer::Taken(said),
        _ if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT => {
            Answer::Open(format!("The fleet answered {status}. {said}"))
        }
        _ => Answer::Refused(format!("the fleet answered {status}. {said}")),
    }
}

/// An error with what caused it, which is where the reason is.
fn reason(error: &reqwest::Error) -> String {
    let mut said = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        said = format!("{said}: {error}");
        cause = error.source();
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::extract::DefaultBodyLimit;
    use axum::response::Redirect;
    use axum::routing::{get, post};

    async fn fleet() -> String {
        let size = |body: String| async move { format!("took {}", body.len()) };
        let moved = |to: &'static str| move || async move { Redirect::temporary(to) };
        let gone = || async { (StatusCode::FOUND, [("location", "/any")]) };
        let answers = |status: StatusCode| move || async move { (status, "why") };
        let app = Router::new()
            .route("/take", post(size))
            .route("/any", get(|| async { "a page" }))
            .route("/moved", post(moved("/take")))
            .route("/found", post(gone))
            .route("/401", post(answers(StatusCode::UNAUTHORIZED)))
            .route("/502", post(answers(StatusCode::BAD_GATEWAY)))
            .route("/504", post(answers(StatusCode::GATEWAY_TIMEOUT)))
            .layer(DefaultBodyLimit::disable());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        format!("http://{address}")
    }

    /// A gateway that gave up waiting says nothing of what the fleet behind it did.
    #[tokio::test]
    async fn only_an_answer_that_refuses_means_that_nothing_runs() {
        let fleet = fleet().await;
        let ask = async |path: &str| {
            let url = format!("{fleet}{path}");
            hand_over(&url, "t", "task".into()).await
        };
        assert!(matches!(ask("/401").await, Answer::Refused(_)));
        assert!(matches!(ask("/502").await, Answer::Open(_)));
        assert!(matches!(ask("/504").await, Answer::Open(_)));
        let moved = ask("/found").await;
        assert!(matches!(moved, Answer::Refused(_)), "{moved:?}");
        let nobody = hand_over("http://127.0.0.1:1/v1/orbs", "", "task".into()).await;
        assert!(matches!(nobody, Answer::Refused(_)), "{nobody:?}");
    }

    /// As an argument of a program it could have 128 KB on Linux.
    #[tokio::test]
    async fn the_largest_project_that_is_allowed_gets_there() {
        let fleet = fleet().await;
        let task = "x".repeat(MOST as usize * 4 / 3 + 9000);
        let expected = Answer::Taken(format!("took {}", task.len()));
        for path in ["/take", "/moved"] {
            let answer = hand_over(&format!("{fleet}{path}"), "t", task.clone()).await;
            assert_eq!(answer, expected, "{path}");
        }
    }
}
