//! Which tools are offered, under which names, and what a changed list does to them.

use super::{Scripted, connections, hub, names, object, options, tool, until};
use crate::client::{CallOptions, ClientEvent, Content};
use crate::error::McpError;
use crate::hub::{Hub, ServerState, ToolRevision};
use crate::util::lock;
use recode_core::Coded;
use recode_core::config::McpServer;
use serde_json::{Map, Value, json};
use std::sync::atomic::Ordering;
use std::time::Duration;

#[test]
fn schema_key_check_accepts_ordinary_names_and_refuses_nested_credentials() {
    let ordinary = tool(
        "ordinary",
        json!({"type":"object", "properties":{"api_key":{"type":"string"}}}),
    );
    assert!(Hub::checked_tool_metadata("srv", vec![ordinary]).is_ok());

    let credential = format!("sk-{}", "f".repeat(32));
    let mut properties = Map::new();
    properties.insert(credential, json!({"type":"string"}));
    let nested = tool(
        "nested",
        json!({"type":"object", "allOf":[{"properties":properties}]}),
    );
    assert!(matches!(
        Hub::checked_tool_metadata("srv", vec![nested]),
        Err(McpError::SensitiveToolMetadata { .. })
    ));

    let mut titled = tool("titled", object());
    titled.title = Some(format!("sk-{}", "i".repeat(32)));
    assert!(matches!(
        Hub::checked_tool_metadata("srv", vec![titled]),
        Err(McpError::SensitiveToolMetadata { .. })
    ));
}

#[tokio::test]
async fn malformed_schema_warnings_redact_values_before_shortening() {
    let credential = format!("sk-{}", "g".repeat(220));
    let private_value = "fixture-private-value";
    let scripted = Scripted::with(&[(
        "srv",
        vec![
            tool("long", json!({"type": credential.clone()})),
            tool("nested", json!({"type": {"detail": private_value}})),
        ],
    )]);
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&scripted, &dir);
    hub.start().await;
    let status = hub.server_status("srv").unwrap();
    assert_eq!(status.warnings.len(), 2);
    let warnings = status.warnings.join("\n");
    assert!(!warnings.contains(&credential[..16]));
    assert!(!warnings.contains(private_value));
    assert!(warnings.contains("[REDACTED:"));
    assert!(hub.ready_tools().is_err());
    hub.shutdown().await;
}

#[tokio::test]
async fn credential_like_tool_names_stop_startup_before_cataloguing() {
    let credentials = [
        (format!("sk-{}", "a".repeat(32)), false),
        (format!("ghp_{}", "B".repeat(36)), false),
        (format!("sk-{}", "c".repeat(112)), false),
        (format!("sk-{}", "d".repeat(32)), true),
    ];
    for (credential, excluded) in credentials {
        let scripted = Scripted::with(&[(
            "srv",
            vec![tool("safe", object()), tool(&credential, object())],
        )]);
        let dir = tempfile::tempdir().unwrap();
        let mut opts = options(&scripted, &dir);
        // Even a tool outside the include filter must not enter the naming pipeline.
        if excluded {
            opts.settings.servers.get_mut("srv").unwrap().include_tools = vec!["safe".into()];
        }
        let hub = Hub::new(opts);
        hub.start().await;

        let status = hub.server_status("srv").unwrap();
        assert_eq!(status.state, ServerState::Failed);
        assert_eq!(
            status.error.as_ref().unwrap().code(),
            "mcp_sensitive_metadata"
        );
        assert!(!format!("{status:?}").contains(&credential));
        assert!(hub.specs().is_empty());
        assert!(hub.ready_tools().is_err());
        assert!(scripted.client("srv").closed.load(Ordering::SeqCst));
        hub.shutdown().await;
    }
}

