//! A command that asks to run outside the sandbox: who is asked, what can be remembered, and
//! what a remembered answer covers.
//!
//! The gate does not run commands and does not know whether a sandbox is on. The caller sets
//! `CallFacts::outside_sandbox` only when the command would otherwise run confined.

use recode_core::config::GateSettings;
use recode_core::{Answer, CallFacts, Effect, ToolCall, ToolSpec};
use recode_gate::{
    AskKind, BlockCode, Decision, Gate, GateEnv, GateOutcome, GateRequest, OPTION_ALLOW_COMMAND,
    OPTION_ALLOW_ONCE, OPTION_DENY, option_allow_outside_sandbox, outside_sandbox_option_program,
};
use serde_json::{Value, json};
use std::path::PathBuf;

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let root = base.join("project");
        let home = base.join("home");
        for path in [&root, &home] {
            std::fs::create_dir_all(path).unwrap();
        }
        World {
            _dir: dir,
            root,
            home,
        }
    }

    fn gate(&self, settings: Value) -> Gate {
        let settings: GateSettings = serde_json::from_value(settings).unwrap();
        let env = GateEnv::new(vec![self.root.clone()], self.home.clone())
            .with_temp_dirs(vec![self.root.join("tmp")])
            .with_case_insensitive(false);
        Gate::builder(&settings, env).build().unwrap()
    }

    fn mode(&self, mode: &str) -> Gate {
        self.gate(json!({"mode": mode}))
    }
}

struct Run<'a> {
    command: &'a str,
    outside: bool,
    can_ask: bool,
}

async fn check(gate: &Gate, world: &World, run: Run<'_>) -> GateOutcome {
    let mut input = json!({"command": run.command});
    if run.outside {
        input["outside_sandbox"] = json!(true);
    }
    let call = ToolCall {
        id: "call_1".to_string(),
        name: "execute_command".to_string(),
        input,
    };
    let spec = ToolSpec::builtin(
        "execute_command",
        "test tool",
        json!({"type": "object"}),
        Effect::NonIdempotentEffect,
    );
    let facts = CallFacts {
        command: Some(run.command.to_string()),
        command_cwd: Some(world.root.clone()),
        outside_sandbox: run.outside,
        ..CallFacts::default()
    };
    gate.check(
        GateRequest::new(&call, &spec, &facts)
            .cwd(&world.root)
            .can_ask(run.can_ask),
    )
    .await
}

/// The command, asking to leave the sandbox, with the person at the keyboard.
async fn outside(gate: &Gate, world: &World, command: &str) -> GateOutcome {
    check(
        gate,
        world,
        Run {
            command,
            outside: true,
            can_ask: true,
        },
    )
    .await
}

/// The same command, staying in the sandbox.
async fn inside(gate: &Gate, world: &World, command: &str) -> GateOutcome {
    check(
        gate,
        world,
        Run {
            command,
            outside: false,
            can_ask: true,
        },
    )
    .await
}

fn ticket(outcome: &GateOutcome) -> &recode_gate::AskTicket {
    match &outcome.decision {
        Decision::Ask { ticket } => ticket,
        other => panic!("not asking: {other:?}"),
    }
}

fn options(outcome: &GateOutcome) -> Vec<&str> {
    ticket(outcome)
        .question
        .options
        .iter()
        .map(String::as_str)
        .collect()
}

fn chose(value: &str) -> Answer {
    Answer::Chose {
        value: value.to_string(),
    }
}

/// The program the question offers to remember, if it offers one.
fn offered(outcome: &GateOutcome) -> Option<String> {
    ticket(outcome).outside_sandbox_program.clone()
}

#[tokio::test]
async fn leaving_the_sandbox_is_put_to_the_person_in_every_mode() {
    let world = World::new();
    for mode in ["ask", "workspace", "free", "bypass"] {
        let gate = world.mode(mode);

        let outcome = outside(&gate, &world, "gh repo list").await;

        let ticket = ticket(&outcome);
        assert!(
            ticket
                .reasons
                .iter()
                .any(|reason| reason.kind == AskKind::OutsideSandbox),
            "{mode}: {:?}",
            ticket.reasons
        );
        assert_eq!(
            ticket.question.title, "Run this command outside the sandbox?",
            "{mode}"
        );
        assert_eq!(
            options(&outcome),
            [
                OPTION_ALLOW_ONCE,
                OPTION_ALLOW_COMMAND,
                "Always allow gh outside the sandbox",
                OPTION_DENY
            ],
            "{mode}"
        );
    }
}

