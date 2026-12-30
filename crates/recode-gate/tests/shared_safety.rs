//! The safety rules that Recodeing's second engine, Solo (`solo/`), has as well, on cases that both
//! engines' tests read: which files are guarded, which key stores a command may not read, and what
//! becomes of a command line in each mode. Solo's side is `solo/tests/test_guard.cpp`. Where the
//! two answer differently, the case holds both answers and says why.
//!
//! Every case goes through the whole gate. Nothing is run.

use recode_core::config::GateSettings;
use recode_core::{CallFacts, Effect, ToolCall, ToolSpec};
use recode_gate::paths::normalize;
use recode_gate::{BlockCode, Decision, Gate, GateEnv, GateRequest};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const MODES: [&str; 3] = ["ask", "workspace", "free"];

/// A home folder and a project in one temporary folder, under the names the cases use.
struct World {
    _dir: tempfile::TempDir,
    base: PathBuf,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        for folder in ["home", "project", "scratch"] {
            std::fs::create_dir(base.join(folder)).unwrap();
        }
        World { _dir: dir, base }
    }

    fn place(&self, name: &str) -> String {
        self.base.join(name).display().to_string()
    }

    /// `text` with the folders it names by placeholder written out.
    fn fill(&self, text: &str) -> String {
        text.replace("{config}", &self.place("home/.config/recode"))
            .replace("{data}", &self.place("home/.local/share/recode"))
            .replace("{home}", &self.place("home"))
            .replace("{project}", &self.place("project"))
    }

    /// The path a case means: `~/x` is in the home folder, `x` in the project.
    fn path(&self, given: &str) -> PathBuf {
        let given = self.fill(given);
        match given.strip_prefix('~') {
            Some(rest) => PathBuf::from(self.place("home") + rest),
            None => self.base.join("project").join(given),
        }
    }

    fn gate(&self, mode: &str, setting: Option<&str>) -> Gate {
        self.gate_of("project", mode, setting)
    }

    /// The gate of a project that is the folder `root` of this world.
    fn gate_of(&self, root: &str, mode: &str, setting: Option<&str>) -> Gate {
        let mut settings = json!({ "mode": mode });
        if let Some(name) = setting {
            settings[name] = json!(true);
        }
        let settings: GateSettings = serde_json::from_value(settings).unwrap();
        // The temporary folder that holds this world must not count as one: deleting there is routine.
        let mut env = GateEnv::new(vec![self.base.join(root)], self.base.join("home"))
            .with_temp_dirs(vec![self.base.join("scratch")])
            .with_case_insensitive(true);
        env.config_dir = Some(self.path("{config}"));
        env.data_dir = Some(self.path("{data}"));
        Gate::new(&settings, env).unwrap()
    }

    async fn decide(&self, gate: &Gate, tool: &str, facts: CallFacts) -> Decision {
        let call = ToolCall {
            id: "call_1".to_string(),
            name: tool.to_string(),
            input: json!({}),
        };
        let spec = ToolSpec::builtin(
            tool,
            "test tool",
            json!({"type": "object"}),
            Effect::NonIdempotentEffect,
        );
        let project = self.base.join("project");
        let request = GateRequest::new(&call, &spec, &facts).cwd(&project);
        gate.check(request).await.decision
    }
}

fn cases(vectors: &str) -> Vec<Value> {
    cases_in(vectors, "cases")
}

fn cases_in(vectors: &str, list: &str) -> Vec<Value> {
    let vectors: Value = serde_json::from_str(vectors).unwrap();
    vectors[list].as_array().unwrap().clone()
}

fn texts<'a>(case: &'a Value, member: &str) -> Vec<&'a str> {
    let list = case[member].as_array().unwrap();
    list.iter().map(|text| text.as_str().unwrap()).collect()
}

/// An answer for each of [`MODES`]: three words, or one that stands for all of them.
fn answers(answer: &Value) -> Vec<&str> {
    match answer.as_array() {
        Some(each) => each.iter().map(|text| text.as_str().unwrap()).collect(),
        None => vec![answer.as_str().unwrap(); MODES.len()],
    }
}

/// The code a refusal under the case's rule has to carry.
fn refusal(rule: &Value) -> Option<BlockCode> {
    match rule.as_str()? {
        "destroys" => Some(BlockCode::CatastrophicCommand),
        "guarded" => Some(BlockCode::GuardedFile),
        "publishes" => Some(BlockCode::OutwardCommandBlocked),
        other => panic!("no rule is called {other}"),
    }
}

const GUARDED_FILES: &str = include_str!("../../recode-tape/tests/recode-guarded-files-v1.json");
const KEY_STORES: &str = include_str!("../../recode-tape/tests/recode-key-stores-v1.json");
const COMMANDS: &str = include_str!("../../recode-tape/tests/recode-command-guard-v1.json");