#[tokio::test]
async fn credential_like_tool_name_on_refresh_blocks_calls_until_a_clean_listing() {
    let scripted = Scripted::with(&[("srv", vec![tool("safe", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&scripted, &dir);
    hub.start().await;
    assert!(hub.ready_tools().is_ok());

    let client = scripted.client("srv");
    let sink = scripted.sink("srv", 0);
    let credential = format!("sk-{}", "b".repeat(32));
    *lock(&client.tools) = vec![tool(&credential, object())];
    sink(ClientEvent::ToolsChanged);
    assert!(
        until(|| {
            client.lists.load(Ordering::SeqCst) >= 2
                && !lock(&hub.inner.state).slots["srv"].relisting
        })
        .await
    );
    assert!(hub.ready_tools().is_err());
    assert!(hub.offered("srv", "safe").is_err());
    assert_eq!(names(&hub), ["mcp__srv__safe"]);
    let status = hub.server_status("srv").unwrap();
    assert_eq!(
        status.error.as_ref().unwrap().code(),
        "mcp_sensitive_metadata"
    );
    assert!(!format!("{status:?}").contains(&credential));

    *lock(&client.tools) = vec![tool("recovered", object())];
    sink(ClientEvent::ToolsChanged);
    assert!(until(|| hub.ready_tools().is_ok() && names(&hub) == ["mcp__srv__recovered"]).await);
    assert!(hub.server_status("srv").unwrap().error.is_none());
    hub.shutdown().await;
}

#[tokio::test]
async fn tools_with_unusable_schemas_are_left_out_with_a_warning() {
    let scripted = Scripted::with(&[(
        "srv",
        vec![
            tool("good", object()),
            tool("untyped", json!({"properties": {}})),
            tool("boolean_schema", json!(true)),
            tool("string_schema", json!("object")),
            tool("null_schema", Value::Null),
            tool("array_type", json!({"type": "array"})),
        ],
    )]);
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&scripted, &dir);
    hub.start().await;
    assert_eq!(names(&hub), ["mcp__srv__good", "mcp__srv__untyped"]);
    let status = hub.server_status("srv").unwrap();
    assert_eq!(status.state, ServerState::Ready);
    assert_eq!(status.warnings.len(), 4, "{:?}", status.warnings);
    assert!(
        hub.ready_tools().is_err(),
        "warnings must not be silently omitted"
    );
    for skipped in [
        "boolean_schema",
        "string_schema",
        "null_schema",
        "array_type",
    ] {
        assert!(
            status
                .warnings
                .iter()
                .any(|warning| warning.contains(&format!("`{skipped}`"))),
            "{skipped}: {:?}",
            status.warnings
        );
        assert!(hub.resolve(&format!("mcp__srv__{skipped}")).is_none());
    }
}

#[tokio::test]
async fn a_tool_listed_twice_is_offered_once() {
    let scripted = Scripted::with(&[(
        "srv",
        vec![
            tool("same", object()),
            tool("same", object()),
            tool("other", object()),
        ],
    )]);
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&scripted, &dir);
    hub.start().await;
    assert_eq!(names(&hub), ["mcp__srv__other", "mcp__srv__same"]);
}

#[tokio::test]
async fn a_disabled_server_does_not_block_a_ready_tool_snapshot() {
    let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(&scripted, &dir);
    options.settings.servers.insert(
        "disabled".into(),
        McpServer {
            command: Some("scripted".into()),
            disabled: true,
            ..McpServer::default()
        },
    );
    let hub = Hub::new(options);
    hub.start().await;
    assert_eq!(
        hub.server_status("disabled").unwrap().state,
        ServerState::Disabled
    );
    let ready = hub.ready_tools().unwrap();
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].server(), "srv");
}

