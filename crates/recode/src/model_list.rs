//! The models that `/model` offers in the terminal, and how that list stays current: every connected
//! account is asked for its models when the terminal starts, and again when the list is opened ten
//! minutes or more after that.
//!
//! # Limits
//!
//! - Nothing waits for an answer. Until there is one, `/model` shows what the last ask saved, of this
//!   terminal or of a dashboard, and the built-in names.
//! - `--mock` and `RECODE_NO_MODEL_CHECK=1` turn the asking off. So does a plain chat that reads its
//!   prompts from a file or a pipe.
//! - A list that could not be read keeps its old rows. `/model` then says whose and why.

use crate::providers::{resolve_credential, with_lookups};
use recode_core::config::Settings;
use recode_core::paths::Dirs;
use recode_llm::claude_agent;
use recode_llm::connect::Choice;
use recode_llm::live_models::{AskError, Menus, Question, background_is_off, is_due, questions};
use recode_tui::{ModelListHook, TuiModelOption, TuiModels};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;
use tokio::sync::watch;
use tokio::task::JoinSet;

type Questions = Vec<(Choice, Result<Question, AskError>)>;

/// The lists of the accounts that are connected on this machine.
#[derive(Clone)]
pub(crate) struct ModelLists(Arc<Inner>);

struct Inner {
    home: Home,
    settings: Settings,
    /// Where the asks run. `None` when nothing is asked.
    runtime: Option<tokio::runtime::Handle>,
    last_round: Mutex<Option<SystemTime>>,
    /// Why the last ask of a connection failed.
    problems: Mutex<BTreeMap<&'static str, String>>,
    /// Counts the answers.
    answers: watch::Sender<u64>,
}

/// Where the keys and the saved lists are.
#[derive(Clone)]
struct Home {
    dirs: Option<Dirs>,
    credential: fn(&str) -> Option<String>,
    /// Only tests have one: else `claude` is looked up as for a conversation.
    claude: Option<std::path::PathBuf>,
}

impl Home {
    fn of_this_person() -> Self {
        Self {
            dirs: Dirs::from_env().ok(),
            credential: resolve_credential,
            claude: None,
        }
    }
}

impl ModelLists {
    /// The lists, which are asked for now when `ask` is set.
    pub(crate) fn start(settings: &Settings, ask: bool) -> Self {
        let runtime = (ask && !background_is_off())
            .then(|| tokio::runtime::Handle::try_current().ok())
            .flatten();
        Self::of(Home::of_this_person(), settings, runtime)
    }

    fn of(home: Home, settings: &Settings, runtime: Option<tokio::runtime::Handle>) -> Self {
        let lists = Self(Arc::new(Inner {
            home,
            settings: settings.clone(),
            runtime,
            last_round: Mutex::default(),
            problems: Mutex::default(),
            answers: watch::Sender::new(0),
        }));
        lists.ask_when_due();
        lists
    }

    /// The models of now, with the one in use first.
    pub(crate) fn rows(&self, provider: &str, model: &str) -> Vec<TuiModelOption> {
        self.ask_when_due();
        models_of(&self.0.home, &self.0.settings, provider, model)
    }

    /// Whose list could not be read, and why.
    pub(crate) fn problem(&self) -> Option<String> {
        let problems = lock(&self.0.problems);
        let each = problems
            .iter()
            .map(|(connection, why)| format!("The list of {connection} is an older one: {why}"));
        let all: Vec<String> = each.collect();
        (!all.is_empty()).then(|| all.join("\n"))
    }

    /// What the full-screen terminal reads the list with.
    pub(crate) fn hook(&self) -> ModelListHook {
        let lists = self.clone();
        let changed = self.0.answers.subscribe();
        let read = move |provider: &str, model: &str| TuiModels {
            rows: lists.rows(provider, model),
            problem: lists.problem(),
        };
        ModelListHook::new(read, changed)
    }

    fn ask_when_due(&self) {
        let Some(runtime) = &self.0.runtime else {
            return;
        };
        let mut last = lock(&self.0.last_round);
        let now = SystemTime::now();
        if !is_due(*last, now) {
            return;
        }
        *last = Some(now);
        runtime.spawn(self.clone().ask_all());
    }

    async fn ask_all(self) {
        let reader = self.clone();
        let questions = tokio::task::spawn_blocking(move || reader.questions()).await;
        let mut asks = JoinSet::new();
        for (connection, question) in questions.unwrap_or_default() {
            let lists = self.clone();
            asks.spawn(async move {
                let answer = match question {
                    Ok(question) => question.ask_and_save().await.map(|_| ()),
                    Err(error) => Err(error),
                };
                lists.answered(connection, answer);
            });
        }
        while asks.join_next().await.is_some() {}
    }

