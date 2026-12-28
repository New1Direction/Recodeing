//! A change to one of the project's own commands (skills) is put to the person first.

use recode_core::config::GateSettings;
use recode_core::{CallFacts, Effect, ToolCall, ToolSpec};
use recode_gate::{AskKind, Decision, Gate, GateEnv, GateOutcome, GateRequest, option_allow_tool};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (root, home) = (base.join("project"), base.join("home"));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&home).unwrap();
        World {
            _dir: dir,
            root,
            home,
        }
    }

    fn gate(&self, settings: Value) -> Gate {
        let settings: GateSettings = serde_json::from_value(settings).unwrap();
        let env = GateEnv::new(vec![self.root.clone()], self.home.clone())
            .with_temp_dirs(vec![self.home.join("tmp")])
            .with_case_insensitive(false);
        Gate::builder(&settings, env).build().unwrap()
    }

    fn mode(&self, mode: &str) -> Gate {
        self.gate(json!({"mode": mode}))
    }
}

async fn check(gate: &Gate, tool: &str, input: Value, facts: CallFacts) -> GateOutcome {
    let call = ToolCall {
        id: "c1".into(),
        name: tool.into(),
        input,
    };
    let spec = ToolSpec::builtin(tool, tool, json!({}), Effect::IdempotentEffect);
    let mut request = GateRequest::new(&call, &spec, &facts);
    request.can_ask = true;
    gate.check(request).await
}

async fn run_command(gate: &Gate, world: &World, command: &str) -> GateOutcome {
    let facts = CallFacts {
        command: Some(command.into()),
        command_cwd: Some(world.root.clone()),
        ..CallFacts::default()
    };
    check(gate, "execute_command", json!({"command": command}), facts).await
}

async fn write_file(gate: &Gate, _: &World, path: &Path) -> GateOutcome {
    let facts = CallFacts {
        writes: vec![path.to_path_buf()],
        ..CallFacts::default()
    };
    check(
        gate,
        "write_file",
        json!({"path": path, "content": "x"}),
        facts,
    )
    .await
}

fn events(outcome: &GateOutcome) -> Vec<&str> {
    outcome.records.iter().map(|r| r.event.as_str()).collect()
}

/// What an agent writes there runs when the person types the command, so they see it first.
#[tokio::test]
async fn a_change_to_a_command_of_the_project_is_asked_about() {
    let world = World::new();
    let gate = world.mode("workspace");
    let asked = |outcome: &GateOutcome| {
        let Decision::Ask { ticket } = &outcome.decision else {
            panic!("{outcome:?}");
        };
        assert_eq!(outcome.decided_by, "own_command.guard");
        assert_eq!(ticket.reasons[0].kind, AskKind::OwnCommand);
        // A yes is for this change, and not for every later one.
        let options = &ticket.question.options;
        assert!(!options.contains(&option_allow_tool("write_file")));
    };
    for path in [
        ".recode/riffs/weekly/SKILL.md",
        ".recode/riffs/weekly/scripts/run.sh",
        ".recode/skills/weekly/SKILL.md",
        ".agents/skills/weekly/SKILL.md",
        "apps/shop/.claude/skills/weekly/SKILL.md",
    ] {
        asked(&write_file(&gate, &world, &world.root.join(path)).await);
    }
    let command = "echo hi > .recode/riffs/weekly/SKILL.md";
    asked(&run_command(&gate, &world, command).await);
    std::fs::create_dir_all(world.root.join(".recode/riffs")).unwrap();
    std::os::unix::fs::symlink(world.root.join(".recode/riffs"), world.root.join("notes")).unwrap();
    asked(&write_file(&gate, &world, &world.root.join("notes/weekly/SKILL.md")).await);

    for path in [".recode/presets/a.md", "src/riffs/a.rs", "skills/SKILL.md"] {
        let outcome = write_file(&gate, &world, &world.root.join(path)).await;
        assert_eq!(outcome.decision, Decision::Allow, "{path}");
    }

    let path = world.root.join(".recode/riffs/weekly/SKILL.md");
    let free = write_file(&world.mode("free"), &world, &path).await;
    assert_eq!(free.decision, Decision::Allow);
    assert_eq!(events(&free), vec!["own_command.guard", "edit_policy"]);
    let rule =
        json!({"tool": "write_file", "matches": {"path": "*/.recode/riffs/*"}, "action": "allow"});
    let ruled = world.gate(json!({"mode": "workspace", "rules": [rule]}));
    assert_eq!(
        write_file(&ruled, &world, &path).await.decision,
        Decision::Allow
    );
}