#[tokio::test]
async fn names_that_collide_across_servers_are_told_apart() {
    // ("a", "b__c") and ("a__b", "c") both read `mcp__a__b__c`.
    let scripted = Scripted::with(&[
        ("a", vec![tool("b__c", object())]),
        ("a__b", vec![tool("c", object()), tool("d", object())]),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&scripted, &dir);
    hub.start().await;
    let all = names(&hub);
    assert_eq!(all.len(), 3);
    let clashing: Vec<&String> = all
        .iter()
        .filter(|name| name.starts_with("mcp__a__b__c_"))
        .collect();
    assert_eq!(clashing.len(), 2, "{all:?}");
    let mut targets: Vec<(String, String)> = clashing
        .iter()
        .map(|name| hub.resolve(name).unwrap())
        .collect();
    targets.sort();
    assert_eq!(
        targets,
        [
            ("a".to_string(), "b__c".to_string()),
            ("a__b".to_string(), "c".to_string())
        ]
    );
    assert!(all.contains(&"mcp__a__b__d".to_string()), "{all:?}");
    // Each public name reaches its own server.
    for name in clashing {
        let (server, tool) = hub.resolve(name).unwrap();
        let result = hub
            .call_raw(&server, &tool, Map::new(), CallOptions::default())
            .await
            .unwrap();
        assert_eq!(
            result.content[0],
            Content::Text {
                text: format!("{server}:{tool}")
            }
        );
    }
}

#[tokio::test]
async fn a_list_change_is_picked_up_and_a_failed_listing_keeps_what_was_there() {
    let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&scripted, &dir);
    hub.start().await;
    let client = scripted.client("srv");
    let sink = scripted.sink("srv", 0);
    let revision = |hub: &Hub, name: &str| {
        let state = lock(&hub.inner.state);
        let entry = state
            .catalog
            .entries
            .iter()
            .find(|entry| entry.tool == name)
            .unwrap();
        ToolRevision {
            spec: entry.spec.clone(),
            remote_name: entry.tool.clone(),
            revision: entry.revision,
        }
    };
    let old = revision(&hub, "t");
    assert!(hub.checked_client_now("srv", Some(&old)).is_ok());
    assert!(hub.offered("srv", "t").is_ok());

    lock(&client.tools).push(tool("added", object()));
    client.list_fails.store(true, Ordering::SeqCst);
    client.list_delay_ms.store(80, Ordering::SeqCst);
    sink(ClientEvent::ToolsChanged);
    assert!(until(|| lock(&hub.inner.state).slots["srv"].relisting).await);
    assert!(hub.ready_tools().is_err());
    assert_eq!(
        hub.checked_client_now("srv", Some(&old))
            .err()
            .unwrap()
            .code(),
        "mcp_not_ready"
    );
    assert_eq!(
        hub.offered("srv", "t").err().unwrap().code(),
        "mcp_not_ready"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        names(&hub),
        ["mcp__srv__t"],
        "the old list stays when listing fails"
    );
    assert_eq!(hub.server_status("srv").unwrap().state, ServerState::Ready);
    // A fresh handle obtained from the retained, stale list must not make a call either.
    let retained = revision(&hub, "t");
    assert_eq!(
        hub.checked_client_now("srv", Some(&retained))
            .err()
            .unwrap()
            .code(),
        "mcp_not_ready"
    );
    assert!(hub.ready_tools().is_err());
    assert_eq!(
        hub.offered("srv", "t").err().unwrap().code(),
        "mcp_not_ready"
    );

    client.list_fails.store(false, Ordering::SeqCst);
    client.list_delay_ms.store(0, Ordering::SeqCst);
    sink(ClientEvent::ToolsChanged);
    assert!(until(|| names(&hub) == ["mcp__srv__added", "mcp__srv__t"]).await);
    assert!(
        hub.checked_client_now("srv", Some(&revision(&hub, "t")))
            .is_ok()
    );
    assert!(hub.ready_tools().is_ok());
    assert!(hub.offered("srv", "t").is_ok());
    assert_eq!(
        hub.checked_client_now("srv", Some(&old))
            .err()
            .unwrap()
            .code(),
        "mcp_not_ready"
    );

    lock(&client.tools).clear();
    sink(ClientEvent::ToolsChanged);
    assert!(until(|| names(&hub).is_empty()).await);
    assert_eq!(hub.server_status("srv").unwrap().state, ServerState::Ready);
}

