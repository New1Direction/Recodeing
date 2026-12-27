//! Connections that hang, end or are replaced, and the time a call may take.

use super::{Scripted, connections, hub, names, object, options, settings_for, tool, until};
use crate::client::{Asker, CallOptions, ClientEvent, Content};
use crate::error::McpError;
use crate::hub::events::last_chars;
use crate::hub::{Hub, ServerState};
use crate::util::lock;
use async_trait::async_trait;
use recode_core::config::McpSettings;
use recode_core::{Answer, CancellationToken, Coded, Question};
use serde_json::Map;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::watch;

#[tokio::test]
async fn a_connect_that_hangs_is_dropped_at_the_deadline() {
    let scripted = Scripted::with(&[("fine", vec![tool("t", object())])]);
    lock(&scripted.hangs).insert("stuck".into());
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&scripted, &dir);
    let started = std::time::Instant::now();
    hub.start().await;
    assert!(started.elapsed() < Duration::from_secs(3));
    let stuck = hub.server_status("stuck").unwrap();
    assert_eq!(stuck.state, ServerState::Failed);
    assert_eq!(
        stuck.error,
        Some(McpError::StartTimeout {
            server: "stuck".into(),
            millis: 300
        })
    );
    assert_eq!(
        scripted.abandoned.load(Ordering::SeqCst),
        1,
        "the connect future was dropped, which is what stops a real server"
    );
    assert_eq!(hub.server_status("fine").unwrap().state, ServerState::Ready);
    assert_eq!(names(&hub), ["mcp__fine__t"]);
}

struct SlowAsker(Duration);

#[async_trait]
impl Asker for SlowAsker {
    async fn ask(&self, _question: Question) -> Answer {
        tokio::time::sleep(self.0).await;
        Answer::Chose {
            value: "yes".into(),
        }
    }
}