#[test]
fn a_case_where_the_engines_differ_says_why() {
    let all = [GUARDED_FILES, KEY_STORES, COMMANDS]
        .into_iter()
        .flat_map(cases);
    for case in all.chain(cases_in(GUARDED_FILES, "home_cases")) {
        let differs = answers(&case["rust"]) != answers(&case["solo"]);
        let says_why = case["why"].as_str().is_some_and(|why| !why.is_empty());
        assert!(says_why || !differs, "{}", case["name"]);
    }
}

#[tokio::test]
async fn files_are_guarded_as_the_shared_cases_say() {
    let world = World::new();
    let mut wrong = Vec::new();
    let in_home = cases_in(GUARDED_FILES, "home_cases");
    let in_home = in_home.into_iter().map(|case| ("home", case));
    let all = cases(GUARDED_FILES)
        .into_iter()
        .map(|case| ("project", case));
    for (root, case) in all.chain(in_home) {
        for mode in MODES {
            let gate = world.gate_of(root, mode, None);
            for path in texts(&case, "paths") {
                let path = world.path(path);
                // What the agent asks before a file tool reads (recode-agent/src/agent/tool_finish.rs).
                let normal = normalize(&path, &world.base);
                let read = gate.guarded().check_for_file_tool(&normal);
                let facts = CallFacts {
                    writes: vec![path.clone()],
                    ..CallFacts::default()
                };
                let write = world.decide(&gate, "a_file_tool", facts).await;
                let is_write_refused = matches!(
                    write,
                    Decision::Block {
                        code: BlockCode::GuardedFile,
                        ..
                    }
                );
                let want = case["rust"] == "refuse";
                if is_write_refused != want || read.is_some() != want {
                    wrong.push(format!("{path:?} in {mode}: {write:?}, {read:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn commands_are_kept_from_the_key_stores_the_shared_cases_name() {
    let world = World::new();
    let make = |path: &Path| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    };
    let vectors: Value = serde_json::from_str(KEY_STORES).unwrap();
    for case in cases(KEY_STORES) {
        for path in texts(&case, "paths") {
            make(&world.path(path));
        }
    }
    for (link, target) in vectors["links"].as_object().unwrap() {
        let link = world.path(link);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(world.path(target.as_str().unwrap()), link).unwrap();
    }

    let hidden = world.gate("workspace", None).command_unreadable();

    for case in cases(KEY_STORES) {
        for path in texts(&case, "paths") {
            let real = std::fs::canonicalize(world.path(path)).unwrap();
            let answer = match hidden.iter().any(|store| real.starts_with(store)) {
                true => "hidden",
                false => "readable",
            };
            assert_eq!(case["rust"], answer, "{path}: {hidden:?}");
        }
    }
}

#[tokio::test]
async fn commands_are_answered_as_the_shared_cases_say() {
    let world = World::new();
    let mut wrong = Vec::new();
    for case in cases(COMMANDS) {
        let code = refusal(&case["rule"]);
        let mut expected = vec![(None, answers(&case["rust"]))];
        for (setting, answer) in case["rust_with"].as_object().into_iter().flatten() {
            expected.push((Some(setting.as_str()), answers(answer)));
        }
        for (setting, expected) in expected {
            for (mode, want) in MODES.iter().zip(expected) {
                let gate = world.gate(mode, setting);
                for command in texts(&case, "commands") {
                    let facts = CallFacts {
                        command: Some(world.fill(command)),
                        command_cwd: Some(world.base.join("project")),
                        ..CallFacts::default()
                    };
                    let decision = world.decide(&gate, "execute_command", facts).await;
                    let is_right = match (&decision, want) {
                        (Decision::Allow, "run") | (Decision::Ask { .. }, "ask") => true,
                        (Decision::Block { code: got, .. }, "refuse") => Some(*got) == code,
                        _ => false,
                    };
                    if !is_right {
                        wrong.push(format!(
                            "{command:?} in {mode} with {setting:?}: want {want}, got {decision:?}"
                        ));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The booth keeps what git runs or follows from a command. The rest of a `.git` folder a command may change as before.
#[tokio::test]
async fn a_command_may_change_what_a_file_tool_leaves_alone_in_a_git_folder() {
    let world = World::new();
    let gate = world.gate("free", None);
    for command in [
        "rm .git/index.lock",
        "rm -rf vendor/lib/.git",
        "echo build >> .git/info/exclude",
    ] {
        let facts = CallFacts {
            command: Some(command.to_string()),
            command_cwd: Some(world.base.join("project")),
            ..CallFacts::default()
        };
        let decision = world.decide(&gate, "execute_command", facts).await;
        assert!(
            matches!(decision, Decision::Allow),
            "{command}: {decision:?}"
        );
    }
}
