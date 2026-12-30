//! The models that `/model` shows: where they are read each time it opens, and searching them while
//! typing.

use crate::TuiModelOption;
use crate::model_picker::LocalPicker;
use crate::state::{AppState, ModalPrompt};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use recode_core::{Question, QuestionKind};

/// What `/model` shows.
#[derive(Clone, Debug, Default)]
pub struct TuiModels {
    pub rows: Vec<TuiModelOption>,
    /// Whose list could not be read, and why, in words for the person.
    pub problem: Option<String>,
}

type ModelListFn = dyn Fn(&str, &str) -> TuiModels + Send + Sync + 'static;

/// Where `/model` reads its rows each time it opens, for the provider and model in use, and what tells
/// that they changed. Without one the picker shows [`TuiConfig::available_models`].
#[derive(Clone, Default)]
pub struct ModelListHook {
    read: Option<std::sync::Arc<ModelListFn>>,
    changed: Option<tokio::sync::watch::Receiver<u64>>,
}

impl ModelListHook {
    /// `read` must not wait for anything: it is called while a key is handled.
    pub fn new<F>(read: F, changed: tokio::sync::watch::Receiver<u64>) -> Self
    where
        F: Fn(&str, &str) -> TuiModels + Send + Sync + 'static,
    {
        Self {
            read: Some(std::sync::Arc::new(read)),
            changed: Some(changed),
        }
    }

    pub(crate) fn rows(&self, provider: &str, model: &str) -> Option<TuiModels> {
        self.read.as_ref().map(|read| read(provider, model))
    }

    /// Ends when the rows changed. Never, when nothing will change them any more.
    pub(crate) async fn changed(&mut self) {
        if let Some(changed) = &mut self.changed
            && changed.changed().await.is_ok()
        {
            return;
        }
        self.changed = None;
        std::future::pending().await
    }
}

impl std::fmt::Debug for ModelListHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.read.is_some() {
            "ModelListHook(Some)"
        } else {
            "ModelListHook(None)"
        })
    }
}

/// The models of this session.
#[derive(Debug, Default)]
pub struct ModelList {
    pub(crate) rows: Vec<TuiModelOption>,
    pub(crate) hook: ModelListHook,
    /// Whose list could not be read, and why.
    problem: Option<String>,
}

impl AppState {
    /// What `/model` offers until its hook has other rows.
    pub fn set_available_models(&mut self, models: Vec<TuiModelOption>) {
        self.models.rows = models;
    }

    /// Reads the models of now, where there is something to read them from.
    pub(crate) fn read_models(&mut self) {
        let status = &self.status;
        if let Some(models) = self.models.hook.rows(&status.provider, &status.model) {
            self.models.rows = models.rows;
            self.models.problem = models.problem;
        }
    }

    /// The models are other ones than before. An open picker shows them, with what was typed and the
    /// marked model as they were.
    pub(crate) fn models_changed(&mut self) {
        let marked = self.marked_model();
        self.read_models();
        if let Some(LocalPicker::Model { typed, .. }) = &self.local_picker {
            let typed = typed.clone();
            self.show_models(typed, marked);
        }
    }

    /// The model the picker's cursor is on.
    fn marked_model(&self) -> Option<TuiModelOption> {
        match (&self.local_picker, &self.modal) {
            (Some(LocalPicker::Model { shown, .. }), Some(modal)) => {
                let place = *shown.get(modal.selected)?;
                self.models.rows.get(place).cloned()
            }
            _ => None,
        }
    }

    /// Shows the picker with the models that match `typed`, on `marked` when that is one of them and
    /// else on the model in use.
    pub(crate) fn show_models(&mut self, typed: String, marked: Option<TuiModelOption>) {
        let words: Vec<String> = typed.split_whitespace().map(str::to_lowercase).collect();
        let shown: Vec<usize> = (0..self.models.rows.len())
            .filter(|place| {
                let row = &self.models.rows[*place];
                let text = format!("{} {}/{}", row.label, row.provider, row.model).to_lowercase();
                words.iter().all(|word| text.contains(word))
            })
            .collect();
        let is_in_use = |row: &TuiModelOption| {
            row.provider == self.status.provider && row.model == self.status.model
        };
        let place_of = |wanted: &dyn Fn(&TuiModelOption) -> bool| {
            let mut places = shown.iter();
            places.position(|place| wanted(&self.models.rows[*place]))
        };
        let selected = marked
            .and_then(|marked| {
                place_of(&|row| row.provider == marked.provider && row.model == marked.model)
            })
            .or_else(|| place_of(&is_in_use))
            .unwrap_or(0);
        let options = shown
            .iter()
            .map(|place| {
                let row = &self.models.rows[*place];
                let id = format!("{} / {}", row.provider, row.model);
                let active = if is_in_use(row) { " · active" } else { "" };
                if row.label.is_empty() || row.label == row.model || row.label == id {
                    format!("{id}{active}")
                } else {
                    format!("{}  ({id}){active}", row.label)
                }
            })
            .collect();
        let (title, detail) = if words.is_empty() {
            (
                format!(
                    "Switch model (active: {} / {})",
                    self.status.provider, self.status.model
                ),
                "Type to search, or use Up/Down (or 1-9) and Enter to switch, Esc to cancel. `/model <provider>/<model>` works too.",
            )
        } else {
            (
                format!(
                    "Search: {typed}  ({} of {})",
                    shown.len(),
                    self.models.rows.len()
                ),
                "Up/Down and Enter to switch, Backspace to change the search, Esc to cancel.",
            )
        };
        let detail = match &self.models.problem {
            Some(problem) => format!("{problem}\n{detail}"),
            None => detail.to_owned(),
        };
        self.modal = Some(ModalPrompt {
            question: Question {
                kind: QuestionKind::Choice,
                title,
                detail: Some(detail),
                options,
                allow_other: false,
            },
            selected,
        });
        self.local_picker = Some(LocalPicker::Model { typed, shown });
    }

    /// A key that changes what is searched for. `false` when it is none.
    pub(crate) fn search_models(&mut self, key: KeyEvent) -> bool {
        let Some(LocalPicker::Model { typed, .. }) = &self.local_picker else {
            return false;
        };
        let mut typed = typed.clone();
        match key.code {
            KeyCode::Backspace => {
                typed.pop();
            }
            // Before a search a digit picks a row, and a space is no word.
            KeyCode::Char(c) if typed.is_empty() && (c.is_ascii_digit() || c == ' ') => {
                return false;
            }
            KeyCode::Char(c)
                if !c.is_control()
                    && !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                typed.push(c);
            }
            _ => return false,
        }
        self.show_models(typed, None);
        true
    }
}

#[cfg(test)]
#[path = "model_list_tests.rs"]
mod tests;
