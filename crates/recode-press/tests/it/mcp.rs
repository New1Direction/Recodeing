//! The MCP server, driven by a real rmcp client over an in-memory pipe.

use recode_press::Press;
use recode_press::contract;
use recode_press::mcp::PressMcp;
use rmcp::ServiceExt;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ClientCapabilities, ClientConfig,
    Implementation,
};
use rmcp::service::{RoleClient, RunningService};
use serde_json::{Value, json};
use std::sync::Arc;
use tempfile::TempDir;

async fn connect(press: Arc<Press>, client_name: &str) -> RunningService<RoleClient, ClientConfig> {
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let running = PressMcp::new(press)
            .serve(server_io)
            .await
            .expect("the server starts");
        let _ = running.waiting().await;
    });
    let info = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new(client_name, "1.0"),
    );
    info.serve(client_io).await.expect("the client connects")
}

async fn call(
    client: &RunningService<RoleClient, ClientConfig>,
    name: &str,
    args: Value,
) -> CallToolResult {
    let Value::Object(arguments) = args else {
        panic!("arguments are an object")
    };
    let mut params = CallToolRequestParams::new(name.to_owned());
    params.arguments = Some(arguments);
    match client
        .call_tool_once(params)
        .await
        .expect("a tools/call answer")
    {
        CallToolResponse::Complete(result) => result,
        other => panic!("expected a complete result, got {other:?}"),
    }
}

fn text_of(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| c.as_text())
        .map(|t| t.text.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_the_seven_tools() {
    let data = TempDir::new().unwrap();
    let client = connect(Arc::new(Press::open(data.path()).unwrap()), "test-agent").await;
    let tools = client.list_all_tools().await.unwrap();
    let names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    let want: Vec<String> = contract::tool_defs()
        .iter()
        .map(|d| d.name.to_owned())
        .collect();
    assert_eq!(names, want);
    for tool in &tools {
        assert_eq!(
            tool.input_schema.get("type"),
            Some(&json!("object")),
            "{}",
            tool.name
        );
    }
    let read = tools.iter().find(|t| t.name == "read_pressing").unwrap();
    assert_eq!(
        read.annotations.as_ref().and_then(|a| a.read_only_hint),
        Some(true)
    );
    let info = client.peer_info().expect("server info");
    let server = info.server_info.as_ref().map(|i| i.name.as_str());
    assert_eq!(server, Some("recode-pressings"));
    assert!(
        info.instructions
            .as_deref()
            .unwrap_or("")
            .contains("pressing_guide")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn publish_through_mcp_records_the_client_name_as_author() {
    let data = TempDir::new().unwrap();
    let press = Arc::new(Press::open(data.path()).unwrap());
    let client = connect(press.clone(), "test-agent").await;
    let result = call(
        &client,
        "publish_pressing",
        json!({"title": "From MCP", "content": "<!DOCTYPE html><p>hi</p>"}),
    )
    .await;
    assert_ne!(result.is_error, Some(true), "{}", text_of(&result));
    let published: Value = serde_json::from_str(&text_of(&result)).unwrap();
    let id = recode_press::PressingId::parse(published["id"].as_str().unwrap()).unwrap();
    assert_eq!(press.get(&id).unwrap().versions[0].author, "test-agent");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_call_is_an_error_result_not_a_protocol_error() {
    let data = TempDir::new().unwrap();
    let client = connect(Arc::new(Press::open(data.path()).unwrap()), "test-agent").await;
    let bad_id = call(&client, "get_pressing", json!({"id": "nope"})).await;
    assert_eq!(bad_id.is_error, Some(true));
    assert!(
        text_of(&bad_id).contains("not a pressing id"),
        "{}",
        text_of(&bad_id)
    );
    let unknown = call(&client, "publish_artifact", json!({})).await;
    assert_eq!(unknown.is_error, Some(true));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_odd_client_name_still_publishes() {
    let data = TempDir::new().unwrap();
    let press = Arc::new(Press::open(data.path()).unwrap());
    let client = connect(press.clone(), "two\nlines").await;
    let result = call(
        &client,
        "publish_pressing",
        json!({"title": "Odd", "content": "<!DOCTYPE html><p>hi</p>"}),
    )
    .await;
    assert_ne!(result.is_error, Some(true), "{}", text_of(&result));
}

/// Send one JSON-RPC line and read lines until the answer to `id` arrives.
async fn exchange<R, W>(reader: &mut R, writer: &mut W, message: Value, id: i64) -> Value
where
    R: tokio::io::AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut line = serde_json::to_string(&message).unwrap();
    line.push('\n');
    writer.write_all(line.as_bytes()).await.unwrap();
    writer.flush().await.unwrap();
    loop {
        let mut answer = String::new();
        assert_ne!(
            reader.read_line(&mut answer).await.unwrap(),
            0,
            "the server hung up"
        );
        let answer: Value = serde_json::from_str(&answer).unwrap();
        if answer["id"] == json!(id) {
            return answer;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stateless_client_is_named_from_each_request() {
    // Codex 0.174 speaks MCP 2026-07-28: no initialize; the client's name rides in every
    // request's _meta. These are the lines it sent, captured from a real run.
    let data = TempDir::new().unwrap();
    let press = Arc::new(Press::open(data.path()).unwrap());
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let server_press = press.clone();
    tokio::spawn(async move {
        if let Ok(running) = PressMcp::new(server_press).serve(server_io).await {
            let _ = running.waiting().await;
        }
    });
    let (read_half, mut writer) = tokio::io::split(client_io);
    let mut reader = tokio::io::BufReader::new(read_half);
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "codex-mcp-client", "title": "Codex", "version": "0.174.0"},
        "io.modelcontextprotocol/clientCapabilities": {"elicitation": {"form": {}, "url": {}}}
    });
    let discover =
        json!({"jsonrpc": "2.0", "id": 0, "method": "server/discover", "params": {"_meta": meta}});
    let found = exchange(&mut reader, &mut writer, discover, 0).await;
    assert!(found.get("result").is_some(), "{found}");
    let publish = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "_meta": meta,
        "name": "publish_pressing",
        "arguments": {"title": "From Codex", "content": "<!DOCTYPE html><p>hi</p>"}
    }});
    let answer = exchange(&mut reader, &mut writer, publish, 1).await;
    let text = answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    let published: Value = serde_json::from_str(text).unwrap_or_else(|_| panic!("{answer}"));
    let id = recode_press::PressingId::parse(published["id"].as_str().unwrap()).unwrap();
    assert_eq!(
        press.get(&id).unwrap().versions[0].author,
        "codex-mcp-client"
    );
}
