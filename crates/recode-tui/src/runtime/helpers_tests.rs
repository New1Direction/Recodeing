use super::*;
use crate::SwitchedModel;
use crate::state::StatusInfo;
use recode_core::{EventStream, LlmError, ModelCaps, ModelRequest, Provider};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

#[tokio::test]
async fn a_long_output_is_cut_between_two_letters() {
    let folder = tempfile::tempdir().unwrap();
    // Each letter is two bytes long, and one byte comes first, so that 6,000 bytes end in the middle of a letter.
    let line = "printf x; i=0; while [ $i -lt 4000 ]; do printf \u{e9}; i=$((i+1)); done";
    let (shown, ok) = run_inline_shell(folder.path(), line, &CancellationToken::new()).await;
    assert!(ok);
    let kept = shown.strip_suffix("\n...[truncated]").unwrap();
    assert_eq!(kept.len(), SHELL_OUTPUT_SHOWN - 1);
}

#[tokio::test]
async fn a_command_does_not_outlive_the_screen_it_was_typed_in() {
    let folder = tempfile::tempdir().unwrap();
    let begun = folder.path().join("begun");
    let stop = CancellationToken::new();
    let ending = stop.clone();
    let closed = tokio::spawn(async move {
        while !begun.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        ending.cancel();
    });
    let line = "sh -c 'touch begun; sleep 2; touch late' ; :";
    let (shown, ok) = run_inline_shell(folder.path(), line, &stop).await;
    closed.await.unwrap();
    assert_eq!((shown.contains("stopped"), ok), (true, false), "{shown}");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(!folder.path().join("late").exists());
}

#[test]
fn of_a_home_folder_only_the_files_directly_in_it_are_offered() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("Desktop/work")).unwrap();
    for file in ["notes.md", "Desktop/list.txt", "Desktop/work/plan.md"] {
        std::fs::write(dir.path().join(file), "x").unwrap();
    }
    let all = collect_workspace_files(dir.path(), 200, false);
    assert_eq!(
        all,
        ["Desktop/list.txt", "Desktop/work/plan.md", "notes.md"]
    );
    assert_eq!(collect_workspace_files(dir.path(), 200, true), ["notes.md"]);
}

/// A model that is never asked. It can work with these efforts.
struct Model(Vec<Effort>);

impl Provider for Model {
    fn family(&self) -> &'static str {
        "test"
    }

    fn connection(&self) -> &str {
        "test"
    }

    fn caps(&self, _: &str) -> ModelCaps {
        ModelCaps {
            efforts: self.0.clone(),
            ..ModelCaps::default()
        }
    }

    fn stream<'a, 'b>(
        &'a self,
        _: ModelRequest,
        _: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<EventStream, LlmError>> + Send + 'b>>
    where
        'a: 'b,
        Self: 'b,
    {
        Box::pin(async { Err(LlmError::Cancelled) })
    }
}

/// A chat with the model `name`, and its screen.
fn chat(name: &str, efforts: &[Effort], folder: &std::path::Path) -> (Agent, AppState) {
    let model = Arc::new(Model(efforts.to_vec()));
    let status = StatusInfo {
        model: name.into(),
        ..crate::state::tests::test_status()
    };
    let agent = Agent::new(model, name, folder, folder).unwrap();
    (agent, AppState::new(status, Vec::new()))
}

fn said_last(state: &AppState) -> &str {
    &state.entries.last().unwrap().text
}

#[test]
fn the_persistent_mode_is_only_for_a_model_that_has_it() {
    let folder = tempfile::tempdir().unwrap();
    let mode = Some(Effort::Persistent);
    let (mut agent, mut state) = chat("plain", &[Effort::High], folder.path());
    apply_effort(&mut agent, &mut state, Some(Effort::High));
    apply_effort(&mut agent, &mut state, mode);
    assert_eq!(agent.current_effort(), Some(Effort::High));
    assert_eq!(state.current_effort, Some(Effort::High));
    let said = said_last(&state);
    let words = "plain has no persistent mode here. GPT-6.3 Astra has it with an OpenAI API key, or with a ChatGPT plan when the Codex program is installed.";
    assert!(said.contains(words), "{said}");

    let (mut agent, mut state) = chat("able", &[Effort::High, Effort::Persistent], folder.path());
    apply_effort(&mut agent, &mut state, mode);
    assert_eq!((agent.current_effort(), state.current_effort), (mode, mode));

    let plain = ModelSwitchHook::new(|_, _, _| {
        Ok(SwitchedModel {
            provider: Arc::new(Model(vec![Effort::High])),
            connection: "test".into(),
            model: "plain".into(),
            not_saved: None,
        })
    });
    apply_model_switch(&mut agent, &mut state, &plain, "plain");
    assert_eq!((agent.current_effort(), state.current_effort), (None, None));
    let said = said_last(&state);
    assert!(
        said.contains("plain has no persistent mode here."),
        "{said}"
    );
}
