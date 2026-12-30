//! `/model` shows the models of now, filters them while a person types, and follows a list that
//! changes while it is open.

use super::*;
use crate::state::{StatusInfo, UiAction};
use std::sync::{Arc, Mutex};

fn row(provider: &str, model: &str, label: &str) -> TuiModelOption {
    TuiModelOption {
        provider: provider.into(),
        model: model.into(),
        label: label.into(),
    }
}

fn old() -> Vec<TuiModelOption> {
    vec![
        row("claude-agent", "opus", "Opus 5.5"),
        row("claude-agent", "sonnet", "Sonnet 5.5"),
        row("openrouter", "z/glm-5", "Z: GLM 5"),
    ]
}

fn new() -> Vec<TuiModelOption> {
    vec![
        row("claude-agent", "opus", "Opus 5.6"),
        row("claude-agent", "fable", "Fable 5.2"),
        row("claude-agent", "sonnet", "Sonnet 5.6"),
        row("openrouter", "z/glm-5", "Z: GLM 5"),
    ]
}

/// A screen whose list is `rows`, which a test can replace.
fn screen(rows: Vec<TuiModelOption>) -> (AppState, Arc<Mutex<Vec<TuiModelOption>>>) {
    let status = StatusInfo {
        model: "opus".into(),
        provider: "claude-agent".into(),
        ..crate::state::tests::test_status()
    };
    let mut state = AppState::new(status, Vec::new());
    let shared = Arc::new(Mutex::new(rows));
    let read = Arc::clone(&shared);
    let (_, changed) = tokio::sync::watch::channel(0);
    let read = move |_: &str, _: &str| TuiModels {
        rows: read.lock().unwrap().clone(),
        problem: None,
    };
    state.models.hook = ModelListHook::new(read, changed);
    (state, shared)
}

