//! `recode press mcp`: the seven tools of `recode-pressing@v1` as an MCP server over stdio, for
//! any agent that speaks MCP (Claude Code, Codex, Amp and others).
//!
//! The handler is written by hand rather than with rmcp's macros, so the tool list and schemas
//! come only from `contract::tool_defs()`: the same definitions Recodeing's own agent sees.

use crate::contract::{self, ToolEffect};
use crate::{Press, PressError, ops};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    InitializeResult, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
    Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler, ServiceExt};
use serde_json::Value;
use std::sync::Arc;

const NAME: &str = "recode-pressings";
const UNKNOWN_CLIENT: &str = "an MCP client";
const MAX_AUTHOR_CHARS: usize = 60;
const INSTRUCTIONS: &str = "Publish web pages for the person as pressings: pages that stay on \
     their Mac, keep every version, and open in Recodeing's Pressings gallery. Call \
     pressing_guide before writing your first page; it says what a page may load and how it is \
     sandboxed. Give the person the url.local link from a publish result.";

/// The MCP server.
pub struct PressMcp {
    press: Arc<Press>,
}

impl PressMcp {
    pub fn new(press: Arc<Press>) -> PressMcp {
        PressMcp { press }
    }
}

/// Serve MCP on stdin and stdout until the client hangs up.
pub async fn serve_stdio(press: Arc<Press>) -> Result<(), PressError> {
    let running = PressMcp::new(press)
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|e| PressError::Server(format!("MCP start-up failed: {e}")))?;
    running
        .waiting()
        .await
        .map_err(|e| PressError::Server(format!("MCP server failed: {e}")))?;
    Ok(())
}

fn tools() -> Vec<Tool> {
    contract::tool_defs()
        .into_iter()
        .map(|def| {
            let schema = match def.input_schema {
                Value::Object(map) => map,
                _ => serde_json::Map::new(),
            };
            let annotations = match def.effect {
                ToolEffect::ReadOnly => ToolAnnotations::new().read_only(true),
                ToolEffect::Idempotent => ToolAnnotations::new().read_only(false).idempotent(true),
                ToolEffect::NonIdempotent => {
                    ToolAnnotations::new().read_only(false).idempotent(false)
                }
            };
            let annotations = annotations.destructive(false).open_world(false);
            Tool::new(def.name, def.description, Arc::new(schema)).with_annotations(annotations)
        })
        .collect()
}

/// The client's name, as the author of the versions it makes: one line, at most 60 characters.
fn author_of(context: &RequestContext<RoleServer>) -> String {
    // `client_info` reads the request's own `_meta` first (stateless MCP, as Codex speaks it,
    // has no initialize) and falls back to the name the client gave at initialize.
    let name = context
        .client_info()
        .map(|info| info.name)
        .unwrap_or_default();
    let line: String = name
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_AUTHOR_CHARS)
        .collect();
    if line.trim().is_empty() {
        UNKNOWN_CLIENT.to_owned()
    } else {
        line.trim().to_owned()
    }
}

impl ServerHandler for PressMcp {
    fn get_info(&self) -> ServerConfig {
        InitializeResult::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(NAME, env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let author = author_of(&context);
        let name = request.name.to_string();
        let input = Value::Object(request.arguments.unwrap_or_default());
        let press = self.press.clone();
        let outcome =
            tokio::task::spawn_blocking(move || ops::call(&press, &name, input, &author)).await;
        let result = match outcome {
            Ok(Ok(value)) => {
                let text =
                    serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
                CallToolResult::success(vec![ContentBlock::text(text)])
            }
            Ok(Err(error)) => CallToolResult::error(vec![ContentBlock::text(error.0)]),
            Err(join) => {
                return Err(McpError::internal_error(
                    format!("the tool call failed: {join}"),
                    None,
                ));
            }
        };
        Ok(result.into())
    }
}