#[tokio::test]
async fn the_question_says_what_leaving_the_sandbox_gives_the_command() {
    let world = World::new();
    let gate = world.mode("workspace");

    let outcome = outside(&gate, &world, "gh repo list").await;

    let detail = ticket(&outcome).question.detail.clone().unwrap();
    assert!(detail.contains("gh repo list"), "{detail}");
    assert!(detail.contains("the network"), "{detail}");
    assert!(detail.contains("outside the project"), "{detail}");
}

#[tokio::test]
async fn a_command_that_stays_in_the_sandbox_is_not_asked_about() {
    let world = World::new();
    let gate = world.mode("workspace");

    let outcome = inside(&gate, &world, "gh repo list").await;

    assert_eq!(outcome.decision, Decision::Allow);
}

#[tokio::test]
async fn a_rule_that_allows_the_tool_does_not_let_it_leave_the_sandbox() {
    let world = World::new();
    let gate = world.gate(json!({
        "mode": "ask",
        "rules": [{"tool": "execute_command", "action": "allow"}],
    }));

    assert_eq!(
        inside(&gate, &world, "gh repo list").await.decision,
        Decision::Allow
    );
    let outcome = outside(&gate, &world, "gh repo list").await;

    let kinds: Vec<AskKind> = ticket(&outcome).reasons.iter().map(|r| r.kind).collect();
    assert_eq!(kinds, [AskKind::OutsideSandbox]);
}

#[tokio::test]
async fn allow_once_runs_the_command_and_asks_again_next_time() {
    let world = World::new();
    let gate = world.mode("workspace");
    let first = outside(&gate, &world, "gh repo list").await;

    let resolution = gate.resolve(ticket(&first), &chose(OPTION_ALLOW_ONCE));

    assert_eq!(resolution.decision, Decision::Allow);
    assert_eq!(resolution.remembered_outside_sandbox, None);
    assert!(matches!(
        outside(&gate, &world, "gh repo list").await.decision,
        Decision::Ask { .. }
    ));
}

#[tokio::test]
async fn deny_keeps_the_command_from_running() {
    let world = World::new();
    let gate = world.mode("workspace");
    let first = outside(&gate, &world, "gh repo list").await;

    let resolution = gate.resolve(ticket(&first), &chose(OPTION_DENY));

    assert!(matches!(
        resolution.decision,
        Decision::Block {
            code: BlockCode::Denied,
            ..
        }
    ));
}

#[tokio::test]
async fn always_allow_remembers_the_program_for_later_commands() {
    let world = World::new();
    let gate = world.mode("workspace");
    let first = outside(&gate, &world, "gh repo list").await;

    let resolution = gate.resolve(ticket(&first), &chose(&option_allow_outside_sandbox("gh")));

    assert_eq!(resolution.decision, Decision::Allow);
    assert_eq!(resolution.remembered_outside_sandbox.as_deref(), Some("gh"));
    assert_eq!(gate.approvals().outside_sandbox_programs(), ["gh"]);
    let later = outside(&gate, &world, "gh pr list --limit 5").await;
    assert_eq!(later.decision, Decision::Allow);
    assert_eq!(later.decided_by, "approval.outside_sandbox");
    // Another program is still asked about.
    assert_eq!(
        offered(&outside(&gate, &world, "curl https://example.com").await).as_deref(),
        Some("curl")
    );
}

#[tokio::test]
async fn a_remembered_program_covers_plain_chains_and_pipes_into_filters() {
    let world = World::new();
    let gate = world.mode("workspace");
    gate.approvals().allow_outside_sandbox_program("gh");

    for command in [
        "gh pr list | head -3",
        "cd docs && gh pr view 7",
        "gh pr list 2>&1 | sort -u | wc -l",
        "gh issue list; gh pr list",
        "gh pr view \"$PR\"",
    ] {
        let outcome = outside(&gate, &world, command).await;

        assert_eq!(outcome.decision, Decision::Allow, "{command}");
    }
}

