//! Generic MCP stdio tool-server host built on `rmcp`, keeping SDK types isolated here.

use rmcp::model::{
    CallToolRequestMethod, CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock,
    Implementation, InitializeResult, ListToolsResult, PaginatedRequestParams, ServerCapabilities,
    Tool, ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::transport::IntoTransport;
use rmcp::{ErrorData as McpError, ServerHandler, ServiceExt};
use serde_json::Value;
use std::borrow::Cow;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};

/// Server identity advertised during MCP `initialize`.
#[derive(Clone, Debug)]
pub struct ServerMeta {
    pub name: String,
    pub version: String,
    pub instructions: Option<String>,
}

/// Declarative definition of one MCP tool exposed by [`McpToolRouter`].
#[derive(Clone, Debug)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
}

/// Result returned by [`McpToolRouter::call`].
#[derive(Clone, Debug)]
pub struct ToolResponse {
    pub text: String,
    pub is_error: bool,
}

impl ToolResponse {
    /// Successful text response.
    pub fn ok_text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
        }
    }

    /// Successful pretty-printed JSON response.
    pub fn ok_json(value: &Value) -> Self {
        match serde_json::to_string_pretty(value) {
            Ok(text) => Self::ok_text(text),
            Err(err) => Self::err(format!("failed to serialize tool response: {err}")),
        }
    }

    /// Tool-level error visible to the calling agent.
    pub fn err(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }
}

/// Asynchronous dispatcher for MCP `tools/list` and `tools/call`.
pub trait McpToolRouter: Send + Sync + 'static {
    fn tools(&self) -> Vec<ToolDef>;
    fn call<'a>(
        &'a self,
        name: &'a str,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolResponse> + Send + 'a>>;
}

struct RouterHandler {
    meta: ServerMeta,
    router: Arc<dyn McpToolRouter>,
}

impl ServerHandler for RouterHandler {
    fn get_info(&self) -> InitializeResult {
        let mut info = InitializeResult::new(ServerCapabilities::builder().enable_tools().build());
        info.server_info = Implementation::new(self.meta.name.clone(), self.meta.version.clone());
        info.instructions = self.meta.instructions.clone();
        info
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let tools = self
            .router
            .tools()
            .into_iter()
            .map(|def| {
                let schema = def.input_schema.as_object().cloned().unwrap_or_default();
                let mut tool = Tool::new(
                    Cow::Owned(def.name),
                    Cow::Owned(def.description),
                    Arc::new(schema),
                );
                tool.annotations = Some(ToolAnnotations::new().read_only(def.read_only));
                tool
            })
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let known = self
            .router
            .tools()
            .into_iter()
            .any(|t| t.name == request.name.as_ref());
        if !known {
            return Err(McpError::method_not_found::<CallToolRequestMethod>());
        }
        let args = request
            .arguments
            .map(Value::Object)
            .unwrap_or_else(|| Value::Object(Default::default()));
        let resp = self.router.call(request.name.as_ref(), args).await;
        let block = ContentBlock::text(resp.text);
        let result = if resp.is_error {
            CallToolResult::error(vec![block])
        } else {
            CallToolResult::success(vec![block])
        };
        Ok(CallToolResponse::from(result))
    }
}

/// Serve `router` over process standard input/output until the client closes stdin.
pub async fn serve_stdio(meta: ServerMeta, router: Arc<dyn McpToolRouter>) -> Result<(), String> {
    let handler = RouterHandler { meta, router };
    let running = handler
        .serve(rmcp::transport::io::stdio())
        .await
        .map_err(|err| format!("MCP stdio server failed to start: {err}"))?;
    running
        .waiting()
        .await
        .map_err(|err| format!("MCP stdio server error: {err}"))?;
    Ok(())
}

/// Serve `router` over any bidirectional AsyncRead/AsyncWrite transport (useful for tests/pipes).
pub async fn serve_transport<T, E, A>(
    meta: ServerMeta,
    router: Arc<dyn McpToolRouter>,
    transport: T,
) -> Result<(), String>
where
    T: IntoTransport<RoleServer, E, A>,
    E: std::error::Error + Send + Sync + 'static,
{
    let handler = RouterHandler { meta, router };
    let running = handler
        .serve(transport)
        .await
        .map_err(|err| format!("MCP server failed to start: {err}"))?;
    running
        .waiting()
        .await
        .map_err(|err| format!("MCP server error: {err}"))?;
    Ok(())
}

/// Serve `router` over raw split async streams (`(reader, writer)`), writing newline-delimited JSON-RPC.
pub async fn serve_streams<R, W>(
    meta: ServerMeta,
    router: Arc<dyn McpToolRouter>,
    read: R,
    write: W,
) -> Result<(), String>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_transport(meta, router, (read, write)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    struct EchoRouter;

    impl McpToolRouter for EchoRouter {
        fn tools(&self) -> Vec<ToolDef> {
            vec![ToolDef {
                name: "ping".into(),
                description: "Echo a greeting".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": { "msg": { "type": "string" } },
                    "required": ["msg"]
                }),
                read_only: true,
            }]
        }

        fn call<'a>(
            &'a self,
            name: &'a str,
            arguments: Value,
        ) -> Pin<Box<dyn Future<Output = ToolResponse> + Send + 'a>> {
            Box::pin(async move {
                assert_eq!(name, "ping");
                let msg = arguments
                    .get("msg")
                    .and_then(Value::as_str)
                    .unwrap_or("world");
                ToolResponse::ok_json(&json!({ "pong": msg }))
            })
        }
    }

    #[tokio::test]
    async fn serve_streams_handles_initialize_list_and_call() {
        let (client_read, server_write) = tokio::io::duplex(16 * 1024);
        let (server_read, mut client_write) = tokio::io::duplex(16 * 1024);

        let meta = ServerMeta {
            name: "recode-test".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            instructions: Some("test router".into()),
        };
        let server_task = tokio::spawn(serve_streams(
            meta,
            Arc::new(EchoRouter),
            server_read,
            server_write,
        ));

        let mut lines = BufReader::new(client_read).lines();

        // 1. initialize
        let init_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "1.0" }
            }
        });
        client_write
            .write_all(format!("{init_req}\n").as_bytes())
            .await
            .unwrap();
        let init_resp: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(init_resp["id"], 1);
        assert_eq!(init_resp["result"]["serverInfo"]["name"], "recode-test");

        // 2. notifications/initialized
        client_write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await
            .unwrap();

        // 3. tools/list
        client_write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{}}\n")
            .await
            .unwrap();
        let list_resp: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(list_resp["id"], 2);
        assert_eq!(list_resp["result"]["tools"][0]["name"], "ping");

        // 4. tools/call
        let call_req = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "ping", "arguments": { "msg": "recode" } }
        });
        client_write
            .write_all(format!("{call_req}\n").as_bytes())
            .await
            .unwrap();
        let call_resp: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(call_resp["id"], 3);
        let text = call_resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("\"pong\": \"recode\""), "{text}");

        drop(client_write);
        server_task.await.unwrap().unwrap();
    }
}
