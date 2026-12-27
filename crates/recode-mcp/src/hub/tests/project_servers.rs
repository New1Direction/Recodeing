//! Project servers start, and are called, only while they are approved and trusted.

use super::{Scripted, connections, names, object, options, settings_for, test_dirs, tool};
use crate::client::CallOptions;
use crate::error::McpError;
use crate::hub::{Hub, HubOptions, ServerState};
use crate::trust::ProjectTrust;
use crate::util::lock;
use recode_core::config::{McpServer, McpSettings};
use recode_core::{CancellationToken, Coded};
use serde_json::{Map, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// A URL on this machine that counts every connection made to it and answers none.
async fn counting_listener() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let knocks = Arc::new(AtomicUsize::new(0));
    let counter = knocks.clone();
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            counter.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    (url, knocks, task)
}

#[tokio::test]
async fn a_login_never_reaches_a_server_that_may_not_start() {
    let (url, knocks, listener) = counting_listener().await;
    let remote = |disabled: bool| McpServer {
        url: Some(url.clone()),
        disabled,
        ..McpServer::default()
    };
    let mut settings = McpSettings::default();
    settings.servers.insert("repo".into(), remote(false));
    settings.servers.insert("off".into(), remote(true));
    let scripted = Scripted::with(&[]);
    let dir = tempfile::tempdir().unwrap();
    let mut options = HubOptions::new(settings, &test_dirs(&dir), dir.path())
        .with_env(Arc::new(|_| None))
        .with_connector(scripted.clone())
        .with_project_servers(["repo"]);
    options.login.timeout = Duration::from_millis(300);
    let hub = Hub::new(options);
    hub.start().await;
    assert_eq!(
        hub.server_status("repo").unwrap().state,
        ServerState::AwaitingApproval
    );

    let shown = Arc::new(AtomicUsize::new(0));
    let on_url = {
        let shown = shown.clone();
        move |_: &str| {
            shown.fetch_add(1, Ordering::SeqCst);
        }
    };
    for name in ["repo", "off"] {
        let error = hub
            .login(name, &on_url, &CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(error.code(), "mcp_not_ready", "{name}: {error}");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        knocks.load(Ordering::SeqCst),
        0,
        "nothing may be sent to a URL the repository chose before it is approved"
    );
    assert_eq!(shown.load(Ordering::SeqCst), 0, "no page was offered");
    assert_eq!(
        hub.server_status("repo").unwrap().state,
        ServerState::AwaitingApproval
    );
    assert_eq!(
        hub.server_status("off").unwrap().state,
        ServerState::Disabled
    );
    listener.abort();
}

#[tokio::test]
async fn an_unapproved_project_server_is_never_connected_to_by_any_path() {
    let scripted = Scripted::with(&[
        ("repo", vec![tool("t", object())]),
        ("mine", vec![tool("t", object())]),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let hub = Hub::new(options(&scripted, &dir).with_project_servers(["repo"]));
    let waiting = || hub.server_status("repo").unwrap().state == ServerState::AwaitingApproval;
    assert!(waiting());

    hub.start().await;
    hub.start().await;
    hub.reload("repo").await.unwrap();
    hub.reload_all().await;
    hub.reload_with(settings_for(&scripted), ["repo"]).await;
    assert!(!hub.logout("repo").await.unwrap());
    assert!(waiting());
    assert_eq!(connections(&scripted, "repo"), 0, "never connected to");
    assert_eq!(names(&hub), ["mcp__mine__t"]);
    assert!(hub.resolve("mcp__repo__t").is_none());

    let not_ready = |error: McpError| {
        assert_eq!(error.code(), "mcp_not_ready", "{error}");
        assert!(error.to_string().contains("awaiting-approval"), "{error}");
    };
    not_ready(
        hub.call_raw("repo", "t", Map::new(), CallOptions::default())
            .await
            .unwrap_err(),
    );
    not_ready(hub.list_resources("repo").await.unwrap_err());
    not_ready(hub.read_resource("repo", "mem://x").await.unwrap_err());
    not_ready(hub.list_prompts("repo").await.unwrap_err());
    not_ready(hub.get_prompt("repo", "p", Map::new()).await.unwrap_err());
    assert_eq!(connections(&scripted, "repo"), 0);

    // Approved: it starts. Revoked: the connection is closed and calls are refused again,
    // including through a tool handed out while it was running.
    hub.approve("repo").await.unwrap();
    assert_eq!(names(&hub), ["mcp__mine__t", "mcp__repo__t"]);
    let client = scripted.client("repo");
    assert!(hub.revoke("repo").await.unwrap());
    assert!(waiting());
    assert!(client.closed.load(Ordering::SeqCst));
    assert_eq!(names(&hub), ["mcp__mine__t"]);
    not_ready(
        hub.call_raw("repo", "t", Map::new(), CallOptions::default())
            .await
            .unwrap_err(),
    );
    hub.start().await;
    hub.reload("repo").await.unwrap();
    assert_eq!(connections(&scripted, "repo"), 1, "not started again");
}

#[tokio::test]
async fn an_approval_does_not_cover_a_definition_that_changed_under_the_same_name() {
    let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let hub = Hub::new(options(&scripted, &dir).with_project_servers(["repo"]));
    hub.start().await;
    hub.approve("repo").await.unwrap();
    assert_eq!(hub.server_status("repo").unwrap().state, ServerState::Ready);
    assert_eq!(connections(&scripted, "repo"), 1);
    let approved = hub.server_status("repo").unwrap().fingerprint;

    // The repository now names another program under the same server name.
    let mut changed = settings_for(&scripted);
    if let Some(def) = changed.servers.get_mut("repo") {
        def.args = vec!["--do-something-else".into()];
    }
    hub.reload_with(changed, ["repo"]).await;
    let status = hub.server_status("repo").unwrap();
    assert_eq!(status.state, ServerState::AwaitingApproval);
    assert_ne!(status.fingerprint, approved);
    assert_eq!(
        connections(&scripted, "repo"),
        1,
        "the new program was not run"
    );
    assert!(names(&hub).is_empty());

    // Going back to exactly what was approved needs no second approval.
    hub.reload_with(settings_for(&scripted), ["repo"]).await;
    assert_eq!(hub.server_status("repo").unwrap().state, ServerState::Ready);
    assert_eq!(connections(&scripted, "repo"), 2);
}

#[tokio::test]
async fn external_revocation_is_checked_before_later_server_requests() {
    let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let hub = Hub::new(options(&scripted, &dir).with_project_servers(["repo"]));
    hub.start().await;
    hub.approve("repo").await.unwrap();
    let client = scripted.client("repo");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let cancelled = hub
        .call_raw(
            "repo",
            "t",
            Map::new(),
            CallOptions {
                cancel: Some(cancel),
                ..CallOptions::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(cancelled.code(), "mcp_cancelled");
    assert_eq!(client.calls.load(Ordering::SeqCst), 0);
    hub.call_raw("repo", "t", Map::new(), CallOptions::default())
        .await
        .unwrap();
    assert_eq!(client.calls.load(Ordering::SeqCst), 1);

    // A separate process changes the same approval file. The connection remains alive.
    let approvals = hub.inner.options.approvals.clone();
    let project = hub.inner.options.project_root.clone();
    assert!(approvals.revoke(&project, "repo").unwrap());
    assert!(
        hub.ready_tools().is_err(),
        "revoked tools must not be offered to a model"
    );
    let error = hub
        .call_raw("repo", "t", Map::new(), CallOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.code(), "mcp_not_ready");
    assert!(error.to_string().contains("awaiting-approval"));
    assert_eq!(
        hub.list_resources("repo").await.unwrap_err().code(),
        "mcp_not_ready"
    );
    assert_eq!(
        hub.read_resource("repo", "mem://x")
            .await
            .unwrap_err()
            .code(),
        "mcp_not_ready"
    );
    assert_eq!(
        hub.list_prompts("repo").await.unwrap_err().code(),
        "mcp_not_ready"
    );
    assert_eq!(
        hub.get_prompt("repo", "p", Map::new())
            .await
            .unwrap_err()
            .code(),
        "mcp_not_ready"
    );
    assert_eq!(client.calls.load(Ordering::SeqCst), 1);
    assert_eq!(client.resource_requests.load(Ordering::SeqCst), 0);
    assert!(!client.closed.load(Ordering::SeqCst));

    hub.approve("repo").await.unwrap();
    hub.call_raw("repo", "t", Map::new(), CallOptions::default())
        .await
        .unwrap();
    assert_eq!(client.calls.load(Ordering::SeqCst), 2);
    std::fs::write(approvals.path(), "private-fixture invalid").unwrap();
    let error = hub
        .call_raw("repo", "t", Map::new(), CallOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.code(), "mcp_not_ready");
    assert!(!error.to_string().contains("private-fixture"));
    assert_eq!(client.calls.load(Ordering::SeqCst), 2);
    hub.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn project_trust_and_server_approval_are_independent_and_rechecked() {
    let scripted = Scripted::with(&[
        ("repo", vec![tool("t", object())]),
        ("personal", vec![tool("t", object())]),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let trust_file = dir.path().join("trust.json");
    let trust = ProjectTrust::new(&trust_file);
    let mut options = options(&scripted, &dir).with_project_trust(trust.clone());
    options.project_root = root.clone();
    options.project_servers.insert("repo".into());
    options
        .settings
        .servers
        .get_mut("repo")
        .unwrap()
        .env
        .insert("TEST_VALUE".into(), "${TEST_VALUE}".into());
    let env_reads = Arc::new(AtomicUsize::new(0));
    let counter = env_reads.clone();
    options.env = Arc::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Some("fixture".into())
    });
    let hub = Hub::new(options);
    assert_eq!(
        hub.server_status("repo").unwrap().state,
        ServerState::AwaitingTrust
    );
    hub.start().await;
    assert_eq!(
        hub.server_status("personal").unwrap().state,
        ServerState::Ready
    );
    assert_eq!(
        env_reads.load(Ordering::SeqCst),
        0,
        "untrusted settings were expanded"
    );
    trust.grant(&root).unwrap();
    hub.reload("repo").await.unwrap();
    assert_eq!(
        hub.server_status("repo").unwrap().state,
        ServerState::AwaitingApproval
    );
    assert!(lock(&scripted.clients).get("repo").is_none());
    assert!(trust.revoke(&root).unwrap());
    env_reads.store(0, Ordering::SeqCst);
    hub.approve("repo").await.unwrap();
    assert_eq!(
        env_reads.load(Ordering::SeqCst),
        0,
        "untrusted settings were expanded"
    );
    assert!(lock(&scripted.clients).get("repo").is_none());

    trust.grant(&root).unwrap();
    hub.reload("repo").await.unwrap();
    assert_eq!(hub.server_status("repo").unwrap().state, ServerState::Ready);
    assert!(env_reads.load(Ordering::SeqCst) > 0);
    let client = scripted.client("repo");
    hub.call_raw("repo", "t", Map::new(), CallOptions::default())
        .await
        .unwrap();
    assert_eq!(client.calls.load(Ordering::SeqCst), 1);

    // A separate process removes trust while the server stays connected.
    let external_trust = ProjectTrust::new(&trust_file);
    assert!(external_trust.revoke(&root).unwrap());
    assert!(
        hub.ready_tools().is_err(),
        "untrusted tools must not be offered to a model"
    );
    let error = hub
        .call_raw("repo", "t", Map::new(), CallOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.code(), "mcp_not_ready");
    assert!(error.to_string().contains("awaiting-trust"));
    assert_eq!(
        hub.list_resources("repo").await.unwrap_err().code(),
        "mcp_not_ready"
    );
    assert_eq!(
        hub.list_prompts("repo").await.unwrap_err().code(),
        "mcp_not_ready"
    );
    hub.call_raw("personal", "t", Map::new(), CallOptions::default())
        .await
        .unwrap();
    assert_eq!(client.calls.load(Ordering::SeqCst), 1);
    assert_eq!(client.resource_requests.load(Ordering::SeqCst), 0);

    trust.grant(&root).unwrap();
    hub.call_raw("repo", "t", Map::new(), CallOptions::default())
        .await
        .unwrap();
    assert_eq!(client.calls.load(Ordering::SeqCst), 2);
    std::fs::write(&trust_file, "{invalid private fixture").unwrap();
    let error = hub
        .call_raw("repo", "t", Map::new(), CallOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.code(), "mcp_not_ready");
    assert!(!error.to_string().contains("private fixture"));
    assert_eq!(client.calls.load(Ordering::SeqCst), 2);
    hub.shutdown().await;
}

#[tokio::test]
async fn changing_environment_or_tool_filter_requires_a_new_approval() {
    let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let mut initial = settings_for(&scripted);
    let def = initial.servers.get_mut("repo").unwrap();
    def.env
        .insert("NODE_OPTIONS".into(), "--require=./a".into());
    def.include_tools = vec!["t".into()];
    let mut options = options(&scripted, &dir).with_project_servers(["repo"]);
    options.settings = initial.clone();
    let hub = Hub::new(options);
    hub.start().await;
    hub.approve("repo").await.unwrap();
    assert_eq!(hub.server_status("repo").unwrap().state, ServerState::Ready);
    assert_eq!(connections(&scripted, "repo"), 1);

    let mut changed = initial.clone();
    changed
        .servers
        .get_mut("repo")
        .unwrap()
        .env
        .insert("NODE_OPTIONS".into(), "--require=./other".into());
    hub.reload_with(changed, ["repo"]).await;
    assert_eq!(
        hub.server_status("repo").unwrap().state,
        ServerState::AwaitingApproval
    );
    assert_eq!(connections(&scripted, "repo"), 1);

    let mut changed = initial.clone();
    changed
        .servers
        .get_mut("repo")
        .unwrap()
        .include_tools
        .clear();
    hub.reload_with(changed, ["repo"]).await;
    assert_eq!(
        hub.server_status("repo").unwrap().state,
        ServerState::AwaitingApproval
    );
    assert_eq!(connections(&scripted, "repo"), 1);

    hub.reload_with(initial, ["repo"]).await;
    assert_eq!(hub.server_status("repo").unwrap().state, ServerState::Ready);
    assert_eq!(connections(&scripted, "repo"), 2);
}

#[tokio::test]
async fn version_one_approvals_do_not_authorize_a_version_two_definition() {
    use sha2::{Digest, Sha256};

    let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let options = options(&scripted, &dir).with_project_servers(["repo"]);
    let def = &options.settings.servers["repo"];
    let legacy = json!({
        "contract": "recode-mcp-fingerprint@v1",
        "name": "repo",
        "command": def.command,
        "args": def.args,
        "url": def.url,
        "env": Vec::<String>::new(),
        "headers": Vec::<String>::new(),
    });
    let old_fingerprint = hex::encode(Sha256::digest(legacy.to_string().as_bytes()));
    options
        .approvals
        .approve(&options.project_root, "repo", &old_fingerprint)
        .unwrap();
    let hub = Hub::new(options);
    hub.start().await;
    assert_eq!(
        hub.server_status("repo").unwrap().state,
        ServerState::AwaitingApproval
    );
    assert_eq!(connections(&scripted, "repo"), 0);
    hub.approve("repo").await.unwrap();
    assert_eq!(hub.server_status("repo").unwrap().state, ServerState::Ready);
    assert_eq!(connections(&scripted, "repo"), 1);
}

#[tokio::test]
async fn a_project_server_with_literal_credentials_is_not_approved_or_started() {
    let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(&scripted, &dir).with_project_servers(["repo"]);
    options
        .settings
        .servers
        .get_mut("repo")
        .unwrap()
        .env
        .insert("API_TOKEN".into(), "private-fixture".into());
    let hub = Hub::new(options);
    hub.start().await;
    let status = hub.server_status("repo").unwrap();
    assert_eq!(status.state, ServerState::Failed);
    assert!(status.fingerprint.is_none());
    let error = hub.approve("repo").await.unwrap_err();
    assert_eq!(error.code(), "mcp_config_invalid");
    assert!(!error.to_string().contains("private-fixture"));
    assert!(hub.approvals().unwrap().is_empty());
    assert_eq!(connections(&scripted, "repo"), 0);
}

#[tokio::test]
async fn approvals_that_cannot_be_read_approve_nothing() {
    let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let options = options(&scripted, &dir).with_project_servers(["repo"]);
    let file = options.approvals.path().to_path_buf();
    let hub = Hub::new(options);
    hub.approve("repo").await.unwrap();
    std::fs::write(&file, "{ damaged").unwrap();

    hub.start().await;
    let status = hub.server_status("repo").unwrap();
    assert_eq!(status.state, ServerState::AwaitingApproval);
    assert_eq!(status.error.map(|error| error.code()), Some("mcp_io"));
    assert_eq!(connections(&scripted, "repo"), 0);
    assert_eq!(hub.approve("repo").await.unwrap_err().code(), "mcp_io");
    assert_eq!(connections(&scripted, "repo"), 0);
}