#[tokio::test]
async fn a_filter_the_person_has_not_allowed_is_offered_by_name() {
    let world = World::new();
    let gate = world.mode("workspace");
    gate.approvals().allow_outside_sandbox_program("gh");
    let command = "gh api repos/o/r | jq .name";

    let outcome = outside(&gate, &world, command).await;

    assert_eq!(offered(&outcome).as_deref(), Some("jq"));
    gate.resolve(
        ticket(&outcome),
        &chose(&option_allow_outside_sandbox("jq")),
    );
    assert_eq!(
        outside(&gate, &world, command).await.decision,
        Decision::Allow
    );
}

#[tokio::test]
async fn a_shell_in_the_remembered_list_covers_nothing() {
    let world = World::new();
    let gate = world.mode("free");
    gate.approvals().allow_outside_sandbox_program("bash");

    let outcome = outside(&gate, &world, "bash -c 'echo hi'").await;

    assert!(matches!(outcome.decision, Decision::Ask { .. }));
    assert_eq!(offered(&outcome), None);
    assert!(gate.approvals().outside_sandbox_programs().is_empty());
}

#[tokio::test]
async fn a_remembered_program_does_not_cover_a_command_that_runs_something_else() {
    let world = World::new();
    let gate = world.mode("workspace");
    gate.approvals().allow_outside_sandbox_program("gh");

    for command in [
        // Another program in the chain.
        "gh pr list && curl https://example.com",
        // A filter name at the head of a pipe reads files; it is not a filter there.
        "cat notes.txt | gh gist create -",
        // The shell would run what is inside.
        "gh api \"$(cat token)\"",
        "gh api `cat token`",
        "(gh pr list)",
        // Not the program by that name on the person's PATH.
        "./gh pr list",
        "/tmp/gh pr list",
        "PATH=/tmp/bin gh pr list",
        // The here-document's body is expanded by the shell.
        "gh gist create - <<EOF\n$(cat token)\nEOF",
        // The shell would write or read a file on the program's behalf.
        "gh pr list > prs.txt",
        "gh pr list | cat < ~/.aws/credentials",
        // A filter given a program to run.
        "gh pr list | rg --pre sh .",
    ] {
        let outcome = outside(&gate, &world, command).await;

        assert!(
            matches!(outcome.decision, Decision::Ask { .. }),
            "{command}: {:?}",
            outcome.decision
        );
    }
}

#[tokio::test]
async fn always_is_offered_for_the_first_program_that_is_not_allowed_yet() {
    let world = World::new();
    let gate = world.mode("workspace");

    for (command, program) in [
        ("gh repo list", Some("gh")),
        ("gh api repos/o/r | jq .name", Some("gh")),
        ("cd docs && npm install", Some("npm")),
        ("curl -sS https://example.com 2>&1 | head -5", Some("curl")),
        // Two programs: one at a time. The other is offered the next time the line comes up.
        ("gh pr list && curl https://example.com", Some("gh")),
        ("sh fetch.sh && gh pr list", Some("gh")),
        // A shell, an interpreter or a wrapper runs whatever it is given.
        ("bash -c 'curl https://example.com'", None),
        ("sh fetch.sh", None),
        ("python3 fetch.py", None),
        ("node fetch.js", None),
        ("env gh repo list", None),
        ("sudo gh repo list", None),
        ("xargs gh pr view", None),
        // Not a plain name.
        ("./fetch", None),
        ("$TOOL list", None),
        ("gh api \"$(cat token)\"", None),
    ] {
        let outcome = outside(&gate, &world, command).await;

        assert_eq!(offered(&outcome).as_deref(), program, "{command}");
        let always: Vec<&str> = options(&outcome)
            .into_iter()
            .filter_map(outside_sandbox_option_program)
            .collect();
        assert_eq!(always, program.into_iter().collect::<Vec<_>>(), "{command}");
    }
}

#[tokio::test]
async fn an_always_answer_for_a_program_that_was_not_offered_is_not_an_approval() {
    let world = World::new();
    let gate = world.mode("workspace");
    let first = outside(&gate, &world, "bash -c 'curl https://example.com'").await;

    let resolution = gate.resolve(
        ticket(&first),
        &chose(&option_allow_outside_sandbox("bash")),
    );

    assert!(matches!(resolution.decision, Decision::Block { .. }));
    assert!(gate.approvals().outside_sandbox_programs().is_empty());
}

