//! The tools of a request to OpenAI's Responses API, for each way to reach it.
//!
//! With an API key every tool stands by itself. With a ChatGPT plan, OpenAI's pages ask for a program's own tools in a
//! group that has a name, and for OpenAI's beside it
//! (developers.openai.com/siwc/token-sharing-open-source/preview-limitations, read on 2027-01-01). On that day the plan
//! took them one by one too.
//!
//! # Limits
//!
//! - All of the program's own tools are in one group, those of MCP servers too. OpenAI suggests a group for each
//!   subject, and no page says that a plan needs that.
//! - What a reply called in an earlier request goes back as it came, with or without the group's name.

use crate::openai_responses_impl::Shape;
use recode_core::{ModelRequest, ServerTool};
use serde_json::{Value, json};

/// The group's name. Saved conversations have it in their calls, so it stays as it is.
pub(crate) const GROUP: &str = "recodeing";
const ABOUT_THE_GROUP: &str = "The tools of Recodeing, the program you work in. It runs them for you and answers with what they returned.";

/// Every tool that `request` offers.
pub(crate) fn tools(request: &ModelRequest, shape: Shape) -> Vec<Value> {
    let offered = request.tools.iter().filter(|tool| !tool.deferred);
    let mut tools: Vec<Value> = offered
        .map(|tool| {
            json!({
                "type":"function", "name":tool.name, "description":tool.description,
                "parameters":tool.input_schema, "strict":false
            })
        })
        .collect();
    if shape == Shape::ChatGptPlan && !tools.is_empty() {
        tools = vec![json!({
            "type":"namespace", "name":GROUP, "description":ABOUT_THE_GROUP, "tools":tools
        })];
    }
    tools.extend(request.server_tools.iter().map(|tool| match tool {
        // OpenAI has no tool that fetches one page.
        ServerTool::WebSearch { .. } | ServerTool::WebFetch { .. } => json!({"type":"web_search"}),
        ServerTool::Clock { .. } => json!({"type":"clock"}),
    }));
    tools
}

/// The item for a call that another provider's model made.
pub(crate) fn call(id: &str, name: &str, arguments: &Value, shape: Shape) -> Value {
    let arguments = match arguments.as_str() {
        Some(text) => text.to_owned(),
        None => arguments.to_string(),
    };
    let mut call = json!({
        "type":"function_call", "call_id":id, "name":name, "arguments":arguments
    });
    if shape == Shape::ChatGptPlan {
        call["namespace"] = json!(GROUP);
    }
    call
}
