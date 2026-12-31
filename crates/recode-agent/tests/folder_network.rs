//! "Allow the network in this folder", end to end through the agent: the command that asked to leave runs in the
//! sandbox with the network on, later ones too, and the answer is kept for the folder.
//!
//! The launcher here is a script that writes down how each command is confined and then runs it. A command that is
//! not in its list ran outside.
#![cfg(unix)]

use recode_agent::{Agent, ApprovalRequest, Update};
use recode_core::config::{BoothNetwork, GateMode};
use recode_core::{Answer, CancellationToken, Question};
use recode_ext::folder_network::{self, NetworkFrom, NetworkRule};
use recode_llm::{MockProvider, MockStep};
use recode_tools::{Booth, ExecutionOptions};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;

const NETWORK: &str = "Allow the network in this folder";
const ONCE: &str = "Allow once";
const ALWAYS_TOUCH: &str = "Always allow touch outside the sandbox";
const LAUNCHER: &str = r#"#!/bin/sh
net=none
while [ "$1" != "--" ]; do
  [ "$1" = "--net" ] && net=$2
  shift
done
shift
for last; do :; done
echo "$net $last" >> "$(dirname "$0")/confined"
exec "$@"
"#;

/// Nobody chose anything, so an answer for the folder counts.
const NOBODY: NetworkRule = NetworkRule {
    commands: BoothNetwork::Deny,
    from: NetworkFrom::Default,
    folder_counts: true,
};

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let world = Self { dir };
        for folder in ["app", "other", "bin"] {
            std::fs::create_dir(world.at(folder)).unwrap();
        }
        let launcher = world.at("bin/launcher");
        std::fs::write(&launcher, LAUNCHER).unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn file(&self) -> PathBuf {
        self.at("data/sandbox-network.json")
    }

    /// An agent in `folder` that reads the saved answer, as a new conversation does.
    fn agent(&self, folder: &str, commands: &[(&str, bool)]) -> Agent {
        let allowed = folder_network::is_allowed(&self.file(), &self.at(folder)).unwrap();
        let rule = match allowed {
            true => NetworkRule {
                commands: BoothNetwork::Allow,
                from: NetworkFrom::Folder,
                folder_counts: true,
            },
            false => NOBODY,
        };
        let mut agent = self.agent_without(folder, commands);
        agent.set_folder_network(rule, Some(self.file()), None);
        agent
    }

    /// An agent that was told nothing about the folder's network.
    fn agent_without(&self, folder: &str, commands: &[(&str, bool)]) -> Agent {
        let call = |(command, outside): &(&str, bool)| {
            let input = json!({"command": command, "outside_sandbox": outside});
            MockStep::tool("execute_command", input)
        };
        let mut steps: Vec<MockStep> = commands.iter().map(call).collect();
        steps.push(MockStep::text("Done."));
        let provider = Arc::new(MockProvider::with_steps("mock", steps));
        let mut agent = Agent::new(provider, "mock", &self.at(folder), &self.at("home")).unwrap();
        agent.set_gate_mode(GateMode::Workspace).unwrap();
        agent.set_execution_options(ExecutionOptions {
            booth: Booth::Required,
            launcher: Some(self.at("bin/launcher")),
            ..ExecutionOptions::default()
        });
        agent
    }

    /// The commands that ran in the sandbox so far, each after what it could reach.
    fn confined(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.at("bin/confined")).unwrap_or_default();
        text.lines().map(str::to_string).collect()
    }
}

/// What a turn showed.
#[derive(Default)]
struct Seen {
    asked: Vec<Question>,
    results: Vec<String>,
    notices: Vec<String>,
}

impl Seen {
    fn options(&self) -> Vec<Vec<&str>> {
        let of = self.asked.iter();
        of.map(|question| question.options.iter().map(String::as_str).collect())
            .collect()
    }
}

/// One turn with a live front end that gives `answers` in order.
async fn turn(agent: &mut Agent, answers: &[&str]) -> Seen {
    turn_while(agent, answers, |_| {}).await
}

