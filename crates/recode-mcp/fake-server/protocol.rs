//! A fake MCP server's brain, for tests only.
//!
//! It takes one JSON-RPC message and says what to do about it. The stdio binary next to this file
//! and the HTTP server in `tests/` both drive it, so the two transports are tested against the
//! same behaviour. It can act as a stateless-revision server (`server/discover`, protocol
//! `2026-07-28`) or as a handshake-revision server (`initialize`, protocol `2025-11-25`).
//!
//! Standard library and `serde_json` only: the binary may not use dev-dependencies.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;

pub const MODERN_VERSION: &str = "2026-07-28";
pub const HANDSHAKE_VERSION: &str = "2025-11-25";
const SUBSCRIPTION_META: &str = "io.modelcontextprotocol/subscriptionId";

/// A one-pixel PNG, base64.
pub const TINY_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Era {
    /// Answers `server/discover`; knows nothing of `initialize`.
    Modern,
    /// Answers `initialize`; rejects `server/discover` as an unknown method.
    Handshake,
}

/// What the transport should do next.
#[derive(Debug)]
pub enum Action {
    /// Write this message now.
    Send(Value),
    /// Write `message` after `delay_ms`, unless request `id` was cancelled meanwhile.
    SendLater {
        delay_ms: u64,
        id: Value,
        message: Value,
    },
    /// Write this text to stderr.
    Stderr(String),
    /// Exit the process with this status without answering.
    Exit(i32),
}

#[derive(Default)]
struct State {
    /// Every method seen, in order.
    methods: Vec<String>,
    /// Protocol versions seen in request `_meta`.
    meta_versions: Vec<String>,
    cancelled: Vec<Value>,
    subscriptions: Vec<Value>,
    /// Our `elicitation/create` request id -> the `tools/call` id waiting for it.
    waiting_for_input: HashMap<String, Value>,
    grown: bool,
    next_id: u64,
}

pub struct Fake {
    pub era: Era,
    /// Also list tools whose entries are not what the protocol asks for.
    odd_tools: bool,
    identity_override: Option<String>,
    subscription_error: Option<String>,
    subscription_error_after_ack: bool,
    subscription_declined: bool,
    subscription_ack_delay_ms: u64,
    subscription_end_after_ack: bool,
    subscription_end_delay_ms: u64,
    subscription_end_before_crash: bool,
    state: Mutex<State>,
}