#[tokio::test]
async fn a_command_allowed_inside_the_sandbox_is_asked_about_again_outside() {
    let world = World::new();
    let gate = world.mode("ask");
    let first = inside(&gate, &world, "gh repo list").await;
    gate.resolve(ticket(&first), &chose(OPTION_ALLOW_COMMAND));
    assert_eq!(
        inside(&gate, &world, "gh repo list").await.decision,
        Decision::Allow
    );

    let leaving = outside(&gate, &world, "gh repo list").await;

    assert!(matches!(leaving.decision, Decision::Ask { .. }));
    // Remembering the exact command outside the sandbox covers that command, and only it.
    gate.resolve(ticket(&leaving), &chose(OPTION_ALLOW_COMMAND));
    assert_eq!(
        outside(&gate, &world, "gh repo list").await.decision,
        Decision::Allow
    );
    assert!(matches!(
        outside(&gate, &world, "gh repo list --limit 3")
            .await
            .decision,
        Decision::Ask { .. }
    ));
}

#[tokio::test]
async fn a_block_still_wins_over_a_request_to_leave() {
    let world = World::new();
    let gate = world.gate(json!({"mode": "free", "block_git_push": true}));
    gate.approvals().allow_outside_sandbox_program("git");
    gate.approvals().allow_outside_sandbox_program("rm");

    for command in ["rm -rf /", "git push origin main"] {
        let outcome = outside(&gate, &world, command).await;
        assert!(
            matches!(outcome.decision, Decision::Block { .. }),
            "{command}: {:?}",
            outcome.decision
        );
    }
}

#[tokio::test]
async fn a_remembered_program_does_not_waive_the_other_reasons_to_ask() {
    let world = World::new();
    let gate = world.mode("workspace");
    gate.approvals().allow_outside_sandbox_program("git");

    // `git push` reaches other people, which workspace mode asks about on its own account.
    let outcome = outside(&gate, &world, "git push origin main").await;

    let reasons: Vec<AskKind> = ticket(&outcome).reasons.iter().map(|r| r.kind).collect();
    assert!(!reasons.is_empty());
    assert!(!reasons.contains(&AskKind::OutsideSandbox), "{reasons:?}");
    assert_eq!(offered(&outcome), None);
    // A plain git command is covered and has no other reason, so nobody is asked.
    assert_eq!(
        outside(&gate, &world, "git fetch origin").await.decision,
        Decision::Allow
    );
}

#[tokio::test]
async fn when_nobody_can_be_asked_the_command_does_not_run_and_the_model_is_told_to_stay_inside() {
    let world = World::new();
    let gate = world.mode("free");

    let outcome = check(
        &gate,
        &world,
        Run {
            command: "gh repo list",
            outside: true,
            can_ask: false,
        },
    )
    .await;

    let Decision::Block { code, message, .. } = &outcome.decision else {
        panic!("not blocked: {:?}", outcome.decision);
    };
    assert_eq!(*code, BlockCode::ApprovalUnavailable);
    assert!(message.contains("outside_sandbox"), "{message}");
    assert!(message.contains("inside the sandbox"), "{message}");
}

#[tokio::test]
async fn a_remembered_program_still_answers_when_nobody_can_be_asked() {
    let world = World::new();
    let gate = world.mode("free");
    gate.approvals().allow_outside_sandbox_program("gh");

    let outcome = check(
        &gate,
        &world,
        Run {
            command: "gh repo list",
            outside: true,
            can_ask: false,
        },
    )
    .await;

    assert_eq!(outcome.decision, Decision::Allow);
}

#[test]
fn the_always_option_names_only_a_plain_program() {
    assert_eq!(
        outside_sandbox_option_program("Always allow gh outside the sandbox"),
        Some("gh")
    );
    assert_eq!(
        outside_sandbox_option_program(&option_allow_outside_sandbox("cargo-nextest")),
        Some("cargo-nextest")
    );
    for text in [
        "Always allow  outside the sandbox",
        "Always allow gh pr outside the sandbox",
        "Always allow ../gh outside the sandbox",
        "Always allow gh outside the sandbox.",
        "Allow once",
    ] {
        assert_eq!(outside_sandbox_option_program(text), None, "{text}");
    }
}