/// `after` hears how many commands have ended, after each.
async fn turn_while(agent: &mut Agent, answers: &[&str], mut after: impl FnMut(usize)) -> Seen {
    let mut seen = Seen::default();
    let (choices, _choice_receiver) = mpsc::channel(1);
    let (approvals, mut receiver) = mpsc::channel::<ApprovalRequest>(1);
    let (results, notices) = (&mut seen.results, &mut seen.notices);
    let turn = agent.turn_observed_with_interactions(
        "Run the commands",
        |update| match update {
            Update::ToolResult(output) => {
                results.push(output.text());
                after(results.len());
            }
            Update::Notice(text) => notices.push(text.to_string()),
            _ => {}
        },
        |_| {},
        choices,
        Some(approvals),
        CancellationToken::new(),
    );
    let answering = async {
        let mut asked = Vec::new();
        let mut answers = answers.iter();
        while let Some(request) = receiver.recv().await {
            asked.push(request.question.clone());
            let value = answers.next().expect("an unexpected question").to_string();
            request.answer(Answer::Chose { value }).unwrap();
        }
        assert!(answers.next().is_none(), "a question was expected");
        asked
    };
    let (result, asked) = tokio::join!(turn, answering);
    result.unwrap();
    seen.asked = asked;
    seen
}

#[tokio::test]
async fn one_answer_keeps_the_commands_of_the_folder_in_the_sandbox_with_the_network_on() {
    let world = World::new();
    let commands = [
        ("touch before.txt", false),
        ("touch one.txt", true),
        ("touch two.txt", true),
        ("touch three.txt", false),
    ];
    let mut agent = world.agent("app", &commands);

    let seen = turn(&mut agent, &[NETWORK]).await;

    assert_eq!(seen.options(), [[ONCE, NETWORK, ALWAYS_TOUCH, "Deny"]]);
    let expected = [
        "deny touch before.txt",
        "allow touch one.txt",
        "allow touch two.txt",
        "allow touch three.txt",
    ];
    assert_eq!(world.confined(), expected);
    // Whoever asked to leave is told that it did not.
    let told = |result: &String| result.contains("ran in the sandbox, with the network on");
    let told: Vec<bool> = seen.results.iter().map(told).collect();
    assert_eq!(told, [false, true, true, false], "{:#?}", seen.results);

    // A later conversation in the folder asks nothing, and one elsewhere does.
    let seen = turn(&mut world.agent("app", &[("touch four.txt", true)]), &[]).await;
    assert!(seen.asked.is_empty());
    assert_eq!(world.confined().last().unwrap(), "allow touch four.txt");
    let mut other = world.agent("other", &[("touch x.txt", true), ("touch y.txt", false)]);
    let seen = turn(&mut other, &["Deny"]).await;
    assert_eq!(seen.options(), [[ONCE, NETWORK, ALWAYS_TOUCH, "Deny"]]);
    assert_eq!(world.confined().last().unwrap(), "deny touch y.txt");
}

#[tokio::test]
async fn a_command_that_needs_more_than_the_network_is_asked_about_as_before() {
    let world = World::new();
    let commands = [
        ("touch one.txt; exit 3", true),
        ("touch one.txt; exit 3", true),
        ("touch two.txt", false),
        ("touch two.txt", true),
    ];
    let mut agent = world.agent("app", &commands);

    let seen = turn(&mut agent, &[NETWORK, ONCE, ONCE]).await;

    // Each ran in the sandbox once with the network on, which is why it is asked about now.
    let before = vec![ONCE, ALWAYS_TOUCH, "Deny"];
    let first = vec![ONCE, NETWORK, ALWAYS_TOUCH, "Deny"];
    assert_eq!(seen.options(), [first, before.clone(), before]);
    let confined = ["allow touch one.txt; exit 3", "allow touch two.txt"];
    assert_eq!(world.confined(), confined);
    assert!(
        seen.results[0].contains("send it again as it was"),
        "{}",
        seen.results[0]
    );
}

#[tokio::test]
async fn what_may_always_leave_still_does() {
    let world = World::new();
    let mut agent = world.agent("app", &[("touch one.txt", true)]);
    agent.set_outside_sandbox_file(world.at("data/outside-sandbox.json"));
    turn(&mut agent, &[ALWAYS_TOUCH]).await;
    folder_network::set(&world.file(), &world.at("app"), true).unwrap();

    let mut later = world.agent("app", &[("touch two.txt", true)]);
    later.set_outside_sandbox_file(world.at("data/outside-sandbox.json"));
    let seen = turn(&mut later, &[]).await;

    assert!(seen.asked.is_empty() && world.confined().is_empty());
    assert!(world.at("app/two.txt").exists(), "it ran outside");
}

