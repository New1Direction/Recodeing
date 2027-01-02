//! Integration tests for `recode-llm`, built as one test program so the HTTP stack is linked
//! once. Every test talks only to a server it starts itself on 127.0.0.1 (`common::TestServer`).
//!
//! To add tests for another adapter, add a module file in this directory and name it here.

#[allow(dead_code)]
mod common;

mod anthropic_request;
mod anthropic_stream;
mod cache_price;
mod chatgpt;
mod claude_agent;
mod codex;
mod current_models;
mod cut_reply;
mod gemini_agent;
mod http_retry;
mod live_models;
mod model_programs;
mod net_properties;
mod no_connection;
mod not_text;
mod offered_models;
mod openai_chat;
mod openai_responses;
mod persistent;
mod plan_lists;
mod shared_rules;