fn press(state: &mut AppState, code: KeyCode) -> UiAction {
    state.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn write(state: &mut AppState, text: &str) {
    for c in text.chars() {
        assert_eq!(press(state, KeyCode::Char(c)), UiAction::None, "{c}");
    }
}

fn shown(state: &AppState) -> Vec<String> {
    state.modal.as_ref().unwrap().question.options.clone()
}

fn title(state: &AppState) -> &str {
    &state.modal.as_ref().unwrap().question.title
}

fn selected(state: &AppState) -> String {
    let modal = state.modal.as_ref().unwrap();
    modal.question.options[modal.selected].clone()
}

#[test]
fn the_list_is_read_each_time_it_opens() {
    let (mut state, list) = screen(old());
    state.open_model_picker();
    assert_eq!(shown(&state)[0], "Opus 5.5  (claude-agent / opus) · active");
    press(&mut state, KeyCode::Esc);
    *list.lock().unwrap() = new();
    state.open_model_picker();
    assert_eq!(shown(&state)[0], "Opus 5.6  (claude-agent / opus) · active");
    assert_eq!(shown(&state).len(), 4);
}

#[test]
fn an_open_list_follows_a_change_and_keeps_what_is_marked_and_typed() {
    let (mut state, list) = screen(old());
    state.open_model_picker();
    press(&mut state, KeyCode::Down);
    assert!(selected(&state).starts_with("Sonnet 5.5"));
    *list.lock().unwrap() = new();
    state.models_changed();
    assert!(state.is_model_picker_open());
    assert_eq!(selected(&state), "Sonnet 5.6  (claude-agent / sonnet)");

    write(&mut state, "agent 5.");
    press(&mut state, KeyCode::Down);
    assert!(selected(&state).starts_with("Fable 5.2"));
    list.lock().unwrap().remove(0);
    state.models_changed();
    assert_eq!(shown(&state).len(), 2, "{:?}", shown(&state));
    assert!(selected(&state).starts_with("Fable 5.2"));
    assert!(title(&state).contains("agent 5."), "{}", title(&state));

    // Closed, a change opens nothing. The next one that is opened has it.
    press(&mut state, KeyCode::Esc);
    state.models_changed();
    assert!(state.modal.is_none());
}

#[test]
fn typing_filters_by_every_word_of_the_name_and_the_id() {
    let (mut state, _) = screen(new());
    state.open_model_picker();
    write(&mut state, "agent 5.6");
    assert_eq!(shown(&state).len(), 2);
    assert_eq!(press(&mut state, KeyCode::Down), UiAction::None);
    assert_eq!(
        press(&mut state, KeyCode::Enter),
        UiAction::SwitchModel("claude-agent/sonnet".into())
    );
    assert!(state.modal.is_none());

    // Capitals do not matter, and each opening starts with everything.
    state.open_model_picker();
    assert_eq!(shown(&state).len(), 4);
    write(&mut state, "GLM");
    assert_eq!(shown(&state).len(), 1);
    // Digits belong to the search now.
    write(&mut state, "5");
    assert_eq!(shown(&state).len(), 0);
    assert_eq!(press(&mut state, KeyCode::Enter), UiAction::None);
    assert!(
        state.is_model_picker_open(),
        "an empty list was chosen from"
    );
    press(&mut state, KeyCode::Backspace);
    assert_eq!(shown(&state).len(), 1);
    for _ in 0..5 {
        press(&mut state, KeyCode::Backspace);
    }
    assert_eq!(shown(&state).len(), 4);
}

/// As before: a digit picks at once as long as nothing was typed.
#[test]
fn a_digit_picks_while_nothing_is_typed() {
    let (mut state, _) = screen(new());
    state.open_model_picker();
    assert_eq!(
        press(&mut state, KeyCode::Char('2')),
        UiAction::SwitchModel("claude-agent/fable".into())
    );
    state.open_model_picker();
    assert_eq!(press(&mut state, KeyCode::Char('9')), UiAction::None);
    assert_eq!(
        shown(&state).len(),
        4,
        "a digit without a row is not a search"
    );
    write(&mut state, "f");
    press(&mut state, KeyCode::Backspace);
    assert_eq!(
        press(&mut state, KeyCode::Char('1')),
        UiAction::SwitchModel("claude-agent/opus".into())
    );
}

#[test]
fn a_key_with_control_types_nothing() {
    let (mut state, _) = screen(new());
    state.open_model_picker();
    state.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(shown(&state).len(), 4);
    state.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    assert!(state.modal.is_none(), "Ctrl-P closes it again");
}

/// Also above a list that is longer than the screen.
#[test]
fn a_list_that_could_not_be_read_says_so_where_it_is_shown() {
    let rows: Vec<_> = (0..60)
        .map(|n| row("openrouter", &format!("maker/model-{n}"), ""))
        .collect();
    let (mut state, _) = screen(Vec::new());
    let (_, changed) = tokio::sync::watch::channel(0);
    let read = move |_: &str, _: &str| TuiModels {
        rows: rows.clone(),
        problem: Some("The list of openrouter is an older one: no answer".into()),
    };
    state.models.hook = ModelListHook::new(read, changed);
    state.open_model_picker();
    let backend = ratatui::backend::TestBackend::new(100, 24);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| crate::render::draw(frame, &state))
        .unwrap();
    let screen = terminal.backend().to_string();
    assert!(
        screen.contains("The list of openrouter is an older one: no answer"),
        "{screen}"
    );
    assert!(
        screen.contains("Switch model (active: claude-agent / opus)"),
        "{screen}"
    );
    assert!(screen.contains("maker/model-0"), "{screen}");
}

/// Hundreds of models of a gateway are searched without a row that hides what is typed.
#[test]
fn a_long_list_shows_what_was_typed_on_a_small_screen() {
    let many = (0..400).map(|n| row("openrouter", &format!("maker/model-{n}"), ""));
    let (mut state, _) = screen(many.collect());
    state.open_model_picker();
    write(&mut state, "model-39");
    assert_eq!(shown(&state).len(), 11);
    assert!(title(&state).contains("model-39") && title(&state).contains("11 of 400"));
}

#[tokio::test]
async fn a_change_is_waited_for_and_a_list_that_never_changes_is_not() {
    let (send, changed) = tokio::sync::watch::channel(0);
    let mut hook = ModelListHook::new(|_, _| TuiModels::default(), changed);
    send.send_modify(|count| *count += 1);
    let soon = std::time::Duration::from_secs(10);
    let told = tokio::time::timeout(soon, hook.changed()).await;
    told.expect("the change was not told");
    drop(send);
    let forever = std::time::Duration::from_millis(20);
    assert!(tokio::time::timeout(forever, hook.changed()).await.is_err());
    let mut none = ModelListHook::default();
    assert!(tokio::time::timeout(forever, none.changed()).await.is_err());
}
