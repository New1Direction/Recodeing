use recode_agent::{Agent, Update};
use recode_core::config::GateMode;
use recode_core::paths::Dirs;
use recode_core::{Answer, CancellationToken, Effect};
use recode_llm::{MockProvider, MockStep};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;

fn directories(home: &Path, data: &Path) -> Dirs {
    Dirs {
        home: home.into(),
        config: home.join("config"),
        data: data.into(),
        cache: home.join("cache"),
    }
}

#[tokio::test]
async fn agent_can_rank_files_on_both_local_workers() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("a_mxxxxxxxxaxxxxxxxixxxxxxxn.rs"), "").unwrap();
    fs::write(root.join("zmain.rs"), "").unwrap();
    let input = json!({"calls":[
        {"id":"first", "worker":"local-a", "operation":{"type":"find_files", "glob":"*.rs", "query":"main", "limit":1}},
        {"id":"second", "worker":"local-b", "operation":{"type":"find_files", "glob":"*.rs", "query":"main", "limit":1}}
    ]});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("batch_read", input),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
    agent.enable_local_workers(directories(&home, &temp.path().join("data")));
    let mut outputs = Vec::new();
    agent
        .turn("Find main", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 1);
    assert!(!outputs[0].0, "{}", outputs[0].1);
    let report: Value = serde_json::from_str(&outputs[0].1).unwrap();
    assert_eq!(report["format"], "recode-worker-report@v3");
    for worker in report["workers"].as_array().unwrap() {
        assert!(
            worker["capabilities"]
                .as_array()
                .unwrap()
                .contains(&json!("find_files_fuzzy"))
        );
    }
    for result in report["results"].as_array().unwrap() {
        assert_eq!(result["status"], "completed");
        let output = result["output"].as_str().unwrap();
        assert_eq!(output.lines().next(), Some("\"zmain.rs\""));
        assert!(output.contains("incomplete"));
    }
    assert_eq!(
        report["workers"][0]["snapshot_id"],
        report["workers"][1]["snapshot_id"]
    );
}

#[tokio::test]
async fn enabled_agent_batches_local_reads_and_reports_each_outcome() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    let data = root.join("private-state");
    let config = root.join("private-config");
    let cache = root.join("private-cache");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&cache).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("public.txt"), "needle visible\n").unwrap();
    fs::write(data.join("secret.txt"), "needle SENSITIVE_PLAINTEXT_TEST\n").unwrap();
    fs::write(config.join("notes.txt"), "needle CONFIG_PRIVATE_TEST\n").unwrap();
    fs::write(cache.join("logs.txt"), "needle CACHE_PRIVATE_TEST\n").unwrap();
    let input = json!({"calls":[
        {"id":"read", "worker":"local-a", "operation":{"type":"read_file", "path":"public.txt"}},
        {"id":"find", "worker":"local-b", "operation":{"type":"find_files", "glob":"**/*.txt"}},
        {"id":"private", "worker":"local-a", "operation":{"type":"read_file", "path":"private-state/secret.txt"}},
        {"id":"absent", "worker":"remote-worker", "operation":{"type":"list_files"}}
    ]});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("batch_read", input),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    let mut dirs = directories(&home, &data);
    dirs.config = config;
    dirs.cache = cache;
    agent.enable_local_workers(dirs);
    let mut outputs = Vec::new();
    agent
        .turn("Inspect the files", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 1);
    assert!(!outputs[0].0, "{}", outputs[0].1);
    let report: Value = serde_json::from_str(&outputs[0].1).unwrap();
    assert_eq!(report["format"], "recode-worker-report@v2");
    let results = report["results"].as_array().unwrap();
    assert_eq!(results.len(), 4);
    assert_eq!(results[0]["status"], "completed");
    assert!(
        results[0]["output"]
            .as_str()
            .unwrap()
            .contains("needle visible")
    );
    assert_eq!(results[1]["status"], "completed");
    assert!(
        results[1]["output"]
            .as_str()
            .unwrap()
            .contains("public.txt")
    );
    assert_ne!(results[2]["status"], "completed");
    assert_eq!(results[3]["status"], "not_dispatched");
    assert!(!outputs[0].1.contains("SENSITIVE_PLAINTEXT_TEST"));
    assert!(!outputs[0].1.contains("CONFIG_PRIVATE_TEST"));
    assert!(!outputs[0].1.contains("CACHE_PRIVATE_TEST"));
    assert!(
        !results[1]["output"]
            .as_str()
            .unwrap()
            .contains("private-state")
    );
    assert!(
        !results[1]["output"]
            .as_str()
            .unwrap()
            .contains("private-config")
    );
    assert!(
        !results[1]["output"]
            .as_str()
            .unwrap()
            .contains("private-cache")
    );
    assert!(report["snapshot"]["protected_or_secret"].as_u64().unwrap() >= 3);
    assert_eq!(
        report["workers"][0]["snapshot_id"],
        report["workers"][1]["snapshot_id"]
    );
    assert_eq!(
        fs::read_to_string(root.join("public.txt")).unwrap(),
        "needle visible\n"
    );
    let requests = provider.requests();
    assert!(
        requests[0]
            .tools
            .iter()
            .any(|tool| tool.name == "batch_read" && tool.effect == Effect::NonIdempotentEffect)
    );
}