#[tokio::test]
async fn where_the_answer_would_not_count_it_is_not_offered() {
    let world = World::new();
    let commands = [("touch one.txt", true), ("touch two.txt", false)];
    let stands_above = |commands, from| NetworkRule {
        commands,
        from,
        folder_counts: false,
    };
    for (rule, network) in [
        (stands_above(BoothNetwork::Deny, NetworkFrom::Flag), "deny"),
        (
            stands_above(BoothNetwork::Deny, NetworkFrom::Project),
            "deny",
        ),
        (
            stands_above(BoothNetwork::Allow, NetworkFrom::Flag),
            "allow",
        ),
    ] {
        let mut agent = world.agent_without("app", &commands);
        agent.set_execution_options(ExecutionOptions {
            booth: Booth::Required,
            launcher: Some(world.at("bin/launcher")),
            network: rule.commands,
            ..ExecutionOptions::default()
        });
        agent.set_folder_network(rule, Some(world.file()), None);
        let seen = turn(&mut agent, &["Deny"]).await;
        assert_eq!(seen.options(), [[ONCE, ALWAYS_TOUCH, "Deny"]], "{rule:?}");
        let last = world.confined().last().unwrap().clone();
        assert_eq!(last, format!("{network} touch two.txt"));
    }
    let seen = turn(&mut world.agent_without("app", &commands), &["Deny"]).await;
    assert_eq!(seen.options(), [[ONCE, ALWAYS_TOUCH, "Deny"]]);

    // The person allowed the folder and the project says `loopback`: the stricter one holds, for this agent alone.
    let mut agent = world.agent_without("app", &commands);
    let limited = stands_above(BoothNetwork::Loopback, NetworkFrom::Project);
    agent.set_folder_network(limited, Some(world.file()), None);
    let before = world.confined().len();
    let seen = turn(&mut agent, &["Deny"]).await;
    let ran = world.confined().split_off(before);
    if recode_ffi::probe_jail().unwrap().net_loopback {
        assert_eq!(ran, ["loopback touch two.txt"]);
    } else {
        // Linux cannot limit a command to this machine. It is refused, and does not run with more than that.
        assert!(ran.is_empty(), "{ran:?}");
        let refused = seen.results.last().unwrap();
        assert!(refused.contains("command did not run"), "{refused}");
    }
}

/// "Off" could not take back one that is in no file: it would say so and change nothing.
#[tokio::test]
async fn an_answer_that_cannot_be_kept_counts_for_its_command_only() {
    let commands = [
        ("touch one.txt", true),
        ("touch two.txt", false),
        ("touch three.txt", true),
    ];
    // The file is damaged, or a file is where its folder should be.
    for is_damaged in [true, false] {
        let world = World::new();
        let file = world.file();
        let (held, place) = match is_damaged {
            true => ("{ not json", file.clone()),
            false => ("not a folder", world.at("data")),
        };
        std::fs::create_dir_all(place.parent().unwrap()).unwrap();
        std::fs::write(&place, held).unwrap();
        let mut agent = world.agent_without("app", &commands);
        let problem = "The folders could not be read.".to_string();
        agent.set_folder_network(NOBODY, Some(file), Some(problem.clone()));

        let seen = turn(&mut agent, &[NETWORK, "Deny"]).await;

        assert_eq!(
            world.confined(),
            ["allow touch one.txt", "deny touch two.txt"]
        );
        assert_eq!(std::fs::read_to_string(&place).unwrap(), held);
        assert_eq!(agent.command_network(), BoothNetwork::Deny);
        let told = seen.notices.join("\n");
        for part in [&problem, "sandbox-network.json", "for this command only"] {
            assert!(told.contains(part), "{told}");
        }

        // Nor does the switch turn it on, before the caller has kept it.
        agent.allow_network_in_folder(true);
        assert_eq!(agent.command_network(), BoothNetwork::Deny);
    }

    // A run that saves nothing has no file, and nobody else decides for it.
    let world = World::new();
    let mut agent = world.agent_without("app", &commands);
    agent.set_folder_network(NOBODY, None, None);
    let seen = turn(&mut agent, &[NETWORK]).await;
    assert!(seen.notices.is_empty(), "{:?}", seen.notices);
    assert_eq!(world.confined().len(), 3);
    assert_eq!(agent.command_network(), BoothNetwork::Allow);
}

