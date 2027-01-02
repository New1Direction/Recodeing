//! The persistent mode in a chat of the dashboard: for which models it can be chosen, how the agent starts with it, and
//! what becomes of it when the chat gets another model.

use super::*;
use crate::providers_api::set_orchestrator_models;
use crate::session::choices;
use crate::store_api::switch_model;
use axum::body::{Bytes, to_bytes};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use std::future::Future;
use std::path::PathBuf;

const ASTRA: (&str, &str) = ("openai", "gpt-6.3-astra");

/// A dashboard with a key for OpenAI and someone signed in with ChatGPT, and a chat with the model.
async fn chat_with(at: (&str, &str)) -> (Dashboard, Arc<Chat>) {
    chat_beside(|| None, at).await
}

/// The same on a computer where `codex` finds the Codex program.
async fn chat_beside(
    codex: fn() -> Option<PathBuf>,
    (provider, model): (&str, &str),
) -> (Dashboard, Arc<Chat>) {
    let mut dash = dashboard();
    let mut state = Arc::try_unwrap(dash.state).unwrap_or_else(|_| panic!("unique"));
    state.codex = codex;
    let dirs = crate::tests::temp_dirs(&dash._dir.path().join("home"));
    recode_ext::secrets::set(&dirs, "OPENAI_API_KEY", Some("test-key")).unwrap();
    crate::tests::sign_in_to_chatgpt(&dirs);
    state.dirs_override = Some(dirs);
    dash.state = Arc::new(state);
    let first = dash.chats.current();
    {
        let mut guard = first.inner.lock().await;
        guard.provider = Some(provider.into());
        guard.model = Some(model.into());
    }
    let chat = dash.open(&first, None).await;
    (dash, chat)
}

fn headers_for(chat: &Chat) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("host", "127.0.0.1:1234".parse().unwrap());
    headers.insert("origin", "http://127.0.0.1:1234".parse().unwrap());
    headers.insert("authorization", "Bearer secret".parse().unwrap());
    headers.insert(CHAT_HEADER, chat.id.parse().unwrap());
    headers
}

async fn read(answer: Response) -> (StatusCode, Value) {
    let code = answer.status();
    let body = to_bytes(answer.into_body(), usize::MAX).await.unwrap();
    (code, serde_json::from_slice(&body).unwrap())
}

async fn now(dash: &Dashboard, chat: &Chat) -> Value {
    let state = State(dash.state.clone());
    let (_, now) = read(choices::current(state, headers_for(chat)).await).await;
    now
}

async fn choose(dash: &Dashboard, chat: &Chat, what: Value) -> Response {
    let body = Bytes::from(what.to_string());
    choices::switch(State(dash.state.clone()), headers_for(chat), body).await
}

/// The answer to `request`, which is carried out, and the command line of the agent that starts after it. The agent
/// writes that down itself.
async fn done(dash: &Dashboard, request: impl Future<Output = Response>) -> (Value, String) {
    let before = dash.starts().len();
    let (code, answer) = read(request.await).await;
    assert_eq!(code, StatusCode::OK, "{answer}");
    until("another agent started", async || {
        dash.starts().len() > before
    })
    .await;
    (answer, dash.starts().pop().unwrap())
}

#[tokio::test]
async fn the_persistent_mode_is_offered_only_for_a_model_that_has_it_where_it_is_set_up() {
    for (at, is_offered) in [
        (ASTRA, true),
        (("openai", "gpt-6-sol"), false),
        (("openrouter", "openai/gpt-6.3-astra"), false),
        (("chatgpt", "gpt-6.3-astra"), false),
        (("anthropic", "claude-sonnet-5-5"), false),
    ] {
        let (dash, chat) = chat_with(at).await;
        assert_eq!(now(&dash, &chat).await["persistent"], is_offered, "{at:?}");
    }
    // With a plan it goes through the Codex program.
    let codex = || Some(PathBuf::from("/somewhere/codex"));
    for (model, is_offered) in [("gpt-6.3-astra", true), ("gpt-6-sol", false)] {
        let (dash, chat) = chat_beside(codex, ("chatgpt", model)).await;
        assert_eq!(now(&dash, &chat).await["persistent"], is_offered, "{model}");
    }
}