#[tokio::test]
async fn oversized_worker_output_is_omitted_without_losing_its_status() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("quotes.txt"), "\"".repeat(2000)).unwrap();
    let input = json!({"calls":[{"id":"large", "worker":"local-a", "operation":{"type":"read_file", "path":"quotes.txt"}}]});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::tool("batch_read", input), MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
    agent.enable_local_workers(directories(&home, &home.join("data")));
    let mut output = String::new();
    agent
        .turn("Read the file", |event| {
            if let Update::ToolResult(result) = event {
                output = result.text();
            }
        })
        .await
        .unwrap();
    let report: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(report["results"][0]["status"], "completed");
    assert_eq!(report["results"][0]["truncated"], true);
    assert!(report["results"][0]["omitted_bytes"].as_u64().unwrap() > 0);
    assert!(
        report["results"][0]["output"]
            .as_str()
            .unwrap()
            .contains("output omitted")
    );
    assert!(output.len() < 64 * 1024);
}

#[tokio::test]
async fn a_model_cannot_use_local_workers_without_opt_in() {
    let temp = tempfile::tempdir().unwrap();
    let input =
        json!({"calls":[{"id":"read", "worker":"local-a", "operation":{"type":"list_files"}}]});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::tool("batch_read", input), MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", temp.path(), temp.path()).unwrap();
    let mut outputs = Vec::new();
    agent
        .turn("Inspect", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 1);
    assert!(outputs[0].0);
    assert!(outputs[0].1.contains("unknown tool"));
    assert!(
        !provider.requests()[0]
            .tools
            .iter()
            .any(|tool| tool.name == "batch_read")
    );
}

#[tokio::test]
async fn ask_mode_refuses_temporary_snapshot_creation_without_approval() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let input =
        json!({"calls":[{"id":"list", "worker":"local-a", "operation":{"type":"list_files"}}]});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::tool("batch_read", input), MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
    agent.enable_local_workers(directories(&home, &home.join("data")));
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let mut outputs = Vec::new();
    agent
        .turn("Inspect", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 1);
    assert!(outputs[0].0);
    assert!(!outputs[0].1.contains("recode-worker-report@v2"));
}

#[tokio::test]
async fn ask_mode_runs_the_batch_after_explicit_approval() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("hello.txt"), "hello\n").unwrap();
    let input = json!({"calls":[{"id":"read", "worker":"local-a", "operation":{"type":"read_file", "path":"hello.txt"}}]});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::tool("batch_read", input), MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
    agent.enable_local_workers(directories(&home, &home.join("data")));
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let mut asks = 0;
    let mut output = String::new();
    agent
        .turn_asking(
            "Inspect",
            |event| {
                if let Update::ToolResult(result) = event {
                    output = result.text();
                }
            },
            true,
            |_| {
                asks += 1;
                Answer::Chose {
                    value: "yes".into(),
                }
            },
        )
        .await
        .unwrap();
    assert_eq!(asks, 1);
    let report: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(report["results"][0]["status"], "completed");
    assert!(
        report["results"][0]["output"]
            .as_str()
            .unwrap()
            .contains("hello")
    );
}

