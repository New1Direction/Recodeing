//! "Continue with ChatGPT" against the local fake of OpenAI's sign-in and API hosts
//! (`recode_llm::chatgpt::testkit`). Nothing here leaves 127.0.0.1.

use recode_core::{CancellationToken, Channel, Coded, LlmError, Message, ModelRequest, Provider};
use recode_llm::chatgpt::testkit::{FakeOpenAi, completed_stream, follow_authorize, sse};
use recode_llm::chatgpt::{
    CallbackParams, ChatGptAuth, ChatGptError, ChatGptProvider, Revocation, SCOPES,
};
use recode_llm::{HttpOptions, drain};
use serde_json::json;
use std::time::Duration;
use tempfile::TempDir;

const REDIRECT: &str = "http://127.0.0.1:1455/auth/callback";

pub(crate) fn auth_at(fake: &FakeOpenAi, dir: &TempDir) -> ChatGptAuth {
    ChatGptAuth::new(
        fake.endpoints(),
        dir.path().join("data").join("chatgpt-auth.json"),
        &HttpOptions::default(),
    )
    .unwrap()
}

/// What the browser would bring back to the loopback listener.
fn callback(location: &str) -> CallbackParams {
    assert!(location.starts_with(REDIRECT), "{location}");
    let url = url::Url::parse(location).unwrap();
    let get = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    CallbackParams {
        state: get("state"),
        code: get("code"),
        error: get("error"),
        client_id: get("client_id"),
    }
}

pub(crate) async fn sign_in(fake: &FakeOpenAi, auth: &ChatGptAuth) -> Result<(), ChatGptError> {
    let (attempt, url) = auth.begin_sign_in(REDIRECT).await?;
    let location = follow_authorize(&url).await;
    auth.complete_sign_in(&attempt, &callback(&location))
        .await
        .map(|_| ())
        .inspect(|()| assert!(fake.with(|s| s.access_token.is_some())))
}

fn request(model: &str) -> ModelRequest {
    ModelRequest::simple(model, Channel::Main, "be brief", vec![Message::user("hi")])
}