#[tokio::test]
async fn an_agent_in_the_persistent_mode_starts_with_room_for_a_long_run() {
    let (dash, chat) = chat_with(ASTRA).await;
    let chosen = json!({"orchestrator": "deep", "effort": "persistent"});
    let (answer, start) = done(&dash, choose(&dash, &chat, chosen)).await;
    assert_eq!(answer["effort"], "persistent");
    assert_eq!(answer["persistent"], true);
    assert!(start.contains("--effort=persistent"), "{start}");
    assert!(start.contains("--max-requests 10000"), "{start}");

    // Every other effort keeps the limit of the mode.
    let (_, start) = done(&dash, choose(&dash, &chat, json!({"effort": "max"}))).await;
    assert!(start.contains("--max-requests 120"), "{start}");
}

#[tokio::test]
async fn a_model_without_the_persistent_mode_refuses_it_and_the_agent_goes_on() {
    let (dash, chat) = chat_with(("openai", "gpt-6-sol")).await;
    let before = chat.inner.lock().await.generation;
    let chosen = json!({"orchestrator": "deep", "effort": "persistent"});
    let (code, answer) = read(choose(&dash, &chat, chosen).await).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{answer}");
    let why = "gpt-6-sol has no persistent mode here. GPT-6.3 Astra has it with an OpenAI API key, or with a ChatGPT plan when the Codex program is installed.";
    assert_eq!(answer["message"], why);
    let now = now(&dash, &chat).await;
    assert_eq!(now["orchestrator"], "smart");
    assert_eq!(now["effort"], "default");
    assert_eq!(chat.inner.lock().await.generation, before, "not restarted");
}

#[tokio::test]
async fn a_switch_to_a_model_without_the_mode_goes_back_to_the_usual_effort_and_says_so() {
    let body = Bytes::from(json!({"provider": "openai", "model": "gpt-6-sol"}).to_string());
    for both_models in [false, true] {
        let (dash, chat) = chat_with(ASTRA).await;
        done(&dash, choose(&dash, &chat, json!({"effort": "persistent"}))).await;
        let (state, headers) = (State(dash.state.clone()), headers_for(&chat));
        let (answer, start) = if both_models {
            let switched = set_orchestrator_models(state, headers, body.clone());
            done(&dash, switched).await
        } else {
            done(&dash, switch_model(state, headers, body.clone())).await
        };
        let words = "gpt-6-sol has no persistent mode here, so the effort is back on Auto.";
        assert_eq!(answer["effort_changed"], words);
        assert!(start.contains("--model gpt-6-sol"), "{start}");
        assert!(!start.contains("--effort"), "{start}");
        assert_eq!(now(&dash, &chat).await["effort"], "default");
    }
}

#[tokio::test]
async fn a_switch_keeps_an_effort_that_the_new_model_takes() {
    for (effort, model) in [("persistent", ASTRA.1), ("high", "gpt-6-sol")] {
        let (dash, chat) = chat_with(ASTRA).await;
        done(&dash, choose(&dash, &chat, json!({"effort": effort}))).await;
        let body = json!({"provider": "openai", "model": model}).to_string();
        let state = State(dash.state.clone());
        let switched = switch_model(state, headers_for(&chat), body.into());
        let (answer, start) = done(&dash, switched).await;
        assert_eq!(answer["effort_changed"], Value::Null);
        assert!(start.contains(&format!("--effort={effort}")), "{start}");
    }
}

/// It would be a pity after twenty hours: an agent that says much in a short time is no broken one.
#[tokio::test]
async fn an_agent_that_says_very_much_is_heard_to_the_end() {
    const LINES: usize = crate::session::bus::MAX_EVENTS + 500;
    let dash = dashboard();
    let agent = format!(
        r#"#!/bin/sh
echo '{{"type":"system","subtype":"init","protocol":"recode-line@v1","session_id":"one"}}'
yes '{{"type":"stream_event","session_id":"one","event":{{}}}}' | head -n {LINES}
echo '{{"type":"system","subtype":"idle","session_id":"one"}}'
cat > /dev/null
"#
    );
    std::fs::write(&dash.agent, agent).unwrap();
    let chat = dash.chats.current();
    let headers = headers_for(&chat);
    let opened = dash.chats.open_for(&dash.state, &headers, None);
    let chat = opened.await.unwrap_or_else(|_| panic!("not opened"));
    until("all of it was heard", async || {
        let guard = chat.inner.lock().await;
        assert!(!guard.child_ended, "ended after {} lines", guard.heard);
        guard.heard == LINES + 2
    })
    .await;
}
