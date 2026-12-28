//! What becomes of a Walk Away run when something around it goes wrong: a folder that cannot be removed, a
//! database that cannot be written, a clock that is set back, output that is no text.
#![cfg(unix)]

mod theirs;
mod walkaway_bench;

use recode_core::walkaway::WalkAwayRunState;
use recode_server::walkaway::{LaunchWalkAwayRequest, WalkAwayRunView};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use theirs::{MOVED, Theirs};
use walkaway_bench::{Bench, DOLLAR, LIMIT, WORK_ON, at_its_limit_once, home, meter, result};

fn completed(run: &WalkAwayRunView) -> bool {
    run.state == WalkAwayRunState::Completed
}

fn allow(folder: &Path, mode: u32) {
    std::fs::set_permissions(folder, PermissionsExt::from_mode(mode)).unwrap();
}

/// `claude` and `codex` say it only at the end.
#[tokio::test]
async fn a_cost_is_unknown_until_the_agent_says_one() {
    let Some(home) = home("a_cost_is_unknown_until_the_agent_says_one") else {
        return;
    };
    let bench = Bench::open(&home);
    let go = home.join("go");
    let script = format!(
        "echo at work; until [ -e '{}' ]; do sleep 0.05; done; {}; {WORK_ON}",
        go.display(),
        meter("0.10")
    );
    let id = bench.start("claude", &script, 5 * DOLLAR).await;
    let started = bench.manager.get_run(&id).unwrap().run;
    assert_eq!(started.fuse.spent_micro_usd, None, "as it starts");
    let run = bench.when(&id, |run| run.transcript_lines > 0).await;
    assert_eq!(run.fuse.spent_micro_usd, None, "on the page");
    assert!(run.fuse.spend_ticks_micro_usd.is_empty(), "in its curve");
    assert_eq!(bench.saved(&id).spent_micro_usd, None, "in the saved run");

    std::fs::write(&go, "").unwrap();
    let is_said = |run: &WalkAwayRunView| run.fuse.spent_micro_usd == Some(DOLLAR / 10);
    bench.when(&id, is_said).await;
    // It is written soon after it is shown.
    let deadline = Instant::now() + LIMIT;
    while bench.saved(&id).spent_micro_usd != Some(DOLLAR / 10) {
        assert!(Instant::now() < deadline, "{:?}", bench.saved(&id));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    bench.discard(&id).await;
}

/// The first program cost $1.20. The second says $0.10, then that it does not know, and then $1.90.
#[tokio::test]
async fn a_resumed_run_meets_its_cap_after_its_cost_was_lost() {
    let Some(home) = home("a_resumed_run_meets_its_cap_after_its_cost_was_lost") else {
        return;
    };
    let bench = Bench::open(&home);
    let second = home.join("been");
    let script = format!(
        "if [ -e '{0}' ]; then {1}; {2}; {3}; {WORK_ON}; fi; {4}",
        second.display(),
        meter("0.10"),
        meter("null"),
        meter("1.90"),
        at_its_limit_once(&home, "1.20")
    );
    let id = bench.start("claude", &script, DOLLAR).await;
    let run = bench.ended(&id).await;
    assert_eq!(run.fuse.spent_micro_usd, Some(DOLLAR * 12 / 10));

    let went_on = bench
        .manager
        .bump_cap_and_resume(&id, 2 * DOLLAR, None)
        .await;
    assert_eq!(went_on.unwrap().state, WalkAwayRunState::Resumed);
    let is_over = |run: &WalkAwayRunView| run.state != WalkAwayRunState::Resumed;
    let run = bench.when(&id, is_over).await;
    assert_eq!(run.state, WalkAwayRunState::FuseBlown);
    assert!(bench.says(&id, "$3.10"), "both programs count");
}

/// The cost comes after a line that is no text, on either stream, and after one without an end.
#[tokio::test]
async fn output_that_is_not_text_does_not_stop_the_count() {
    let Some(home) = home("output_that_is_not_text_does_not_stop_the_count") else {
        return;
    };
    let bench = Bench::open(&home);
    let no_text = r"printf 'caf\351 \377\n'";
    let long = "head -c 3000000 /dev/zero | tr '\\0' x; echo";
    let mut wrong = Vec::new();
    for noise in [no_text, &format!("{no_text} >&2"), long] {
        let done = format!("{noise}; sleep 0.2; echo a; echo b >&2; {}", result("0.20"));
        let id = bench.start("claude", &done, DOLLAR).await;
        let run = bench.ended(&id).await;
        if (run.state, run.fuse.spent_micro_usd) != (WalkAwayRunState::Completed, Some(DOLLAR / 5))
        {
            wrong.push(format!("{noise}: {:?} {:?}", run.state, run.error_message));
        }
        let over = format!(
            "trap '' PIPE; {noise}; {}; while sleep 0.05; do echo a 2>/dev/null; done",
            meter("9.00")
        );
        let id = bench.start("claude", &over, DOLLAR).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let run = bench.manager.get_run(&id).unwrap().run;
        if run.state != WalkAwayRunState::FuseBlown {
            wrong.push(format!("{noise}: $9.00 of $1.00 and {:?}", run.state));
            bench.manager.archive_and_prune(&id).unwrap();
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A cost may be in the part of a line that is left out.
#[tokio::test]
async fn a_line_that_was_cut_leaves_the_cost_unknown() {
    let Some(home) = home("a_line_that_was_cut_leaves_the_cost_unknown") else {
        return;
    };
    let bench = Bench::open(&home);
    let script = format!(
        "{}; printf '{{\"type\":\"result\",\"text\":\"'; head -c 3000000 /dev/zero | tr '\\0' x; \
         echo '\",\"total_cost_usd\":0.90}}'",
        meter("0.10")
    );
    let id = bench.start("claude", &script, 5 * DOLLAR).await;
    let run = bench.ended(&id).await;
    assert_eq!(run.state, WalkAwayRunState::Completed);
    assert_ne!(run.fuse.spent_micro_usd, Some(DOLLAR / 10));
    let kept = bench.manager.get_run(&id).unwrap().transcript;
    let longest = kept.iter().map(|line| line.text.len()).max();
    assert!(longest.unwrap() < 2_000_000, "{longest:?}");
}

#[tokio::test]
async fn a_folder_with_a_part_that_is_read_only_is_removed() {
    let Some(home) = home("a_folder_with_a_part_that_is_read_only_is_removed") else {
        return;
    };
    let bench = Bench::open(&home);
    let script = "mkdir -p cache/deep; echo x > cache/deep/a; chmod 555 cache/deep cache";
    let id = bench.start("claude", script, DOLLAR).await;
    let folder = PathBuf::from(bench.ended(&id).await.worktree_path);
    assert_eq!(bench.manager.archive_and_prune(&id), Ok(true));
    assert!(!folder.exists(), "it was said to be gone");
    assert!(bench.saved(&id).archived);
}

/// The folder that holds it is read-only, which nobody but its owner should change.
#[tokio::test]
async fn a_run_whose_folder_stays_is_not_called_discarded() {
    let Some(home) = home("a_run_whose_folder_stays_is_not_called_discarded") else {
        return;
    };
    let bench = Bench::open(&home);
    let ended = bench.start("claude", "true", DOLLAR).await;
    let folder = PathBuf::from(bench.ended(&ended).await.worktree_path);
    let at_work = bench
        .start("claude", "echo at work; sleep 30", DOLLAR)
        .await;
    bench.when(&at_work, |run| run.transcript_lines > 0).await;
    let above = folder.parent().unwrap();
    allow(above, 0o555);
    if std::fs::write(above.join("probe"), "").is_ok() {
        // Root may write there all the same, so the removal cannot be made to fail this way.
        allow(above, 0o755);
        return;
    }
    let mut wrong = Vec::new();
    for id in [&ended, &at_work] {
        let answer = bench.manager.discard(id).await;
        let is_listed = bench.manager.get_run(id).is_some();
        let is_archived = bench.saved(id).archived;
        if answer.is_ok() || !is_listed || is_archived {
            wrong.push(format!(
                "{answer:?}, on the list: {is_listed}, archived: {is_archived}"
            ));
        }
    }
    allow(above, 0o755);
    assert!(wrong.is_empty(), "{wrong:#?}");
    let stopped = bench.manager.get_run(&at_work).unwrap().run;
    assert_eq!(stopped.state, WalkAwayRunState::Cancelled);
    for id in [&ended, &at_work] {
        assert_eq!(bench.manager.discard(id).await, Ok(true), "once it can be");
        assert!(bench.saved(id).archived);
    }
    assert!(!folder.exists());
}

#[tokio::test]
async fn a_run_that_cannot_be_saved_as_discarded_is_not_called_so() {
    let Some(home) = home("a_run_that_cannot_be_saved_as_discarded_is_not_called_so") else {
        return;
    };
    let bench = Bench::open(&home);
    let id = bench.start("claude", "true", DOLLAR).await;
    bench.ended(&id).await;
    let database = rusqlite::Connection::open(home.join("data/walkaway.db")).unwrap();
    database
        .execute_batch(
            "CREATE TRIGGER full BEFORE UPDATE ON walkaway_runs
             BEGIN SELECT RAISE(ABORT, 'no room'); END",
        )
        .unwrap();
    let refused = bench.manager.archive_and_prune(&id);
    let refused = refused.expect_err("it comes back with the next start");
    assert!(refused.contains("no room"), "{refused}");
    assert!(bench.manager.get_run(&id).is_some());

    database.execute_batch("DROP TRIGGER full").unwrap();
    assert_eq!(bench.manager.archive_and_prune(&id), Ok(true));
    assert!(bench.saved(&id).archived);
}

/// The clock was two minutes ahead when the run stopped at its cap, and is right again.
#[tokio::test]
async fn a_clock_that_is_set_back_does_not_let_two_dashboards_go_on() {
    let Some(home) = home("a_clock_that_is_set_back_does_not_let_two_dashboards_go_on") else {
        return;
    };
    let bench = Bench::open(&home);
    let script = at_its_limit_once(&home, "2.00");
    let id = bench.start("claude", &script, DOLLAR).await;
    bench.ended(&id).await;
    let mut run = bench.saved(&id);
    run.updated_ms += 120_000;
    bench.close().upsert_walkaway_run(&run).unwrap();

    let (first, second) = (Bench::open(&home), Bench::open(&home));
    let raised = 10 * DOLLAR;
    let went_on = second.manager.bump_cap_and_resume(&id, raised, None).await;
    went_on.unwrap();
    second.when(&id, completed).await;
    let again = first.manager.bump_cap_and_resume(&id, raised, None).await;
    assert!(again.is_err(), "it would be done and paid for twice");
    let run = first.manager.get_run(&id).unwrap().run;
    assert_eq!(
        (run.state, run.fuse.spent_micro_usd),
        (WalkAwayRunState::Completed, Some(4 * DOLLAR))
    );
}

/// It was given to `recode`, with whatever model was named for another program.
#[tokio::test]
async fn an_unknown_provider_is_refused_by_name() {
    let Some(home) = home("an_unknown_provider_is_refused_by_name") else {
        return;
    };
    let bench = Bench::open(&home);
    let ask = LaunchWalkAwayRequest {
        prompt: "fix the tests".into(),
        provider: Some("cluade".into()),
        spend_cap_micro_usd: Some(DOLLAR),
        ..LaunchWalkAwayRequest::default()
    };
    let project = home.join("project");
    let refused = bench.manager.launch(&project, ask).await;
    let refused = refused.expect_err("nobody has such an agent");
    assert!(refused.contains("`cluade`"), "{refused}");
    assert!(bench.manager.list_runs().is_empty());
    let made = std::fs::read_dir(project.join(".recode/worktrees"));
    assert_eq!(made.map_or(0, |made| made.count()), 0, "a folder was made");
}

/// `codex` got the model of the agent that is recommended, and `recode` none, whatever was chosen.
#[tokio::test]
async fn an_agent_gets_the_chosen_model_or_its_own() {
    let Some(home) = home("an_agent_gets_the_chosen_model_or_its_own") else {
        return;
    };
    for agent in ["codex", "recode"] {
        let program = home.join("bin").join(agent);
        std::fs::write(&program, "#!/bin/sh\nprintf '<%s> ' \"$@\"; echo\n").unwrap();
        allow(&program, 0o755);
    }
    let bench = Bench::open(&home);
    for (agent, chosen, expected) in [
        ("codex", None, "<--model> <gpt-6.2-sol>"),
        ("codex", Some("one"), "<--model> <one>"),
        ("recode", Some("one"), "<--model=one>"),
        ("recode", None, "<--stream-json>"),
    ] {
        let ask = LaunchWalkAwayRequest {
            prompt: "fix the tests".into(),
            provider: Some(agent.into()),
            model: chosen.map(str::to_string),
            spend_cap_micro_usd: Some(DOLLAR),
            ..LaunchWalkAwayRequest::default()
        };
        let started = bench.manager.launch(&home.join("project"), ask).await;
        let id = started.unwrap()[0].id.clone();
        bench.ended(&id).await;
        assert!(bench.says(&id, expected), "{agent} {chosen:?}");
        let has_model = bench.says(&id, "--model");
        assert_eq!(
            has_model,
            expected.contains("--model"),
            "{agent} {chosen:?}"
        );
    }
}

#[tokio::test]
async fn a_recode_that_refuses_an_option_is_said_to_be_too_old() {
    let Some(home) = home("a_recode_that_refuses_an_option_is_said_to_be_too_old") else {
        return;
    };
    let program = home.join("bin/recode");
    std::fs::write(&program, "#!/bin/sh\nexit 2\n").unwrap();
    allow(&program, 0o755);
    let bench = Bench::open(&home);
    let id = bench.start("recode", "fix the tests", DOLLAR).await;
    let run = bench.ended(&id).await;
    assert_eq!(run.state, WalkAwayRunState::Failed);
    let why = run.error_message.unwrap();
    assert!(why.contains("older than this dashboard"), "{why}");
}

/// A command of another agent can put a link there while the run waits for a higher limit.
#[tokio::test]
async fn a_run_does_not_go_on_behind_a_link_in_the_place_of_its_folder() {
    let Some(home) = home("a_run_does_not_go_on_behind_a_link_in_the_place_of_its_folder") else {
        return;
    };
    let bench = Bench::open(&home);
    let script = format!("touch was-here; {}", at_its_limit_once(&home, "1.20"));
    let id = bench.start("claude", &script, DOLLAR).await;
    let run = bench.ended(&id).await;
    let folder = Path::new(&run.worktree_path);
    assert!(folder.join("was-here").exists());
    let theirs = Theirs::like(folder, &run.branch);
    theirs.take_place(folder);

    let went_on = bench
        .manager
        .bump_cap_and_resume(&id, 2 * DOLLAR, None)
        .await;
    assert_eq!(went_on.unwrap().state, WalkAwayRunState::Resumed);
    let is_over = |run: &WalkAwayRunView| run.state != WalkAwayRunState::Resumed;
    let run = bench.when(&id, is_over).await;

    assert_eq!(run.state, WalkAwayRunState::Failed);
    let said = run.error_message.unwrap_or_default();
    assert!(said.contains(MOVED), "{said}");
    theirs.assert_untouched();
}