#[tokio::test]
async fn a_storm_of_list_changes_is_coalesced_and_the_last_change_still_lands() {
    let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&scripted, &dir);
    hub.start().await;
    let client = scripted.client("srv");
    let sink = scripted.sink("srv", 0);
    client.list_delay_ms.store(40, Ordering::SeqCst);
    let before = client.lists.load(Ordering::SeqCst);

    // A server that announces a change five hundred times in a row.
    lock(&client.tools).push(tool("added", object()));
    for _ in 0..500 {
        sink(ClientEvent::ToolsChanged);
    }
    assert!(until(|| names(&hub) == ["mcp__srv__added", "mcp__srv__t"]).await);
    tokio::time::sleep(Duration::from_millis(400)).await;
    let listings = client.lists.load(Ordering::SeqCst) - before;
    assert!(
        listings <= 3,
        "500 announcements caused {listings} tools/list requests"
    );

    // A change announced while a listing is under way is not lost.
    let before = client.lists.load(Ordering::SeqCst);
    sink(ClientEvent::ToolsChanged);
    assert!(until(|| client.lists.load(Ordering::SeqCst) > before).await);
    lock(&client.tools).push(tool("late", object()));
    sink(ClientEvent::ToolsChanged);
    assert!(
        until(|| names(&hub) == ["mcp__srv__added", "mcp__srv__late", "mcp__srv__t"]).await,
        "{:?}",
        names(&hub)
    );
}

#[tokio::test(flavor = "current_thread")]
async fn change_or_close_events_immediately_block_stale_catalog_access() {
    for closed in [false, true] {
        let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        hub.start().await;
        assert!(hub.ready_tools().is_ok());
        let event = if closed {
            ClientEvent::Closed {
                detail: "connection ended".into(),
            }
        } else {
            ClientEvent::ToolsChanged
        };
        // This current-thread runtime cannot poll the follow-up task until we yield.
        (scripted.sink("srv", 0))(event);
        assert!(hub.ready_tools().is_err(), "stale catalog remained ready");
        assert!(
            hub.offered("srv", "t").is_err(),
            "stale tool remained callable"
        );
        if closed {
            assert!(until(|| hub.server_status("srv").unwrap().state == ServerState::Failed).await);
        } else {
            assert!(until(|| hub.ready_tools().is_ok()).await);
        }
        hub.shutdown().await;
    }
}

#[tokio::test]
async fn a_list_change_announced_while_the_server_is_starting_is_not_lost() {
    let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
    scripted.list_delay_ms.store(150, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let hub = Hub::new(options(&scripted, &dir).with_startup_timeout(Duration::from_secs(20)));
    let starting = tokio::spawn({
        let hub = hub.clone();
        async move { hub.start().await }
    });
    // Connected, and the first listing is under way: its answer is already decided.
    assert!(until(|| connections(&scripted, "srv") == 1).await);
    let client = scripted.client("srv");
    assert!(until(|| client.lists.load(Ordering::SeqCst) == 1).await);
    assert_eq!(
        hub.server_status("srv").unwrap().state,
        ServerState::Starting
    );

    // The server adds a tool and says so before the hub has finished starting it.
    lock(&client.tools).push(tool("late", object()));
    (scripted.sink("srv", 0))(ClientEvent::ToolsChanged);
    starting.await.unwrap();
    assert_eq!(hub.server_status("srv").unwrap().state, ServerState::Ready);
    assert!(
        until(|| names(&hub) == ["mcp__srv__late", "mcp__srv__t"]).await,
        "the announcement was dropped: {:?}",
        names(&hub)
    );
}
