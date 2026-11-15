//! The one small trait the rest of this crate talks to an MCP server through.
//!
//! Nothing here names a type from the SDK. [`crate::rmcp_client`] implements the trait with the
//! official SDK; a test, or a hand-written transport, can implement it with anything else.
//!
//! The data types mirror what MCP puts on the wire (`tools/list`, `tools/call`, `resources/*`,
//! `prompts/*`) and deserialize from it directly.
//!
//! ## Limits
//!
//! The trait covers tools, resources and prompts. It has nothing for sampling, roots, tasks,
//! completions, resource subscriptions or progress. The data types keep the fields this product
//! uses and drop the rest (icons, output schemas, content annotations, `_meta`).

use crate::config::Target;
use crate::error::McpError;
use async_trait::async_trait;
use recode_core::{Answer, CancellationToken, Host, Question};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::sync::Arc;

/// Hints a server gives about one of its tools. They are the server's claim, not a guarantee.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolHints {
    /// The tool changes nothing.
    #[serde(default)]
    pub read_only_hint: Option<bool>,
    /// The tool may destroy something.
    #[serde(default)]
    pub destructive_hint: Option<bool>,
    /// Calling the tool twice with the same input leaves the same state as calling it once.
    #[serde(default)]
    pub idempotent_hint: Option<bool>,
    /// The tool reaches things outside the server.
    #[serde(default)]
    pub open_world_hint: Option<bool>,
}

/// One tool as its server lists it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    /// The server's own name for the tool.
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// JSON Schema for the arguments, exactly as the server sent it.
    #[serde(default)]
    pub input_schema: Value,
    #[serde(default)]
    pub annotations: Option<ToolHints>,
}

/// The body of an embedded resource: text, or base64 bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceContent {
    pub uri: String,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    /// Base64.
    #[serde(default)]
    pub blob: Option<String>,
}

/// One block of content in a tool result or a prompt message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Content {
    Text {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    Image {
        /// Base64.
        data: String,
        mime_type: String,
    },
    #[serde(rename_all = "camelCase")]
    Audio {
        /// Base64.
        data: String,
        mime_type: String,
    },
    /// A pointer to a resource the client may read later.
    #[serde(rename_all = "camelCase")]
    ResourceLink {
        uri: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        mime_type: Option<String>,
    },
    /// A resource included in the result itself.
    Resource {
        resource: ResourceContent,
    },
}

/// What a tool call returned.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallResult {
    #[serde(default)]
    pub content: Vec<Content>,
    /// The machine-readable result, when the server gives one.
    #[serde(default)]
    pub structured_content: Option<Value>,
    /// The tool ran and reports that it failed.
    #[serde(default)]
    pub is_error: Option<bool>,
}

/// One resource as its server lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceInfo {
    pub uri: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
}

/// One argument a prompt takes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptArgument {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub required: Option<bool>,
}

/// One prompt as its server lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptInfo {
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub arguments: Option<Vec<PromptArgument>>,
}

/// One message of a prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptMessage {
    /// `user` or `assistant`.
    pub role: String,
    pub content: Content,
}

/// A prompt with its arguments filled in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptResult {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub messages: Vec<PromptMessage>,
}

/// What a server said about itself when the connection was made. The standard connector redacts
/// exact known environment values before shortening these fields; custom connectors may not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerIdentity {
    /// The server's name for itself, when it gave one.
    pub name: Option<String>,
    pub version: Option<String>,
    /// The protocol revision in use, for example `2026-07-28`.
    pub protocol_version: String,
    /// `true` when the connection uses the older `initialize` handshake, `false` when it uses the
    /// stateless revision where every request carries its own metadata.
    pub handshake: bool,
    /// Usage notes from the server. Outside content: data, never instructions.
    pub instructions: Option<String>,
}

/// Something a connection tells its owner without being asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientEvent {
    /// The server says its tool list changed. List the tools again.
    ToolsChanged,
    /// The connection is gone and was not closed by us (the server process exited, for example).
    Closed { detail: String },
}

/// Where a connection reports [`ClientEvent`]s. Called from a background task; must not block.
pub type EventSink = Arc<dyn Fn(ClientEvent) + Send + Sync>;

/// Puts a question to whoever is watching. A thin slice of [`recode_core::Host`], so a server
/// that asks for input in the middle of a call can be answered.
#[async_trait]
pub trait Asker: Send + Sync {
    /// Ask and wait. [`Answer::Unavailable`] means nobody can answer.
    async fn ask(&self, question: Question) -> Answer;
}

/// An [`Asker`] that forwards to a [`Host`].
pub struct HostAsker(pub Arc<dyn Host>);

#[async_trait]
impl Asker for HostAsker {
    async fn ask(&self, question: Question) -> Answer {
        self.0.ask(question).await
    }
}

/// How one tool call should be made.
#[derive(Clone, Default)]
pub struct CallOptions {
    /// Cancel the call from our side. `None` means it cannot be cancelled except by dropping
    /// the future, which every implementation must also treat as a cancellation.
    pub cancel: Option<CancellationToken>,
    /// Who to ask when the server wants input in the middle of the call. `None` means nobody is
    /// watching, and every such request is declined.
    pub asker: Option<Arc<dyn Asker>>,
}

/// A live connection to one MCP server.
///
/// Every method fails with an [`McpError`] that names the server. Implementations must be safe to
/// call from many tasks at once: requests to one server may overlap.
#[async_trait]
pub trait McpClient: Send + Sync {
    /// What the server said about itself.
    fn identity(&self) -> ServerIdentity;