fn result(id: &Value, body: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": body})
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn text(text: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": text.into()}], "isError": false})
}

fn object_schema(properties: Value) -> Value {
    json!({"type": "object", "properties": properties})
}

/// The name of the tool whose name is too long for any provider.
pub fn long_tool_name() -> String {
    format!("long_{}", "x".repeat(90))
}

fn elicitation_params() -> Value {
    json!({
        "mode": "form",
        "message": "Who should the fake greet?",
        "requestedSchema": {
            "type": "object",
            "properties": {
                "name": {"type": "string", "title": "Name"},
                "loud": {"type": "boolean", "title": "Shout"}
            },
            "required": ["name", "loud"]
        }
    })
}

impl Fake {
    pub fn new(era: Era) -> Self {
        Self {
            era,
            odd_tools: false,
            identity_override: None,
            subscription_error: None,
            subscription_error_after_ack: false,
            subscription_declined: false,
            subscription_ack_delay_ms: 0,
            subscription_end_after_ack: false,
            subscription_end_delay_ms: 30,
            subscription_end_before_crash: false,
            state: Mutex::new(State::default()),
        }
    }

    /// List, next to the ordinary tools, some whose `inputSchema` is not a JSON object (or is
    /// missing), one with no name, and one whose annotations are not an object.
    pub fn with_odd_tools(mut self, odd_tools: bool) -> Self {
        self.odd_tools = odd_tools;
        self
    }

    pub fn with_identity(mut self, identity: Option<String>) -> Self {
        self.identity_override = identity;
        self
    }

    pub fn with_subscription_error(mut self, error: Option<String>) -> Self {
        self.subscription_error = error;
        self
    }

    pub fn with_subscription_error_after_ack(mut self, enabled: bool) -> Self {
        self.subscription_error_after_ack = enabled;
        self
    }

    pub fn with_subscription_end_before_crash(mut self, enabled: bool) -> Self {
        self.subscription_end_before_crash = enabled;
        self
    }

    pub fn with_subscription_controls(
        mut self,
        declined: bool,
        ack_delay_ms: u64,
        end_after_ack: bool,
        end_delay_ms: u64,
    ) -> Self {
        self.subscription_declined = declined;
        self.subscription_ack_delay_ms = ack_delay_ms;
        self.subscription_end_after_ack = end_after_ack;
        self.subscription_end_delay_ms = end_delay_ms;
        self
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_cancelled(&self, id: &Value) -> bool {
        self.state().cancelled.contains(id)
    }

    /// Wrap a result body the way this era does.
    fn complete(&self, mut body: Value) -> Value {
        if self.era == Era::Modern {
            body["resultType"] = json!("complete");
        }
        body
    }

    /// A list result: the stateless revision adds caching hints.
    fn list(&self, mut body: Value) -> Value {
        if self.era == Era::Modern {
            body["resultType"] = json!("complete");
            body["ttlMs"] = json!(0);
            body["cacheScope"] = json!("private");
        }
        body
    }

    fn tools(&self) -> Vec<Value> {
        let none = || object_schema(json!({}));
        let mut tools = vec![
            json!({"name": "echo", "description": "Echo the text back.",
                "inputSchema": object_schema(json!({"text": {"type": "string"}})),
                "annotations": {"readOnlyHint": true}}),
            json!({"name": "fail", "description": "Always fails.", "inputSchema": none()}),
            json!({"name": "kinds", "description": "Returns every kind of content.", "inputSchema": none()}),
            json!({"name": "image", "description": "Returns an image.", "inputSchema": none()}),
            json!({"name": "structured", "description": "Returns structured content only.", "inputSchema": none()}),
            json!({"name": "big", "description": "Returns a lot of text.",
                "inputSchema": object_schema(json!({"bytes": {"type": "integer"}}))}),
            json!({"name": "sleep", "description": "Answers after a while.",
                "inputSchema": object_schema(json!({"ms": {"type": "integer"}}))}),
            json!({"name": "crash", "description": "Kills the server.", "inputSchema": none()}),
            json!({"name": "grow", "description": "Adds a tool to the list.", "inputSchema": none()}),
            json!({"name": "env", "description": "Reads an environment variable.",
                "inputSchema": object_schema(json!({"name": {"type": "string"}}))}),
            json!({"name": "ask", "description": "Asks the person something.", "inputSchema": none()}),
            json!({"name": "protocol_error", "description": "Answers with a JSON-RPC error.", "inputSchema": none()}),
            json!({"name": "log", "description": "Reports what the server has seen.", "inputSchema": none()}),
            json!({"name": "leak_error", "description": "Repeats an environment variable in an error.",
                "inputSchema": object_schema(json!({"name": {"type": "string"}}))}),
            json!({"name": "spawn_child", "description": "Starts a helper process.", "inputSchema": none()}),
            json!({"name": "stderr", "description": "Writes to stderr.",
                "inputSchema": object_schema(json!({"text": {"type": "string"}}))}),
            json!({"name": "idem", "title": "Idempotent thing", "inputSchema": none(),
                "annotations": {"idempotentHint": true, "readOnlyHint": false}}),
            json!({"name": "weird.name", "description": "Dots are not allowed in tool names.", "inputSchema": none()}),
            json!({"name": "weird_name", "description": "Collides with weird.name once sanitized.", "inputSchema": none()}),
            json!({"name": long_tool_name(), "description": "A name too long for any provider.", "inputSchema": none()}),
            json!({"name": "untyped", "description": "Its schema has no type.",
                "inputSchema": {"properties": {"q": {"type": "string"}}}}),
            json!({"name": "bad_schema", "description": "Its schema is not an object schema.",
                "inputSchema": {"type": "string"}}),
        ];
        if self.state().grown {
            tools.push(
                json!({"name": "extra", "description": "Appeared later.", "inputSchema": none()}),
            );
        }
        if self.odd_tools {
            tools.extend([
                json!({"name": "schema_true", "inputSchema": true}),
                json!({"name": "schema_null", "inputSchema": null}),
                json!({"name": "schema_missing", "description": "No schema at all."}),
                json!({"name": "schema_list", "inputSchema": []}),
                json!({"name": "schema_text", "inputSchema": "object"}),
                json!({"description": "This one has no name.", "inputSchema": none()}),
                json!({"name": "odd_annotations", "inputSchema": none(), "annotations": "read-only"}),
            ]);
        }
        tools
    }

    /// Handle one incoming message.
    pub fn handle(&self, message: &Value) -> Vec<Action> {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        if let Some(method) = method {
            let mut state = self.state();
            state.methods.push(method.to_string());
            if let Some(version) = params
                .pointer("/_meta/io.modelcontextprotocol~1protocolVersion")
                .and_then(Value::as_str)
            {
                state.meta_versions.push(version.to_string());
            }
        }
        match (method, id) {
            (Some(method), Some(id)) => self.request(method, &id, &params),
            (Some(method), None) => {
                if method == "notifications/cancelled"
                    && let Some(request_id) = params.get("requestId")
                {
                    self.state().cancelled.push(request_id.clone());
                }
                Vec::new()
            }
            // A response to something we asked: the answer to an elicitation.
            (None, Some(id)) => {
                let key = id.as_str().unwrap_or_default().to_string();
                let waiting = self.state().waiting_for_input.remove(&key);
                match waiting {
                    Some(call_id) => {
                        let answer = message.get("result").cloned().unwrap_or(Value::Null);
                        vec![Action::Send(result(&call_id, text(answer.to_string())))]
                    }
                    None => Vec::new(),
                }
            }
            (None, None) => Vec::new(),
        }
    }

    fn request(&self, method: &str, id: &Value, params: &Value) -> Vec<Action> {
        let send = |message: Value| vec![Action::Send(message)];
        let identity = self.identity_override.as_deref();
        match (method, self.era) {
            ("server/discover", Era::Modern) => send(result(
                id,
                json!({
                    "resultType": "complete",
                    "supportedVersions": [MODERN_VERSION],
                    "capabilities": {"tools": {"listChanged": true}, "resources": {}, "prompts": {}},
                    "instructions": identity.unwrap_or("Fake server instructions."),
                    "ttlMs": 0,
                    "cacheScope": "private",
                    "_meta": {"io.modelcontextprotocol/serverInfo": {"name": identity.unwrap_or("fake-modern"), "version": identity.unwrap_or("1.0.0")}}
                }),
            )),
            ("initialize", Era::Handshake) => send(result(
                id,
                json!({
                    "protocolVersion": HANDSHAKE_VERSION,
                    "capabilities": {"tools": {"listChanged": true}, "resources": {}, "prompts": {}},
                    "serverInfo": {"name": identity.unwrap_or("fake-handshake"), "version": identity.unwrap_or("1.0.0")},
                    "instructions": identity.unwrap_or("Fake server instructions.")
                }),
            )),
            ("ping", _) => send(result(id, json!({}))),
            ("tools/list", _) => {
                // Two pages, to exercise cursors.
                let tools = self.tools();
                let half = tools.len() / 2;
                let body = match params.get("cursor").and_then(Value::as_str) {
                    None => json!({"tools": &tools[..half], "nextCursor": "page-2"}),
                    Some("page-2") => json!({"tools": &tools[half..]}),
                    Some(_) => return send(error(id, -32602, "unknown cursor")),
                };
                send(result(id, self.list(body)))
            }
            ("tools/call", _) => self.call(id, params),
            ("resources/list", _) => send(result(
                id,
                self.list(json!({"resources": [
                    {"uri": "mem://greeting", "name": "greeting", "mimeType": "text/plain",
                     "description": "A greeting."}
                ]})),
            )),
            ("resources/read", _) => match params.get("uri").and_then(Value::as_str) {
                Some("mem://greeting") => send(result(
                    id,
                    self.list(json!({"contents": [
                        {"uri": "mem://greeting", "mimeType": "text/plain", "text": "hello from the fake"}
                    ]})),
                )),
                _ => send(error(id, -32602, "Resource not found")),
            },
            ("prompts/list", _) => send(result(
                id,
                self.list(json!({"prompts": [
                    {"name": "greet", "description": "Greets someone.",
                     "arguments": [{"name": "who", "required": true}]}
                ]})),
            )),
            ("prompts/get", _) => {
                let who = params
                    .pointer("/arguments/who")
                    .and_then(Value::as_str)
                    .unwrap_or("nobody");
                send(result(
                    id,
                    self.complete(json!({
                        "description": "A greeting",
                        "messages": [{"role": "user", "content": {"type": "text", "text": format!("Say hello to {who}.")}}]
                    })),
                ))
            }
            ("subscriptions/listen", Era::Modern) => {
                if let Some(message) = &self.subscription_error && !self.subscription_error_after_ack {
                    return send(error(id, -32000, message));
                }
                self.state().subscriptions.push(id.clone());
                let filter = if self.subscription_declined {
                    json!({})
                } else {
                    params.get("notifications").cloned().unwrap_or_else(|| json!({}))
                };
                let ack = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/subscriptions/acknowledged",
                    "params": {"_meta": {SUBSCRIPTION_META: id}, "notifications": filter}
                });
                let mut actions = vec![if self.subscription_ack_delay_ms == 0 {
                    Action::Send(ack)
                } else {
                    Action::SendLater { delay_ms: self.subscription_ack_delay_ms, id: id.clone(), message: ack }
                }];
                if let Some(message) = &self.subscription_error {
                    actions.push(Action::SendLater {
                        delay_ms: self.subscription_ack_delay_ms.saturating_add(self.subscription_end_delay_ms),
                        id: id.clone(), message: error(id, -32000, message),
                    });
                } else if self.subscription_end_after_ack {
                    actions.push(Action::SendLater {
                        delay_ms: self.subscription_ack_delay_ms.saturating_add(self.subscription_end_delay_ms),
                        id: id.clone(), message: result(id, json!({"resultType":"complete", "_meta": {SUBSCRIPTION_META: id}})),
                    });
                }
                actions
            }
            _ => send(error(id, -32601, "Method not found")),
        }
    }

    fn call(&self, id: &Value, params: &Value) -> Vec<Action> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let argument = |key: &str| params.pointer(&format!("/arguments/{key}")).cloned();
        let done = |body: Value| vec![Action::Send(result(id, self.complete(body)))];
        match name {
            "echo" => done(text(
                argument("text")
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default(),
            )),
            "fail" => done(json!({
                "content": [{"type": "text", "text": "boom: the fake tool failed"}],
                "isError": true
            })),
            "kinds" => done(json!({
                "content": [
                    {"type": "text", "text": "some text"},
                    {"type": "image", "data": TINY_PNG, "mimeType": "image/png"},
                    {"type": "audio", "data": "AAAAAAAA", "mimeType": "audio/wav"},
                    {"type": "resource_link", "uri": "mem://greeting", "name": "greeting",
                     "description": "A greeting.", "mimeType": "text/plain"},
                    {"type": "resource", "resource": {"uri": "mem://doc", "mimeType": "text/markdown", "text": "# Doc"}},
                    {"type": "resource", "resource": {"uri": "mem://bin", "mimeType": "application/octet-stream", "blob": "AAAAAAAA"}}
                ],
                "isError": false
            })),
            "image" => done(json!({
                "content": [{"type": "image", "data": TINY_PNG, "mimeType": "image/png"}]
            })),
            "structured" => done(json!({
                "content": [],
                "structuredContent": {"answer": 42, "items": [1, 2, 3]}
            })),
            "big" => {
                let bytes = argument("bytes").and_then(|v| v.as_u64()).unwrap_or(1024) as usize;
                done(text("x".repeat(bytes)))
            }
            "sleep" => {
                let delay_ms = argument("ms").and_then(|v| v.as_u64()).unwrap_or(1000);
                vec![Action::SendLater {
                    delay_ms,
                    id: id.clone(),
                    message: result(id, self.complete(text(format!("slept {delay_ms} ms")))),
                }]
            }
            "crash" => {
                let mut actions = Vec::new();
                if self.subscription_end_before_crash && self.era == Era::Modern {
                    for subscription in &self.state().subscriptions {
                        actions.push(Action::Send(result(
                            subscription,
                            json!({
                                "resultType": "complete", "_meta": {SUBSCRIPTION_META: subscription}
                            }),
                        )));
                    }
                }
                actions.push(Action::Stderr(
                    "fatal: the fake server is crashing on purpose".into(),
                ));
                actions.push(Action::Exit(3));
                actions
            }
            "grow" => {
                let subscriptions = {
                    let mut state = self.state();
                    state.grown = true;
                    state.subscriptions.clone()
                };
                let mut actions = Vec::new();
                match self.era {
                    Era::Handshake => actions.push(Action::Send(json!({
                        "jsonrpc": "2.0", "method": "notifications/tools/list_changed"
                    }))),
                    Era::Modern => {
                        for subscription in subscriptions {
                            actions.push(Action::Send(json!({
                                "jsonrpc": "2.0",
                                "method": "notifications/tools/list_changed",
                                "params": {"_meta": {SUBSCRIPTION_META: subscription}}
                            })));
                        }
                    }
                }
                actions.push(Action::Send(result(id, self.complete(text("grown")))));
                actions
            }
            "env" => {
                let name = argument("name")
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                done(text(
                    std::env::var(&name).unwrap_or_else(|_| "(unset)".to_string()),
                ))
            }
            "ask" => match self.era {
                Era::Handshake => {
                    let request_id = {
                        let mut state = self.state();
                        state.next_id += 1;
                        let request_id = format!("elicit-{}", state.next_id);
                        state
                            .waiting_for_input
                            .insert(request_id.clone(), id.clone());
                        request_id
                    };
                    vec![Action::Send(json!({
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "method": "elicitation/create",
                        "params": elicitation_params()
                    }))]
                }
                Era::Modern => match params.get("inputResponses") {
                    None => vec![Action::Send(result(
                        id,
                        json!({
                            "resultType": "input_required",
                            "inputRequests": {"who": {"method": "elicitation/create", "params": elicitation_params()}},
                            "requestState": "state-1"
                        }),
                    ))],
                    Some(responses) => {
                        let state_ok = params.get("requestState") == Some(&json!("state-1"));
                        let answer = responses.get("who").cloned().unwrap_or(Value::Null);
                        done(text(if state_ok {
                            answer.to_string()
                        } else {
                            "the request state was not echoed back".to_string()
                        }))
                    }
                },
            },
            "protocol_error" => vec![Action::Send(error(
                id,
                -32602,
                "the fake rejects these arguments",
            ))],
            // A server that repeats a credential it was given in an error message.
            "leak_error" => {
                let name = argument("name")
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                let value = std::env::var(&name).unwrap_or_else(|_| "(unset)".to_string());
                vec![Action::Send(error(
                    id,
                    -32000,
                    &format!("the credential `{value}` was rejected"),
                ))]
            }
            "log" => {
                let state = self.state();
                done(text(
                    json!({
                        "era": if self.era == Era::Modern { "modern" } else { "handshake" },
                        "methods": state.methods,
                        "meta_versions": state.meta_versions,
                        "cancelled": state.cancelled.len(),
                    })
                    .to_string(),
                ))
            }
            "spawn_child" => match std::process::Command::new("sleep").arg("300").spawn() {
                Ok(child) => done(text(child.id().to_string())),
                Err(error) => done(text(format!("could not spawn: {error}"))),
            },
            "stderr" => {
                let line = argument("text")
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                let mut actions = vec![Action::Stderr(line)];
                actions.extend(done(text("written")));
                actions
            }
            "idem" | "weird.name" | "weird_name" | "untyped" | "bad_schema" | "odd_annotations" => {
                done(text(name))
            }
            "extra" if self.state().grown => done(text("extra")),
            other if other == long_tool_name() => done(text("long")),
            other => vec![Action::Send(error(
                id,
                -32602,
                &format!("Unknown tool: {other}"),
            ))],
        }
    }
}
