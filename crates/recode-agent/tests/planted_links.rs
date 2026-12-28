//! A command can put a link where the agent keeps or reads a file of its own. What the link leads to is not read and stays
//! as it is.
#![cfg(unix)]

use recode_agent::{Agent, Update};
use recode_core::config::{GateMode, GateSettings};
use recode_llm::{MockProvider, MockStep};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

const SAVED: &str = "saved\n";
const PRIVATE: &str = "# For nobody else\n- [ ] a private item\n";

/// A project, and a folder beside it with files of the same names.
struct Places {
    _temp: tempfile::TempDir,
    top: PathBuf,
}

impl Places {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        for (place, text) in [("project", SAVED), ("outside", PRIVATE)] {
            fs::create_dir_all(top.join(place).join("src")).unwrap();
            for file in ["top.md", "src/in.md"] {
                fs::write(top.join(place).join(file), text).unwrap();
            }
        }
        // It is not there when the checkpoint is made, so going back removes it.
        fs::write(top.join("outside/src/new.md"), PRIVATE).unwrap();
        Self { _temp: temp, top }
    }

    fn project(&self) -> PathBuf {
        self.top.join("project")
    }

    /// Moves `place` away and puts a link to `target` where it was.
    fn replace(&self, place: &str, target: &str) {
        fs::rename(self.top.join(place), self.top.join("moved")).unwrap();
        symlink(self.top.join(target), self.top.join(place)).unwrap();
    }

    fn outside(&self) -> BTreeMap<PathBuf, String> {
        let folders = ["outside", "outside/src"].map(|folder| self.top.join(folder));
        let entries = folders
            .iter()
            .flat_map(|folder| fs::read_dir(folder).unwrap());
        let files = entries.map(|entry| entry.unwrap().path());
        let files = files.filter(|file| file.is_file());
        files
            .map(|file| (file.clone(), fs::read_to_string(file).unwrap()))
            .collect()
    }
}

/// An agent whose model makes `calls`, one in each turn.
fn agent(project: &Path, calls: Vec<MockStep>) -> (Agent, Arc<MockProvider>) {
    let steps = calls
        .into_iter()
        .flat_map(|call| [call, MockStep::text("Done.")]);
    agent_with(project, steps.collect())
}

fn agent_with(project: &Path, steps: Vec<MockStep>) -> (Agent, Arc<MockProvider>) {
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "mock", project, project).unwrap();
    let settings = GateSettings {
        mode: GateMode::Free,
        ..GateSettings::default()
    };
    agent.set_gate_settings(settings).unwrap();
    (agent, provider)
}

/// What came of the call in the next turn.
async fn turn(agent: &mut Agent, provider: &MockProvider) -> String {
    let ended = agent.turn("go on", |_| {}).await;
    let requests = provider.requests();
    let told = requests.last().and_then(|request| request.messages.last());
    match ended {
        Ok(()) => format!("{:?}", told.unwrap().blocks),
        Err(error) => format!("is_error: true, {error}"),
    }
}

fn save_and_restore() -> Vec<MockStep> {
    let paths = ["top.md", "src/in.md", "src/new.md"];
    let calls: [Value; 2] = [
        json!({"action": "save", "name": "base", "paths": paths}),
        json!({"action": "restore", "name": "base"}),
    ];
    calls.map(|call| MockStep::tool("checkpoint", call)).into()
}

#[tokio::test]
async fn a_checkpoint_puts_the_files_of_the_project_back() {
    let places = Places::new();
    let project = places.project();
    let (mut agent, provider) = agent(&project, save_and_restore());
    let saved = turn(&mut agent, &provider).await;
    assert!(saved.contains("is_error: false"), "{saved}");
    fs::write(project.join("top.md"), "changed\n").unwrap();
    fs::remove_file(project.join("src/in.md")).unwrap();
    fs::write(project.join("src/new.md"), "new\n").unwrap();

    let restored = turn(&mut agent, &provider).await;

    assert!(restored.contains("is_error: false"), "{restored}");
    for file in ["top.md", "src/in.md"] {
        assert_eq!(fs::read_to_string(project.join(file)).unwrap(), SAVED);
    }
    assert!(!project.join("src/new.md").exists());
}