#[tokio::test]
async fn sign_in_registers_once_and_stores_owner_only_tokens() {
    let fake = FakeOpenAi::start().await;
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    assert_eq!(auth.account(), Err(ChatGptError::NotSignedIn));

    sign_in(&fake, &auth).await.unwrap();

    // The first authorize request is the documented first registration.
    let first = fake.with(|s| s.authorize_requests[0].clone());
    assert_eq!(first["client_id"], "dynamic_agent_client");
    assert_eq!(first["agent_name_hint"], "Recodeing");
    assert!(first["ext_agent_host_id"].starts_with("urn:uuid:"));
    assert_eq!(first["scope"], SCOPES);
    assert_eq!(first["resource"], "https://api.openai.com/v1");
    assert_eq!(first["code_challenge_method"], "S256");
    // The exchange used the issued client id, the same redirect and no client secret.
    let exchange = fake.with(|s| s.code_exchanges[0].clone());
    assert_eq!(exchange["client_id"], "oaiapp_fake_client");
    assert_eq!(exchange["redirect_uri"], REDIRECT);
    assert_eq!(exchange["resource"], "https://api.openai.com/v1");
    assert!(!exchange.contains_key("client_secret"));

    assert_eq!(
        auth.account().unwrap().as_deref(),
        Some("person@example.com")
    );
    let record = auth.store().load().unwrap();
    assert_eq!(record.client_id.as_deref(), Some("oaiapp_fake_client"));
    assert_eq!(
        record.host_id.as_deref(),
        Some(first["ext_agent_host_id"].as_str())
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(auth.store().path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    // Nothing that can be printed shows a token.
    let printed = format!("{record:?} {auth:?}");
    assert!(!printed.contains("SECRET"), "{printed}");

    // A second sign-in reuses the host id and the issued client id, with no name hint.
    sign_in(&fake, &auth).await.unwrap();
    let second = fake.with(|s| s.authorize_requests[1].clone());
    assert_eq!(second["client_id"], "oaiapp_fake_client");
    assert!(!second.contains_key("agent_name_hint"));
    assert_eq!(second["ext_agent_host_id"], first["ext_agent_host_id"]);
}

#[tokio::test]
async fn a_redirect_with_the_wrong_state_sends_nothing_and_stores_nothing() {
    let fake = FakeOpenAi::start().await;
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    let (attempt, url) = auth.begin_sign_in(REDIRECT).await.unwrap();
    let mut params = callback(&follow_authorize(&url).await);
    params.state = Some("forged".into());
    assert_eq!(
        auth.complete_sign_in(&attempt, &params).await.err(),
        Some(ChatGptError::StateMismatch)
    );
    assert!(fake.with(|s| s.code_exchanges.is_empty()));
    assert_eq!(auth.account(), Err(ChatGptError::NotSignedIn));
}

#[tokio::test]
async fn access_denied_stops_without_exchanging_a_code() {
    let fake = FakeOpenAi::start().await;
    fake.with(|s| s.deny = true);
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    let error = sign_in(&fake, &auth).await.unwrap_err();
    assert_eq!(
        error,
        ChatGptError::Declined {
            code: "access_denied".into()
        }
    );
    assert_eq!(error.code(), "chatgpt_declined");
    assert!(fake.with(|s| s.code_exchanges.is_empty()));
}

#[tokio::test]
async fn a_sign_in_without_the_plan_scope_is_not_usable() {
    let fake = FakeOpenAi::start().await;
    fake.with(|s| s.granted_scope = "openid profile email offline_access".into());
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    assert_eq!(sign_in(&fake, &auth).await, Err(ChatGptError::ScopeMissing));
    let record = auth.store().load().unwrap();
    assert!(record.tokens.is_none());
    // The registration is kept for the next try.
    assert_eq!(record.client_id.as_deref(), Some("oaiapp_fake_client"));
    assert!(matches!(
        auth.access_token().await,
        Err(ChatGptError::NotSignedIn)
    ));
}

#[tokio::test]
async fn an_id_token_with_a_bad_signature_or_nonce_is_rejected() {
    for break_signature in [true, false] {
        let fake = FakeOpenAi::start().await;
        fake.with(|s| {
            s.bad_signature = break_signature;
            if !break_signature {
                s.nonce_override = Some("someone-elses-nonce".into());
            }
        });
        let dir = TempDir::new().unwrap();
        let auth = auth_at(&fake, &dir);
        let error = sign_in(&fake, &auth).await.unwrap_err();
        assert_eq!(error.code(), "chatgpt_id_token_rejected", "{error}");
        assert!(auth.store().load().unwrap().tokens.is_none());
    }
}

#[tokio::test]
async fn a_first_registration_without_an_issued_client_id_is_incomplete() {
    let fake = FakeOpenAi::start().await;
    fake.with(|s| s.omit_client_id = true);
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    assert!(matches!(
        sign_in(&fake, &auth).await,
        Err(ChatGptError::Protocol(_))
    ));
    assert!(fake.with(|s| s.code_exchanges.is_empty()));
}

#[tokio::test]
async fn a_different_account_does_not_replace_the_connected_one() {
    let fake = FakeOpenAi::start().await;
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    sign_in(&fake, &auth).await.unwrap();
    let before = auth.store().load().unwrap();
    fake.with(|s| s.subject = "someone-else".into());
    assert_eq!(
        sign_in(&fake, &auth).await,
        Err(ChatGptError::AccountMismatch)
    );
    assert_eq!(auth.store().load().unwrap(), before);
}

#[tokio::test]
async fn refresh_rotates_the_token_and_only_one_refresh_runs() {
    let fake = FakeOpenAi::start().await;
    // A token that is already inside its last five minutes.
    fake.with(|s| s.expires_in = 60);
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    sign_in(&fake, &auth).await.unwrap();
    let old = auth.store().load().unwrap().tokens.unwrap();
    fake.with(|s| {
        s.expires_in = 3600;
        s.refresh_delay = Duration::from_millis(150);
    });

    // Eight tasks on one handle and four on a second handle to the same file, as a second
    // process would have. The second handle shares no in-memory queue with the first.
    let other = auth_at(&fake, &dir);
    let mut tasks = Vec::new();
    for index in 0..12 {
        let handle = if index < 8 {
            auth.clone()
        } else {
            other.clone()
        };
        tasks.push(tokio::spawn(async move { handle.access_token().await }));
    }
    let mut tokens = Vec::new();
    for task in tasks {
        tokens.push(task.await.unwrap().unwrap().expose().to_string());
    }

    let refreshes = fake.with(|s| s.refresh_requests.clone());
    assert_eq!(
        refreshes.len(),
        1,
        "the refresh token was rotated more than once"
    );
    assert_eq!(refreshes[0]["grant_type"], "refresh_token");
    assert_eq!(refreshes[0]["client_id"], "oaiapp_fake_client");
    assert_eq!(refreshes[0]["refresh_token"], old.refresh_token);
    assert_eq!(refreshes[0]["resource"], "https://api.openai.com/v1");
    assert!(!refreshes[0].contains_key("scope"));

    let new = auth.store().load().unwrap().tokens.unwrap();
    assert_ne!(new.refresh_token, old.refresh_token);
    assert_ne!(new.access_token, old.access_token);
    assert_eq!(new.subject, old.subject);
    assert!(tokens.iter().all(|token| *token == new.access_token));
    // A fresh token is handed out without another request.
    auth.access_token().await.unwrap();
    assert_eq!(fake.with(|s| s.refresh_requests.len()), 1);
}

#[tokio::test]
async fn no_refresh_is_tried_before_the_earliest_refresh_time() {
    let fake = FakeOpenAi::start().await;
    fake.with(|s| {
        s.expires_in = 200;
        s.earliest_refresh_at = Some(4_000_000_000);
    });
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    sign_in(&fake, &auth).await.unwrap();
    auth.access_token().await.unwrap();
    assert!(fake.with(|s| s.refresh_requests.is_empty()));
}

#[tokio::test]
async fn invalid_grant_on_refresh_removes_the_tokens_and_asks_for_a_new_sign_in() {
    let fake = FakeOpenAi::start().await;
    fake.with(|s| s.expires_in = 60);
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    sign_in(&fake, &auth).await.unwrap();
    fake.with(|s| s.refresh_error = Some((400, "invalid_grant".into())));

    let error = auth.access_token().await.unwrap_err();
    assert_eq!(
        error,
        ChatGptError::SignInEnded {
            code: "invalid_grant".into()
        }
    );
    let record = auth.store().load().unwrap();
    assert!(record.tokens.is_none());
    assert_eq!(record.client_id.as_deref(), Some("oaiapp_fake_client"));
    assert!(record.host_id.is_some());
    assert_eq!(
        auth.access_token().await.unwrap_err(),
        ChatGptError::NotSignedIn
    );
    // As a model-request error it names the connection and what to do, and no API key.
    let llm = error.into_llm_error();
    assert_eq!(llm.code(), "no_credentials");
}

#[tokio::test]
async fn a_temporary_refresh_failure_keeps_the_tokens() {
    let fake = FakeOpenAi::start().await;
    fake.with(|s| s.expires_in = 60);
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    sign_in(&fake, &auth).await.unwrap();
    let before = auth.store().load().unwrap();
    fake.with(|s| s.refresh_error = Some((503, "temporarily_unavailable".into())));

    // The stored token still has a minute left, so it is used.
    let token = auth.access_token().await.unwrap();
    assert_eq!(token.expose(), before.tokens.as_ref().unwrap().access_token);
    assert_eq!(auth.store().load().unwrap(), before);

    // `invalid_client` is a configuration problem, not a dead sign-in: nothing is erased.
    fake.with(|s| s.refresh_error = Some((401, "invalid_client".into())));
    auth.access_token().await.unwrap();
    assert_eq!(auth.store().load().unwrap(), before);
}

#[tokio::test]
async fn the_plan_request_carries_the_bearer_and_only_supported_fields() {
    let fake = FakeOpenAi::start().await;
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    sign_in(&fake, &auth).await.unwrap();
    let provider = ChatGptProvider::new(auth.clone(), &HttpOptions::default()).unwrap();
    assert_eq!(provider.connection(), "chatgpt");
    assert_eq!(provider.caps("gpt-6.1-sol").price, None);
    assert!(
        provider.caps("gpt-6.1-sol").ignores_output_cap,
        "the connection does not send max_output_tokens"
    );
    assert!(
        provider.caps("gpt-6.1-sol").ignores_search_cap,
        "the connection does not send max_tool_calls"
    );

    let mut request = request("gpt-6.1-sol");
    request.max_output_tokens = 1234;
    request.tempo = recode_core::Tempo::Brisk;
    let reply = drain(
        provider
            .stream(request, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(reply.message.text(), "Hello from the plan.");

    let sent = fake.api_requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, "POST");
    assert_eq!(sent[0].path, "/v1/responses");
    let token = auth.store().load().unwrap().tokens.unwrap().access_token;
    assert_eq!(sent[0].headers["authorization"], format!("Bearer {token}"));
    let body = sent[0].json();
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    assert_eq!(body["model"], "gpt-6.1-sol");
    assert_eq!(body["instructions"], "be brief");
    let cache_key = body["prompt_cache_key"]
        .as_str()
        .expect("ChatGPT plan requests should send prompt_cache_key");
    assert!(cache_key.starts_with("recode:"), "{cache_key}");
    assert_eq!(sent[0].headers["session_id"], cache_key);
    assert!(body["input"].is_array());
    for field in [
        "background",
        "conversation",
        "max_output_tokens",
        "max_tool_calls",
        "metadata",
        "moderation",
        "multi_agent",
        "previous_response_id",
        "prompt",
        "prompt_cache_retention",
        "safety_identifier",
        "service_tier",
        "temperature",
        "top_logprobs",
        "top_p",
        "truncation",
        "user",
    ] {
        assert!(body.get(field).is_none(), "`{field}` was sent");
    }
    for item in body["input"].as_array().unwrap() {
        assert_ne!(item["role"], "system");
    }
}

#[tokio::test]
async fn a_usage_limit_after_the_reply_began_is_a_broken_stream_of_unknown_cost_sent_once() {
    // Text was generated before the limit arrived, so the request may have been billed: the
    // failure is not a free plan refusal. It keeps OpenAI's words and is not sent again.
    let failures = [
        json!({"type":"response.failed","response":{"error":{
            "code":"subscription_sharing_usage_limit_exceeded","message":"limit"}}}),
        json!({"type":"error","error":{
            "code":"subscription_sharing_usage_limit_exceeded","message":"limit"}}),
    ];
    for failure in failures {
        let fake = FakeOpenAi::start().await;
        let dir = TempDir::new().unwrap();
        let auth = auth_at(&fake, &dir);
        sign_in(&fake, &auth).await.unwrap();
        fake.with(|s| {
            s.responses.2 = sse(&[
                json!({"type":"response.created","response":{"model":"gpt-6.1-sol"}}),
                json!({"type":"response.output_text.delta","output_index":0,"delta":"Par"}),
                failure.clone(),
            ]);
        });
        let provider = ChatGptProvider::new(auth, &HttpOptions::default()).unwrap();
        let stream = provider
            .stream(request("gpt-6.1-sol"), CancellationToken::new())
            .await
            .unwrap();
        let error = drain(stream).await.unwrap_err();
        let LlmError::Stream { message } = &error else {
            panic!("wrong error for {failure}: {error:?}");
        };
        assert!(message.contains("Usage"), "{message}");
        assert_eq!(error.failure_cost_micro_usd(), None, "{failure}");
        assert!(!error.retryable());
        assert_eq!(fake.api_requests().len(), 1);
    }
}

#[tokio::test]
async fn a_usage_limit_before_any_output_is_a_plan_refusal_that_costs_nothing() {
    let fake = FakeOpenAi::start().await;
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    sign_in(&fake, &auth).await.unwrap();
    fake.with(|s| {
        s.responses.2 = sse(&[
            json!({"type":"response.created","response":{"model":"gpt-6.1-sol"}}),
            json!({"type":"response.in_progress","response":{"model":"gpt-6.1-sol"}}),
            json!({"type":"response.failed","response":{"error":{
                "code":"subscription_sharing_usage_limit_exceeded","message":"limit"}}}),
        ]);
    });
    let provider = ChatGptProvider::new(auth, &HttpOptions::default()).unwrap();
    let stream = provider
        .stream(request("gpt-6.1-sol"), CancellationToken::new())
        .await
        .unwrap();
    let error = drain(stream).await.unwrap_err();
    let LlmError::Plan { code, message, .. } = &error else {
        panic!("wrong error: {error:?}");
    };
    assert_eq!(code, "subscription_sharing_usage_limit_exceeded");
    assert!(message.contains("Usage"), "{message}");
    assert_eq!(error.code(), "plan_refused");
    assert_eq!(error.failure_cost_micro_usd(), Some(0));
    assert!(!error.retryable());
    assert_eq!(fake.api_requests().len(), 1);
}

#[tokio::test]
async fn a_usage_limit_before_the_stream_is_not_retried_either() {
    let fake = FakeOpenAi::start().await;
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    sign_in(&fake, &auth).await.unwrap();
    fake.with(|s| {
        s.responses = (
            429,
            "application/json".into(),
            br#"{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"limit"}}"#
                .to_vec(),
        );
    });
    let provider = ChatGptProvider::new(auth, &HttpOptions::default()).unwrap();
    let error = provider
        .stream(request("gpt-6.1-sol"), CancellationToken::new())
        .await
        .err()
        .unwrap();
    assert_eq!(error.code(), "plan_refused");
    assert_eq!(fake.api_requests().len(), 1, "a 429 was retried");
}

#[tokio::test]
async fn a_stream_that_never_completes_is_not_a_success() {
    let fake = FakeOpenAi::start().await;
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    sign_in(&fake, &auth).await.unwrap();
    fake.with(|s| {
        s.responses.2 = sse(&[
            json!({"type":"response.created","response":{"model":"gpt-6.1-sol"}}),
            json!({"type":"response.output_text.delta","output_index":0,"delta":"Par"}),
        ]);
    });
    let provider = ChatGptProvider::new(auth.clone(), &HttpOptions::default()).unwrap();
    let stream = provider
        .stream(request("gpt-6.1-sol"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(drain(stream).await.unwrap_err(), LlmError::Incomplete);

    // A reply that is not a stream at all is refused as well.
    fake.with(|s| {
        s.responses = (
            200,
            "application/json".into(),
            br#"{"status":"completed","model":"m","output":[]}"#.to_vec(),
        );
    });
    let error = provider
        .stream(request("gpt-6.1-sol"), CancellationToken::new())
        .await
        .err()
        .unwrap();
    assert_eq!(error.code(), "stream_error");

    // A JSON error body is described with OpenAI's own code, not as "not a stream".
    fake.with(|s| {
        s.responses = (
            200,
            "application/json".into(),
            br#"{"error":{"code":"some_plan_code","message":"plain words"}}"#.to_vec(),
        );
    });
    let error = provider
        .stream(request("gpt-6.1-sol"), CancellationToken::new())
        .await
        .err()
        .unwrap();
    let text = error.to_string();
    assert!(
        text.contains("some_plan_code") && text.contains("plain words"),
        "{text}"
    );

    // The real plan route does not always label its stream as an event stream. It is still
    // read as one, and still has to complete.
    for content_type in ["", "application/octet-stream", "text/plain"] {
        fake.with(|s| {
            s.responses = (200, content_type.into(), completed_stream("m", "unlabeled"));
        });
        let stream = provider
            .stream(request("gpt-6.1-sol"), CancellationToken::new())
            .await
            .unwrap();
        assert!(drain(stream).await.is_ok(), "{content_type:?}");
    }
}

#[tokio::test]
async fn without_a_sign_in_the_request_fails_and_nothing_is_sent() {
    let fake = FakeOpenAi::start().await;
    let dir = TempDir::new().unwrap();
    let provider = ChatGptProvider::new(auth_at(&fake, &dir), &HttpOptions::default()).unwrap();
    let error = provider
        .stream(request("gpt-6.1-sol"), CancellationToken::new())
        .await
        .err()
        .unwrap();
    let LlmError::NoCredentials { connection, hint } = error else {
        panic!("wrong error");
    };
    assert_eq!(connection, "chatgpt");
    assert!(hint.contains("Continue with ChatGPT"), "{hint}");
    assert!(!hint.contains("ashboard"), "a small build has none: {hint}");
    let provider = provider.with_dashboard(true);
    let error = provider
        .stream(request("gpt-6.1-sol"), CancellationToken::new())
        .await
        .err()
        .unwrap();
    assert!(
        error.to_string().contains("dashboard's Models panel"),
        "{error}"
    );
    assert!(fake.api_requests().is_empty());
}

#[tokio::test]
async fn the_model_list_keeps_listed_models_in_order() {
    let fake = FakeOpenAi::start().await;
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    sign_in(&fake, &auth).await.unwrap();
    let models = auth.models().await.unwrap();
    let slugs: Vec<&str> = models.iter().map(|model| model.slug.as_str()).collect();
    assert_eq!(slugs, vec!["gpt-6.2-sol", "gpt-6.1-sol"]);
    assert_eq!(models[0].display_name, "GPT-6.2 Sol");
    assert_eq!(fake.api_requests()[0].path, "/v1/models");
}

#[tokio::test]
async fn a_model_list_with_long_per_model_text_is_read_and_a_huge_one_is_refused() {
    // The real reply carries long text per model and is well over the sign-in reply limit.
    let fake = FakeOpenAi::start().await;
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    sign_in(&fake, &auth).await.unwrap();
    let long_text = "x".repeat(700 * 1024);
    let large = serde_json::json!({"models": [
        {"slug": "gpt-6.2-sol", "display_name": "GPT-6.2 Sol", "visibility": "list",
         "base_instructions": long_text},
        {"slug": "gpt-6.1-sol", "display_name": "GPT-6.1 Sol", "visibility": "list",
         "base_instructions": long_text},
    ]})
    .to_string();
    assert!(large.len() > 1024 * 1024);
    fake.with(|s| s.models = (200, large));
    let models = auth.models().await.unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[1].slug, "gpt-6.1-sol");

    let huge = serde_json::json!({"models": [
        {"slug": "a", "display_name": "A", "visibility": "list", "pad": "x".repeat(9 * 1024 * 1024)},
    ]})
    .to_string();
    fake.with(|s| s.models = (200, huge));
    let error = auth.models().await.unwrap_err().to_string();
    assert!(error.contains("too large"), "{error}");
}

#[tokio::test]
async fn disconnect_revokes_removes_the_tokens_and_keeps_the_registration() {
    let fake = FakeOpenAi::start().await;
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    assert_eq!(auth.disconnect().await.unwrap(), Revocation::NothingStored);
    sign_in(&fake, &auth).await.unwrap();
    let refresh_token = auth.store().load().unwrap().tokens.unwrap().refresh_token;

    assert_eq!(auth.disconnect().await.unwrap(), Revocation::Confirmed);
    let revoked = fake.with(|s| s.revoked.clone());
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0]["token"], refresh_token);
    assert_eq!(revoked[0]["token_type_hint"], "refresh_token");
    assert_eq!(revoked[0]["client_id"], "oaiapp_fake_client");
    let record = auth.store().load().unwrap();
    assert!(record.tokens.is_none());
    assert!(record.host_id.is_some());
    assert_eq!(record.client_id.as_deref(), Some("oaiapp_fake_client"));

    // When OpenAI does not confirm, the tokens are removed anyway and the caller is told.
    sign_in(&fake, &auth).await.unwrap();
    fake.with(|s| s.revoke_status = 503);
    assert!(matches!(
        auth.disconnect().await.unwrap(),
        Revocation::Unconfirmed(_)
    ));
    assert!(auth.store().load().unwrap().tokens.is_none());
}

#[tokio::test]
async fn gpt_6_3_astra_places_instructions_in_developer_input_and_sends_stable_session_id() {
    let fake = FakeOpenAi::start().await;
    let dir = TempDir::new().unwrap();
    let auth = auth_at(&fake, &dir);
    sign_in(&fake, &auth).await.unwrap();
    let provider = ChatGptProvider::new(auth, &HttpOptions::default()).unwrap();

    let mut req1 = request("gpt-6.3-astra");
    req1.take = Some(recode_core::TakeId::new());
    let mut req2 = req1.clone();
    req2.messages.push(recode_core::Message::user("follow up"));

    let _ = drain(
        provider
            .stream(req1, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    let _ = drain(
        provider
            .stream(req2, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();

    let sent = fake.api_requests();
    assert_eq!(sent.len(), 2);
    let b1 = sent[0].json();
    let b2 = sent[1].json();
    assert!(b1.get("instructions").is_none());
    assert_eq!(b1["input"][0]["role"], "developer");
    assert_eq!(b1["input"][0]["content"], "be brief");
    let key1 = b1["prompt_cache_key"].as_str().unwrap();
    let key2 = b2["prompt_cache_key"].as_str().unwrap();
    assert_eq!(key1, key2);
    assert!(key1.starts_with("recode:"));
    assert_eq!(sent[0].headers["session_id"], key1);
    assert_eq!(sent[1].headers["session_id"], key2);
}