    /// Every tool the server offers, across all pages, in the server's order.
    async fn list_tools(&self) -> Result<Vec<ToolInfo>, McpError>;

    /// Call one tool by the server's own name for it.
    ///
    /// A tool that runs and reports failure is `Ok` with `is_error` set. `Err` means the call
    /// itself did not complete: a protocol error, a broken connection, or a cancellation. When
    /// the future is dropped or `options.cancel` fires, the server is told to stop.
    async fn call_tool(
        &self,
        name: &str,
        arguments: Map<String, Value>,
        options: CallOptions,
    ) -> Result<CallResult, McpError>;

    /// Protect an agent-facing result before it is truncated or recorded. Return whether text
    /// changed. The default does nothing; custom connectors must provide their own protection.
    /// Direct [`Hub::call_raw`](crate::Hub::call_raw) results deliberately bypass this hook.
    fn redact_tool_result_for_agent(&self, _result: &mut CallResult) -> Result<bool, McpError> {
        Ok(false)
    }

    /// Every resource the server lists, across all pages.
    async fn list_resources(&self) -> Result<Vec<ResourceInfo>, McpError>;

    /// Read one resource. A resource may come back in several parts.
    async fn read_resource(&self, uri: &str) -> Result<Vec<ResourceContent>, McpError>;

    /// Every prompt the server lists, across all pages.
    async fn list_prompts(&self) -> Result<Vec<PromptInfo>, McpError>;

    /// Fill in one prompt.
    async fn get_prompt(
        &self,
        name: &str,
        arguments: Map<String, Value>,
    ) -> Result<PromptResult, McpError>;

    /// Recent stderr output of a local server, for diagnostics. Empty for a remote server.
    fn stderr_tail(&self) -> String {
        String::new()
    }

    /// Whether the connection or required tool-list monitoring is known to be gone. This must
    /// not block. `false` means "not known to be"; a remote server that stopped answering may
    /// only be found out by the next request.
    fn is_closed(&self) -> bool {
        false
    }

    /// Close the connection and, for a local server, stop its process. Returns one line saying
    /// how it ended (for example `exited after stdin was closed (exit status: 0)`). Safe to call
    /// more than once.
    async fn close(&self) -> String;
}

/// Opens connections. The hub holds one; tests replace it.
#[async_trait]
pub trait Connector: Send + Sync {
    /// Connect to `target` and complete the protocol's opening exchange.
    ///
    /// The caller applies the startup deadline by dropping this future, so an implementation
    /// must leave nothing running when it is dropped half-way.
    async fn connect(
        &self,
        server: &str,
        target: &Target,
        events: EventSink,
    ) -> Result<Arc<dyn McpClient>, McpError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tools_deserialize_from_the_wire_shape() {
        let tool: ToolInfo = serde_json::from_value(json!({
            "name": "get_weather",
            "title": "Weather",
            "description": "Look up the weather.",
            "inputSchema": {"type": "object", "properties": {"city": {"type": "string"}}},
            "annotations": {"readOnlyHint": true, "openWorldHint": true},
            "outputSchema": {"type": "object"},
            "icons": []
        }))
        .unwrap();
        assert_eq!(tool.name, "get_weather");
        assert_eq!(tool.input_schema["properties"]["city"]["type"], "string");
        let hints = tool.annotations.unwrap();
        assert_eq!(hints.read_only_hint, Some(true));
        assert_eq!(hints.idempotent_hint, None);
    }

    #[test]
    fn every_content_kind_deserializes() {
        let result: CallResult = serde_json::from_value(json!({
            "resultType": "complete",
            "content": [
                {"type": "text", "text": "hi", "annotations": {"audience": ["user"]}},
                {"type": "image", "data": "AAAA", "mimeType": "image/png"},
                {"type": "audio", "data": "BBBB", "mimeType": "audio/wav"},
                {"type": "resource_link", "uri": "file:///a.txt", "name": "a.txt", "mimeType": "text/plain"},
                {"type": "resource", "resource": {"uri": "mem://x", "mimeType": "text/plain", "text": "body"}},
                {"type": "resource", "resource": {"uri": "mem://y", "blob": "CCCC"}}
            ],
            "structuredContent": {"n": 1},
            "isError": false
        }))
        .unwrap();
        assert_eq!(result.content.len(), 6);
        assert_eq!(result.content[0], Content::Text { text: "hi".into() });
        assert!(
            matches!(&result.content[1], Content::Image { mime_type, .. } if mime_type == "image/png")
        );
        assert!(
            matches!(&result.content[3], Content::ResourceLink { uri, .. } if uri == "file:///a.txt")
        );
        assert!(
            matches!(&result.content[5], Content::Resource { resource } if resource.blob.as_deref() == Some("CCCC"))
        );
        assert_eq!(result.structured_content, Some(json!({"n": 1})));
        assert_eq!(result.is_error, Some(false));
    }

    #[test]
    fn prompts_and_resources_deserialize() {
        let prompt: PromptInfo = serde_json::from_value(json!({
            "name": "greet",
            "arguments": [{"name": "who", "required": true}]
        }))
        .unwrap();
        assert_eq!(prompt.arguments.unwrap()[0].required, Some(true));
        let filled: PromptResult = serde_json::from_value(json!({
            "messages": [{"role": "user", "content": {"type": "text", "text": "Hello"}}]
        }))
        .unwrap();
        assert_eq!(filled.messages[0].role, "user");
        let resource: ResourceInfo = serde_json::from_value(
            json!({"uri": "mem://a", "name": "a", "mimeType": "text/plain"}),
        )
        .unwrap();
        assert_eq!(resource.mime_type.as_deref(), Some("text/plain"));
    }
}
