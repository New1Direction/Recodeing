//! What a helper that runs in another program costs its run. Such a program does not say what it
//! spent, so the cost is unknown from its start on.
#![cfg(unix)]

mod common;

use common::{ceiling, costs_200, priced, up_to};
use recode_agent::Agent;
use recode_agent::cli_worker::{ExternalCliKind, ExternalCliWorkerConfig};
use recode_llm::MockStep;
use recode_store::Store;
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn a_cli_worker_helper_makes_the_cost_of_its_run_unknown() {
    for (tool, input) in [
        (
            "delegate_investigation",
            json!({"kind": "code", "task": "Where is the status kept?"}),
        ),
        ("delegate_edit", json!({"task": "Update status.txt"})),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (root, home) = (dir.path().join("project"), dir.path().join("home"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(&home).unwrap();
        fs::write(root.join("status.txt"), "initial\n").unwrap();
        let script = dir.path().join("mock-claude");
        fs::write(&script, "#!/bin/sh\necho 'status.txt:1'\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        // The second time it is not there, and what never started has cost nothing.
        for (program, cost) in [(script, None), (dir.path().join("absent"), Some(200))] {
            let lead = priced(vec![
                costs_200(MockStep::tool(tool, input.clone())),
                costs_200(MockStep::text("Lead done.")),
            ]);
            let mut agent = Agent::new(lead.clone(), "model", &root, &home).unwrap();
            let budget = up_to(None);
            agent.set_budget(budget.clone());
            let take = agent.attach_store(store.clone(), None).await.unwrap();
            let dirs = recode_core::paths::Dirs {
                home: home.clone(),
                config: home.join("config"),
                data: home.join("data"),
                cache: home.join("cache"),
            };
            agent.enable_readonly_delegation(dirs.clone());
            agent.enable_edit_delegation(dirs);
            let mut cli = ExternalCliWorkerConfig::new(ExternalCliKind::Claude);
            cli.binary_override = Some(program);
            agent.set_external_cli_worker(cli);

            let ended = agent.turn("Use a helper", |_| {}).await;

            assert_eq!(ended.is_ok(), cost.is_none(), "{tool}: {ended:?}");
            let spent = budget.usage().unwrap().spent_micro_usd;
            assert_eq!(spent, cost, "{tool}");
            // A run that goes on with the conversation finds it there.
            let kept = store.ceiling_spend(&take).unwrap().spent_micro_usd;
            assert_eq!(kept, cost, "{tool}");
        }
    }
}

#[tokio::test]
async fn a_cli_worker_helper_that_was_cut_off_leaves_an_unknown_cost_too() {
    async fn until(what: &str, is_so: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !is_so() {
            assert!(std::time::Instant::now() < deadline, "not in time: {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    for is_dropped in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (root, home) = (dir.path().join("project"), dir.path().join("home"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(&home).unwrap();
        let (script, started) = (dir.path().join("mock-claude"), dir.path().join("started"));
        let text = format!("#!/bin/sh\ntouch '{}'\nexec sleep 60\n", started.display());
        fs::write(&script, text).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let task = json!({"kind": "code", "task": "Where is the status kept?"});
        let lead = priced(vec![costs_200(MockStep::tool(
            "delegate_investigation",
            task,
        ))]);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let mut agent = Agent::new(lead.clone(), "model", &root, &home).unwrap();
        let budget = up_to(None);
        agent.set_budget(budget.clone());
        let take = agent.attach_store(store.clone(), None).await.unwrap();
        agent.enable_readonly_delegation(recode_core::paths::Dirs {
            home: home.clone(),
            config: home.join("config"),
            data: home.join("data"),
            cache: home.join("cache"),
        });
        let mut cli = ExternalCliWorkerConfig::new(ExternalCliKind::Claude);
        cli.binary_override = Some(script);
        agent.set_external_cli_worker(cli);

        let cancel = recode_core::CancellationToken::new();
        let answer = |_: &recode_core::Question| recode_core::Answer::Unavailable;
        let turn =
            agent.turn_asking_with_cancel("Use a helper", |_| {}, false, answer, cancel.clone());
        let begun = until("the program has started", || started.exists());
        if is_dropped {
            tokio::select! {
                ended = turn => panic!("the turn ended: {ended:?}"),
                () = begun => {}
            }
        } else {
            let (ended, ()) = tokio::join!(turn, async {
                begun.await;
                cancel.cancel();
            });
            assert!(ended.is_err());
        }

        assert_eq!(
            budget.usage().unwrap().spent_micro_usd,
            None,
            "{is_dropped}"
        );
        let kept = || {
            store
                .ceiling_spend(&take)
                .unwrap()
                .spent_micro_usd
                .is_none()
        };
        until("the cost in the store is unknown", kept).await;
    }
}

#[tokio::test]
async fn under_a_spend_ceiling_a_cli_worker_helper_is_refused_before_it_starts() {
    for (tool, input) in [
        (
            "delegate_investigation",
            json!({"kind": "code", "task": "Where is the status kept?"}),
        ),
        (
            "delegate_investigation",
            json!({"kind": "code", "task": "Where is the status kept?", "background": true}),
        ),
        ("delegate_edit", json!({"task": "Update status.txt"})),
        (
            "delegate_edit",
            json!({"task": "Update status.txt", "background": true}),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let home = dir.path().join("home");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(&home).unwrap();
        fs::write(root.join("status.txt"), "initial\n").unwrap();
        // A CLI worker that leaves a mark when it starts. It reports no cost, as none do.
        let started = dir.path().join("started");
        let script = dir.path().join("mock-claude");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ntouch '{}'\necho 'status.txt:1'\n",
                started.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let lead = priced(vec![
            costs_200(MockStep::tool(tool, input)),
            costs_200(MockStep::text("Lead done.")),
        ]);
        let mut agent = Agent::new(lead.clone(), "model", &root, &home).unwrap();
        agent.set_budget(ceiling(10_000));
        let dirs = recode_core::paths::Dirs {
            home: home.clone(),
            config: home.join("config"),
            data: home.join("data"),
            cache: home.join("cache"),
        };
        agent.enable_readonly_delegation(dirs.clone());
        agent.enable_edit_delegation(dirs);
        agent.enable_background_helpers();
        let mut cli = ExternalCliWorkerConfig::new(ExternalCliKind::Claude);
        cli.binary_override = Some(script);
        agent.set_external_cli_worker(cli);

        let mut results = Vec::new();
        agent
            .turn("Use a helper", |update| {
                if let recode_agent::Update::ToolResult(output) = update {
                    results.push(output.clone());
                }
            })
            .await
            .unwrap();

        assert_eq!(results.len(), 1, "{tool}");
        assert!(results[0].is_error, "{tool}: {}", results[0].text());
        assert_eq!(
            results[0].data["code"],
            "spend_unmetered",
            "{tool}: {}",
            results[0].text()
        );
        assert!(!started.exists(), "{tool}: the CLI worker never started");
        assert_eq!(lead.request_count(), 2, "{tool}");
    }
}