#[tokio::test]
async fn the_switch_holds_from_the_next_command() {
    let world = World::new();
    let one = [("touch one.txt", false)];
    let keep = |allowed| folder_network::set(&world.file(), &world.at("app"), allowed).unwrap();
    let mut agent = world.agent("app", &one);

    keep(true);
    agent.allow_network_in_folder(true);
    turn(&mut agent, &[]).await;
    assert_eq!(world.confined(), ["allow touch one.txt"]);

    keep(false);
    let mut agent = world.agent("app", &one);
    keep(true);
    agent.allow_network_in_folder(true);
    agent.allow_network_in_folder(false);
    turn(&mut agent, &[]).await;
    assert_eq!(world.confined()[1], "deny touch one.txt");

    // One that is kept can be taken back elsewhere.
    folder_network::set(&world.file(), &world.at("app"), true).unwrap();
    let mut agent = world.agent_without("app", &one);
    agent.set_folder_network(NOBODY, Some(world.file()), None);
    agent.allow_network_in_folder(true);
    assert_eq!(agent.command_network(), BoothNetwork::Allow);
    folder_network::set(&world.file(), &world.at("app"), false).unwrap();
    assert_eq!(agent.command_network(), BoothNetwork::Deny);

    // A flag stands above the switch.
    let mut agent = world.agent_without("app", &one);
    let flag = NetworkRule {
        commands: BoothNetwork::Deny,
        from: NetworkFrom::Flag,
        folder_counts: false,
    };
    agent.set_folder_network(flag, Some(world.file()), None);
    agent.allow_network_in_folder(true);
    turn(&mut agent, &[]).await;
    assert_eq!(world.confined()[2], "deny touch one.txt");
}

/// In a terminal or in another window.
#[tokio::test]
async fn an_answer_that_is_taken_back_elsewhere_does_not_count_for_the_next_command() {
    let world = World::new();
    folder_network::set(&world.file(), &world.at("app"), true).unwrap();
    let commands = [
        ("touch one.txt", false),
        ("touch two.txt", false),
        ("touch three.txt", true),
        ("touch four.txt", false),
    ];
    let mut agent = world.agent("app", &commands);

    let seen = turn_while(&mut agent, &[NETWORK], |ended| {
        if ended == 1 {
            folder_network::set(&world.file(), &world.at("app"), false).unwrap();
        }
    })
    .await;

    let expected = [
        "allow touch one.txt",
        "deny touch two.txt",
        "allow touch three.txt",
        "allow touch four.txt",
    ];
    assert_eq!(world.confined(), expected);
    // The person is told once, and can give the answer again.
    let told = seen
        .notices
        .iter()
        .filter(|said| said.contains("turned off"));
    assert_eq!(told.count(), 1, "{:?}", seen.notices);
    assert_eq!(seen.options(), [[ONCE, NETWORK, ALWAYS_TOUCH, "Deny"]]);
}

#[tokio::test]
async fn a_run_that_cannot_ask_uses_the_saved_answer() {
    let world = World::new();
    folder_network::set(&world.file(), &world.at("app"), true).unwrap();
    let mut agent = world.agent("app", &[("touch one.txt", true)]);

    agent.turn("Run the command", |_| {}).await.unwrap();

    assert_eq!(world.confined(), ["allow touch one.txt"]);
}

/// The check of `--until` runs in the sandbox when the person asks for that.
#[tokio::test]
async fn the_persons_own_check_in_the_sandbox_has_the_network_too() {
    let world = World::new();
    folder_network::set(&world.file(), &world.at("app"), true).unwrap();
    let mut agent = world.agent("app", &[]);
    agent.set_keep_rolling(Some(recode_agent::KeepRolling {
        command: "touch checked.txt".into(),
        limit: std::time::Duration::from_secs(60),
        lock_tests: false,
        sandboxed: true,
    }));

    turn(&mut agent, &[]).await;

    let ran: Vec<String> = world.confined();
    assert!(
        ran.contains(&"allow touch checked.txt".to_string()),
        "{ran:?}"
    );
    let nets: Vec<&str> = ran
        .iter()
        .filter_map(|line| line.split(' ').next())
        .collect();
    assert!(nets.iter().all(|net| *net == "allow"), "{ran:?}");
}
