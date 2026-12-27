//! A server is reached by whoever ends the program without a word to the hub. A file of its own with one test, because
//! that reaches every program of the process.
#![cfg(unix)]

mod common;

use common::{Sandbox, eventually, fake_bin, process_alive};
use recode_core::config::McpServer;
use recode_ffi::groups::{self, Signal};
use recode_mcp::Hub;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_listens_to_nothing_does_not_outlive_the_program() {
    let sandbox = Sandbox::new();
    let numbers = ["server", "helper"].map(|name| sandbox.path().join(name));
    let line = format!(
        "sleep 300 & echo $! > '{}'; echo $$ > '{}'; trap '' TERM; exec '{}' --era modern --ignore-eof",
        numbers[1].display(),
        numbers[0].display(),
        fake_bin()
    );
    let deaf = McpServer {
        command: Some("/bin/sh".into()),
        args: vec!["-c".into(), line],
        ..McpServer::default()
    };
    let hub = Hub::new(sandbox.options(vec![("deaf", deaf)], &[]));
    hub.start().await;
    common::assert_ready(&hub, "deaf");
    let numbers = numbers.map(|file| -> u32 {
        let number = std::fs::read_to_string(file).unwrap();
        number.trim().parse().unwrap()
    });

    groups::signal_all(Signal::Kill);

    let gone = || numbers.iter().all(|number| !process_alive(*number));
    let are_gone = eventually(Duration::from_secs(5), gone).await;
    hub.shutdown().await;
    assert!(are_gone);
}