#[tokio::test]
async fn asynchronous_single_call_approval_allows_a_local_read_batch() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("hello.txt"), "hello\n").unwrap();
    let input = json!({"calls":[{"id":"read", "worker":"local-a", "operation":{"type":"read_file", "path":"hello.txt"}}]});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::tool("batch_read", input), MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
    agent.enable_local_workers(directories(&home, &home.join("data")));
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let (choices, _choice_receiver) = mpsc::channel(1);
    let (sender, mut receiver) = mpsc::channel(1);
    let mut output = String::new();
    let turn = agent.turn_observed_with_interactions(
        "Inspect",
        |event| {
            if let Update::ToolResult(result) = event {
                output = result.text();
            }
        },
        |_| {},
        choices,
        Some(sender),
        CancellationToken::new(),
    );
    let answer = async {
        let request = receiver.recv().await.unwrap();
        assert!(
            request
                .question
                .detail
                .as_deref()
                .unwrap()
                .contains("batch_read")
        );
        request
            .answer(Answer::Chose {
                value: "Allow once".into(),
            })
            .unwrap();
    };
    let (result, ()) = tokio::join!(turn, answer);
    result.unwrap();
    assert!(output.contains("recode-worker-report@v2"));
    assert!(output.contains("hello"));
}

#[tokio::test]
async fn invalid_batch_is_refused_before_requesting_approval() {
    let temp = tempfile::tempdir().unwrap();
    let input = json!({"calls":[
        {"id":"same", "worker":"local-a", "operation":{"type":"list_files"}},
        {"id":"same", "worker":"local-b", "operation":{"type":"list_files"}}
    ]});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::tool("batch_read", input), MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider, "mock", temp.path(), temp.path()).unwrap();
    agent.enable_local_workers(directories(temp.path(), &temp.path().join("data")));
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let mut asks = 0;
    let mut output = String::new();
    agent
        .turn_asking(
            "Inspect",
            |event| {
                if let Update::ToolResult(result) = event {
                    output = result.text();
                }
            },
            true,
            |_| {
                asks += 1;
                Answer::Unavailable
            },
        )
        .await
        .unwrap();
    assert_eq!(asks, 0);
    assert!(output.contains("duplicate ID"));
}

#[tokio::test]
async fn workers_refuse_a_project_inside_the_configured_data_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data/project");
    fs::create_dir_all(&root).unwrap();
    let input =
        json!({"calls":[{"id":"list", "worker":"local-a", "operation":{"type":"list_files"}}]});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::tool("batch_read", input), MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider, "mock", &root, temp.path()).unwrap();
    agent.enable_local_workers(directories(temp.path(), &temp.path().join("data")));
    let mut output = String::new();
    agent
        .turn("Inspect", |event| {
            if let Update::ToolResult(result) = event {
                output = result.text();
            }
        })
        .await
        .unwrap();
    assert!(output.contains("project root is protected"));
}

#[tokio::test]
async fn cancellation_before_dispatch_stops_the_batch_and_the_turn() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let input =
        json!({"calls":[{"id":"list", "worker":"local-a", "operation":{"type":"list_files"}}]});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("batch_read", input),
            MockStep::text("Should not be requested."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.enable_local_workers(directories(&home, &home.join("data")));
    let cancel = CancellationToken::new();
    let signal = cancel.clone();
    let mut results = 0;
    let error = agent
        .turn_asking_with_cancel(
            "Inspect",
            |event| match event {
                Update::ToolCall(call) if call.name == "batch_read" => signal.cancel(),
                Update::ToolResult(_) => results += 1,
                _ => {}
            },
            false,
            |_| Answer::Unavailable,
            cancel,
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("interrupted"));
    assert_eq!(results, 0);
    assert_eq!(provider.requests().len(), 1);
}

#[tokio::test]
async fn oversized_snapshot_reports_a_known_pre_dispatch_failure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let content = "x".repeat(256 * 1024);
    for number in 0..33 {
        fs::write(root.join(format!("file-{number:02}.txt")), &content).unwrap();
    }
    let input =
        json!({"calls":[{"id":"list", "worker":"local-a", "operation":{"type":"list_files"}}]});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::tool("batch_read", input), MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.enable_local_workers(directories(&home, &home.join("data")));
    let mut outputs = Vec::new();
    agent
        .turn("Inspect", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 1);
    assert!(outputs[0].0);
    assert!(outputs[0].1.contains("8 MiB"));
    assert!(outputs[0].1.contains("no worker calls were dispatched"));
    assert_eq!(provider.requests().len(), 2);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 33);
}