#[tokio::test]
async fn a_checkpoint_is_not_put_back_where_a_link_leads() {
    for (place, target) in [
        ("project/top.md", "outside/none.md"),
        ("project/top.md", "outside/top.md"),
        ("project/src", "outside/src"),
        ("project", "outside"),
    ] {
        let places = Places::new();
        let (mut agent, provider) = agent(&places.project(), save_and_restore());
        turn(&mut agent, &provider).await;
        let outside = places.outside();
        places.replace(place, target);

        let restored = turn(&mut agent, &provider).await;

        assert_eq!(places.outside(), outside, "{place} to {target}");
        assert!(restored.contains("is_error: true"), "{place}: {restored}");
    }
}

#[tokio::test]
async fn a_checklist_is_not_read_or_written_where_a_link_leads() {
    for (place, target) in [
        ("project/src/in.md", "outside/src/in.md"),
        ("project/src", "outside/src"),
    ] {
        let places = Places::new();
        let list = places.project().join("src/in.md");
        fs::write(&list, "# Checks\n- [ ] an item\n").unwrap();
        let update = json!({"id": "1", "status": "pass"});
        let calls = [
            ("checklist_update", update.clone()),
            ("checklist_read", json!({})),
            ("checklist_update", update),
        ];
        let calls = calls.map(|(name, input)| MockStep::tool(name, input));
        let (mut agent, provider) = agent(&places.project(), calls.into());
        agent.set_checklist_path(Some(list));
        let updated = turn(&mut agent, &provider).await;
        assert!(updated.contains("is_error: false"), "{updated}");
        let outside = places.outside();
        places.replace(place, target);

        for _ in 0..2 {
            let answer = turn(&mut agent, &provider).await;
            assert!(answer.contains("is_error: true"), "{place}: {answer}");
            assert!(!answer.contains("private item"), "{place}: {answer}");
        }

        assert_eq!(places.outside(), outside, "{place}");
    }
}

/// The person's own link was there before.
#[tokio::test]
async fn a_checklist_can_be_named_through_a_link() {
    let places = Places::new();
    let link = places.top.join("lists");
    symlink(places.top.join("outside"), &link).unwrap();
    let calls = vec![MockStep::tool("checklist_read", json!({}))];
    let (mut agent, provider) = agent(&places.project(), calls);
    agent.set_checklist_path(Some(link.join("top.md")));

    let answer = turn(&mut agent, &provider).await;

    assert!(answer.contains("a private item"), "{answer}");
}

/// Another model reviews the work, and is told what Git says of the changed files.
#[tokio::test]
async fn a_review_is_not_told_what_a_link_leads_to() {
    let commit = "git init -q; git add .; \
        git -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qm 1; \
        echo '- [ ] one more' >> top.md";
    for replaced in [false, true] {
        let places = Places::new();
        for folder in ["project", "outside"] {
            let mut made = Command::new("sh");
            let made = made
                .args(["-c", commit])
                .current_dir(places.top.join(folder));
            assert!(made.status().unwrap().success());
        }
        // It may replace only what it has read.
        let write = json!({"path": "top.md", "content": "by the agent\n"});
        let steps = vec![
            MockStep::tool("read_file", json!({"path": "top.md"})),
            MockStep::tool("write_file", write),
            MockStep::text("Done."),
        ];
        let (mut agent, _) = agent_with(&places.project(), steps);
        let verdict = "Verdict: READY\nRisk: low\nConfidence: high\nFindings:\n- None";
        let ear = MockProvider::with_steps("ear", vec![MockStep::text(verdict)]);
        let ear = Arc::new(ear);
        agent.set_second_ear_backend(ear.clone(), "ear");

        let mut calls = 0;
        let turn = agent.turn("go on", |update| {
            calls += usize::from(matches!(update, Update::ToolResult(_)));
            if replaced && calls == 2 {
                places.replace("project", "outside");
                calls += 1;
            }
        });
        turn.await.unwrap();

        let told = format!("{:?}", ear.requests());
        assert_eq!(told.contains("by the agent"), !replaced, "{told}");
        assert!(!told.contains("For nobody else"), "{told}");
    }
}