#[tokio::test]
async fn time_spent_on_a_question_does_not_count_against_the_call_timeout() {
    let scripted = Scripted::with(&[("srv", vec![tool("ask", object()), tool("slow", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&scripted, &dir);
    hub.start().await;

    // The person takes three times the call timeout to answer. The call still completes.
    let options = CallOptions {
        cancel: None,
        asker: Some(Arc::new(SlowAsker(Duration::from_millis(600)))),
    };
    let result = hub
        .call_raw("srv", "ask", Map::new(), options)
        .await
        .unwrap();
    assert_eq!(
        result.content[0],
        Content::Text {
            text: "Chose { value: \"yes\" }".into()
        }
    );

    // A server that is simply slow gets no such allowance.
    let started = std::time::Instant::now();
    let error = hub
        .call_raw("srv", "slow", Map::new(), CallOptions::default())
        .await
        .unwrap_err();
    assert_eq!(
        error,
        McpError::Timeout {
            server: "srv".into(),
            millis: 200
        }
    );
    assert!(started.elapsed() < Duration::from_secs(2));

    // Cancelling beats both.
    let cancel = CancellationToken::new();
    cancel.cancel();
    let options = CallOptions {
        cancel: Some(cancel),
        asker: None,
    };
    let error = hub
        .call_raw("srv", "slow", Map::new(), options)
        .await
        .unwrap_err();
    assert_eq!(error.code(), "mcp_cancelled");
}

#[tokio::test]
async fn a_lost_connection_fails_the_server_and_takes_its_tools_away() {
    let scripted = Scripted::with(&[
        ("srv", vec![tool("t", object())]),
        ("other", vec![tool("t", object())]),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&scripted, &dir);
    hub.start().await;
    assert_eq!(names(&hub), ["mcp__other__t", "mcp__srv__t"]);
    let mut changes = hub.subscribe();
    changes.borrow_and_update();

    (scripted.sink("srv", 0))(ClientEvent::Closed {
        detail: "the server process exited on its own (exit status: 9)".into(),
    });
    assert!(until(|| hub.server_status("srv").unwrap().state == ServerState::Failed).await);
    let status = hub.server_status("srv").unwrap();
    let error = status.error.unwrap();
    assert_eq!(error.code(), "mcp_transport_error");
    assert!(error.to_string().contains("exit status: 9"), "{error}");
    assert_eq!(names(&hub), ["mcp__other__t"]);
    assert!(changes.has_changed().unwrap());
    assert!(until(|| scripted.client("srv").closed.load(Ordering::SeqCst)).await);
    assert!(
        until(|| hub.server_status("srv").unwrap().last_exit.as_deref() == Some("scripted close"))
            .await
    );

    let error = hub
        .call_raw("srv", "t", Map::new(), CallOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.code(), "mcp_not_ready");
    assert!(error.to_string().contains("failed"), "{error}");
}

#[tokio::test]
async fn news_from_an_earlier_connection_is_ignored() {
    let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&scripted, &dir);
    hub.start().await;
    let first = scripted.client("srv");
    hub.reload("srv").await.unwrap();
    assert!(
        first.closed.load(Ordering::SeqCst),
        "the old connection was closed"
    );
    let second = scripted.client("srv");
    assert!(!Arc::ptr_eq(&first, &second));

    // The first connection's sink speaks up late. It is about a connection that is gone.
    (scripted.sink("srv", 0))(ClientEvent::Closed {
        detail: "late news".into(),
    });
    (scripted.sink("srv", 0))(ClientEvent::ToolsChanged);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(hub.server_status("srv").unwrap().state, ServerState::Ready);
    assert!(!second.closed.load(Ordering::SeqCst));
    assert_eq!(names(&hub), ["mcp__srv__t"]);
}

#[tokio::test]
async fn starting_twice_does_not_connect_twice() {
    let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&scripted, &dir);
    tokio::join!(hub.start(), hub.start());
    hub.start().await;
    assert_eq!(lock(&scripted.clients)["srv"].len(), 1);
    hub.shutdown().await;
    assert_eq!(
        hub.server_status("srv").unwrap().state,
        ServerState::Stopped
    );
    assert!(names(&hub).is_empty());
    hub.start().await;
    assert_eq!(
        lock(&scripted.clients)["srv"].len(),
        2,
        "a hub can be started again"
    );
    assert_eq!(names(&hub), ["mcp__srv__t"]);
}

#[tokio::test]
async fn a_connection_from_an_earlier_definition_never_replaces_a_later_one() {
    let scripted = Scripted::with(&[("srv", vec![tool("old", object())])]);
    let (open, gate) = watch::channel(false);
    lock(&scripted.gates).insert("srv".into(), gate);
    let dir = tempfile::tempdir().unwrap();
    let with_server = settings_for(&scripted);
    let hub = Hub::new(options(&scripted, &dir).with_startup_timeout(Duration::from_secs(20)));

    // The first start is stuck connecting.
    let first = tokio::spawn({
        let hub = hub.clone();
        async move { hub.start().await }
    });
    assert!(until(|| hub.server_status("srv").unwrap().state == ServerState::Starting).await);

    // Meanwhile the settings change twice: the server is taken out, then put back with a
    // definition that lists other tools.
    hub.reload_with(McpSettings::default(), Vec::<String>::new())
        .await;
    assert!(hub.server_status("srv").is_none());
    lock(&scripted.tools).insert("srv".into(), vec![tool("new", object())]);
    hub.reload_with(with_server, Vec::<String>::new()).await;
    assert_eq!(names(&hub), ["mcp__srv__new"]);
    assert_eq!(connections(&scripted, "srv"), 1);
    let current = scripted.client("srv");

    // Now the connect from the first definition finally completes.
    open.send(true).unwrap();
    first.await.unwrap();
    assert_eq!(connections(&scripted, "srv"), 2);
    let stale = lock(&scripted.clients)["srv"]
        .iter()
        .find(|client| !Arc::ptr_eq(client, &current))
        .cloned()
        .unwrap();
    assert!(
        until(|| stale.closed.load(Ordering::SeqCst)).await,
        "the connection nobody owns was closed"
    );
    assert_eq!(
        names(&hub),
        ["mcp__srv__new"],
        "the earlier definition did not take the server over"
    );
    let status = hub.server_status("srv").unwrap();
    assert_eq!(status.state, ServerState::Ready, "{:?}", status.error);
    assert!(!current.closed.load(Ordering::SeqCst));
    let result = hub
        .call_raw("srv", "new", Map::new(), CallOptions::default())
        .await
        .unwrap();
    assert_eq!(
        result.content[0],
        Content::Text {
            text: "srv:new".into()
        }
    );
}

#[tokio::test]
async fn close_announced_while_starting_never_leaves_the_server_ready() {
    let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
    scripted.list_delay_ms.store(150, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let hub = Hub::new(options(&scripted, &dir).with_startup_timeout(Duration::from_secs(20)));
    let starting = tokio::spawn({
        let hub = hub.clone();
        async move { hub.start().await }
    });
    assert!(until(|| connections(&scripted, "srv") == 1).await);
    let client = scripted.client("srv");
    assert!(until(|| client.lists.load(Ordering::SeqCst) == 1).await);
    (scripted.sink("srv", 0))(ClientEvent::Closed {
        detail: "connection ended".into(),
    });
    starting.await.unwrap();
    assert_eq!(hub.server_status("srv").unwrap().state, ServerState::Failed);
    assert!(hub.ready_tools().is_err());
    assert!(hub.offered("srv", "t").is_err());
    hub.shutdown().await;
}

#[tokio::test]
async fn invalid_or_expired_timeout_never_dispatches_a_call() {
    for timeout in [Duration::ZERO, Duration::MAX] {
        let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let mut options = options(&scripted, &dir);
        options.call_timeout = timeout;
        let hub = Hub::new(options);
        hub.start().await;
        let client = scripted.client("repo");
        assert!(
            hub.call_raw("repo", "t", Map::new(), CallOptions::default())
                .await
                .is_err()
        );
        assert_eq!(client.calls.load(Ordering::SeqCst), 0);
        assert!(hub.list_resources("repo").await.is_err());
        assert_eq!(client.resource_requests.load(Ordering::SeqCst), 0);
        hub.shutdown().await;
    }
}

#[test]
fn states_have_stable_names() {
    let states = [
        (ServerState::Disabled, "disabled"),
        (ServerState::AwaitingTrust, "awaiting-trust"),
        (ServerState::AwaitingApproval, "awaiting-approval"),
        (ServerState::Stopped, "stopped"),
        (ServerState::Starting, "starting"),
        (ServerState::Ready, "ready"),
        (
            ServerState::NeedsLogin {
                authorization_url: None,
            },
            "needs-login",
        ),
        (ServerState::Failed, "failed"),
    ];
    for (state, name) in states {
        assert_eq!(state.as_str(), name);
    }
}

#[test]
fn last_chars_counts_characters_not_bytes() {
    assert_eq!(last_chars("héllo", 3), "llo");
    assert_eq!(last_chars("héllo", 4), "éllo");
    assert_eq!(last_chars("héllo", 99), "héllo");
    assert_eq!(last_chars("héllo", 0), "");
    assert_eq!(last_chars("", 5), "");
}