    /// What to ask. Reads the saved keys and sign-ins.
    fn questions(&self) -> Questions {
        let home = &self.0.home;
        let Some(dirs) = &home.dirs else {
            return Vec::new();
        };
        let mut asks = with_lookups(Some(dirs), &home.credential, |lookups| {
            questions(&self.0.settings, lookups, dirs)
        });
        if let Some(program) = &home.claude {
            asks = asks
                .into_iter()
                .map(|(connection, question)| match connection {
                    Choice::ClaudeAgent => (connection, question.map(|q| q.to_program(program))),
                    _ => (connection, question),
                })
                .collect();
        }
        asks
    }

    fn answered(&self, connection: Choice, answer: Result<(), AskError>) {
        let mut problems = lock(&self.0.problems);
        match answer {
            Ok(()) => problems.remove(connection.as_str()),
            Err(why) => problems.insert(connection.as_str(), why.to_string()),
        };
        drop(problems);
        self.0.answers.send_modify(|count| *count += 1);
    }
}

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The connections that can be used with the keys a person has, in the order the list shows them.
fn with_a_key(credential: impl Fn(&str) -> Option<String>) -> impl Iterator<Item = Choice> {
    let keys: [(Choice, &[&str]); 5] = [
        (
            Choice::Anthropic,
            &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"],
        ),
        (Choice::Openai, &["OPENAI_API_KEY"]),
        (Choice::Gemini, &["GEMINI_API_KEY", "GOOGLE_API_KEY"]),
        (Choice::Deepseek, &["DEEPSEEK_API_KEY"]),
        (Choice::Openrouter, &["OPENROUTER_API_KEY"]),
    ];
    keys.into_iter()
        .filter(move |(_, names)| names.iter().any(|name| credential(name).is_some()))
        .map(|(connection, _)| connection)
}

/// The accounts that are connected: the plans, then the keys, then a local server.
fn connected(home: &Home, settings: &Settings) -> Vec<Choice> {
    let mut all = Vec::new();
    if let Some(dirs) = &home.dirs {
        let claude = claude_agent::StateStore::new(dirs.claude_agent_state_file()).load();
        if claude.is_ok_and(|state| state.enabled) {
            all.push(Choice::ClaudeAgent);
        }
        let gemini = recode_llm::gemini_agent::StateStore::new(dirs.gemini_agent_state_file());
        if gemini.load().is_ok_and(|state| state.enabled) {
            all.push(Choice::GeminiAgent);
        }
        let chatgpt = recode_llm::chatgpt::AuthStore::new(dirs.chatgpt_auth_file()).load();
        if chatgpt.is_ok_and(|record| record.usable_tokens().is_ok()) {
            all.push(Choice::Chatgpt);
        }
    }
    all.extend(with_a_key(home.credential));
    let local = with_lookups(home.dirs.as_ref(), &home.credential, |lookups| {
        recode_llm::connect::local_is_set_up(settings, lookups)
    });
    if local {
        all.push(Choice::Local);
    }
    all
}

/// Every model that can be switched to: the one in use, those of every connected account, and the
/// person's own. A model has one row, whatever it is called.
fn models_of(home: &Home, settings: &Settings, provider: &str, model: &str) -> Vec<TuiModelOption> {
    let menus = Menus::read(home.dirs.as_ref(), settings);
    let mut rows: Vec<TuiModelOption> = Vec::new();
    for connection in connected(home, settings) {
        let name = connection.as_str();
        let in_use: &[&str] = if name == provider { &[model] } else { &[] };
        let of_this = menus.rows(connection, in_use).into_iter();
        rows.extend(of_this.map(|row| TuiModelOption {
            provider: name.to_owned(),
            model: row.model,
            label: row.label,
        }));
    }
    for own in &settings.ui.custom_models {
        let listed = |row: &TuiModelOption| {
            row.provider == own.provider
                && Choice::parse(&own.provider).map_or(row.model == own.model, |connection| {
                    menus.is_same(connection, &row.model, &own.model)
                })
        };
        if !rows.iter().any(listed) {
            let label = own
                .label
                .as_deref()
                .filter(|label| !label.trim().is_empty());
            rows.push(TuiModelOption {
                provider: own.provider.clone(),
                model: own.model.clone(),
                label: label.map_or_else(
                    || format!("{} / {}", own.provider, own.model),
                    str::to_owned,
                ),
            });
        }
    }
    let in_use = rows
        .iter()
        .position(|row| row.provider == provider && row.model == model);
    let first = match in_use {
        Some(place) => rows.remove(place),
        None => TuiModelOption {
            provider: provider.to_owned(),
            model: model.to_owned(),
            label: format!("{provider} / {model}"),
        },
    };
    rows.insert(0, first);
    rows
}

#[cfg(test)]
#[path = "model_list_tests.rs"]
mod tests;
