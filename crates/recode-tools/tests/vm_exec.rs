//! `vm_exec` follows the run's network rule. A call that asks for the network is refused, before
//! any sandbox starts, unless commands in this run may use the network: the booth is off, or its
//! network is `allow`. These tests only reach the refusal, so they start no sandbox and need no
//! Node and no network.

use recode_core::ToolCall;
use recode_core::config::BoothNetwork;
use recode_tools::{Booth, ExecutionOptions};
use serde_json::json;

fn run_vm_exec(network: bool, options: &ExecutionOptions) -> recode_core::ToolOutput {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let call = ToolCall {
        id: "vm".into(),
        name: "vm_exec".into(),
        input: json!({"command": "true", "network": network}),
    };
    recode_tools::prepare(&call, &root)
        .unwrap()
        .run_with(&root, options)
}

#[test]
fn vm_exec_asking_for_the_network_is_refused_when_commands_have_none() {
    for booth in [Booth::Required, Booth::Auto] {
        for network in [BoothNetwork::Deny, BoothNetwork::Loopback] {
            let options = ExecutionOptions {
                booth,
                network,
                ..ExecutionOptions::default()
            };
            let out = run_vm_exec(true, &options);
            assert!(out.is_error, "{booth:?} {network:?}: {}", out.text());
            assert_eq!(out.data["code"], "vm_network_refused", "{}", out.text());
            assert!(
                out.text().contains("--booth-network allow"),
                "the refusal says how to allow it: {}",
                out.text()
            );
        }
    }
}
