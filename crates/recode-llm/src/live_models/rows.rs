//! The rows of a menu of models: the known good ones first, then the rest of what the provider
//! lists, newest first, and one row for each model.

use super::listed::without_day;
use super::saved::{Lists, ProviderList};
use crate::claude_agent::{self, ClaudeModelInfo, model_behind};
use crate::connect::{self, Choice};
use crate::offers;
use recode_core::config::Settings;
use recode_core::paths::Dirs;

/// One model in a menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// The id that is chosen with it.
    pub model: String,
    /// Its name for people.
    pub label: String,
}

/// What is known now about the models of every connection.
#[derive(Clone, Debug, Default)]
pub struct Menus {
    lists: Lists,
    /// Where each connection's requests go now. A list from another address is not used.
    addresses: Vec<(Choice, String)>,
    claude: Vec<ClaudeModelInfo>,
}

impl Menus {
    /// Reads what is saved. Asks nobody.
    pub fn read(dirs: Option<&Dirs>, settings: &Settings) -> Self {
        let address = |connection| Some((connection, connect::address(connection, settings)?));
        Self {
            lists: dirs.map(Lists::load).unwrap_or_default(),
            addresses: Choice::ALL.into_iter().filter_map(address).collect(),
            claude: claude_agent::saved_models(dirs),
        }
    }

    /// The rows of `connection`. A model that is in use, `chosen`, is named the way it was chosen:
    /// `claude-fable-5-2` stays that when the plan's program calls the same model `fable` now.
    pub fn rows(&self, connection: Choice, chosen: &[&str]) -> Vec<Row> {
        let mut rows = match connection {
            Choice::ClaudeAgent => self.claude_plan(),
            // `gemini` names no models: the table is its list.
            Choice::GeminiAgent => table(connection, &[]),
            _ => merged(connection, self.list(connection)),
        };
        for chosen in chosen {
            if !rows.iter().any(|row| row.model == *chosen)
                && let Some(row) = rows
                    .iter_mut()
                    .find(|row| self.is_same(connection, &row.model, chosen))
            {
                row.model = (*chosen).to_owned();
            }
        }
        rows
    }

    /// Whether two names of `connection` mean one model: `opus` and `claude-opus-5-6`, when the
    /// plan's program says so.
    pub fn is_same(&self, connection: Choice, one: &str, other: &str) -> bool {
        let named = |name| match connection {
            Choice::ClaudeAgent => model_behind(name, &self.claude).to_owned(),
            _ => without_day(name).unwrap_or(name).to_owned(),
        };
        one == other || named(one) == named(other)
    }

    /// When the provider of `connection` last answered, in seconds since 1970. `None` when it never
    /// did, and for a plan's program, which keeps no time.
    pub fn answered_at(&self, connection: Choice) -> Option<u64> {
        self.list(connection).map(|list| list.asked_at)
    }

    fn list(&self, connection: Choice) -> Option<&ProviderList> {
        let (_, address) = self.addresses.iter().find(|(of, _)| *of == connection)?;
        self.lists.of(connection, address)
    }

    /// What `claude` named. `default` is left out: it is one of the others.
    fn claude_plan(&self) -> Vec<Row> {
        let mut rows: Vec<Row> = Vec::new();
        for model in self.claude.iter().filter(|model| model.value != "default") {
            let same = |row: &Row| self.is_same(Choice::ClaudeAgent, &row.model, &model.value);
            if !rows.iter().any(same) {
                let name = model.display_name.trim();
                rows.push(Row {
                    model: model.value.clone(),
                    label: if name.is_empty() { &model.value } else { name }.to_owned(),
                });
            }
        }
        if rows.is_empty() {
            return table(Choice::ClaudeAgent, &[]);
        }
        rows
    }
}

/// The table's rows without the ones the provider has shut down.
fn table(connection: Choice, retired: &[String]) -> Vec<Row> {
    offers::offers(connection)
        .filter(|offer| !retired.iter().any(|id| id == offer.model))
        .map(|offer| Row {
            model: offer.model.to_owned(),
            label: offer.label.to_owned(),
        })
        .collect()
}

fn merged(connection: Choice, list: Option<&ProviderList>) -> Vec<Row> {
    let Some(list) = list else {
        return table(connection, &[]);
    };
    let mut rows = table(connection, &list.retired);
    // A plan and a local server list all they have, so a row they do not name answers nobody there.
    if matches!(connection, Choice::Chatgpt | Choice::Local) {
        rows.retain(|row| list.models.iter().any(|model| model.id == row.model));
    }
    let mut others: Vec<_> = list
        .models
        .iter()
        .filter(|model| {
            let name = without_day(&model.id).unwrap_or(&model.id);
            !rows
                .iter()
                .any(|row| row.model == model.id || row.model == name)
        })
        .collect();
    // Stable: models of one day, and those with no day, stay in the provider's order.
    others.sort_by_key(|model| std::cmp::Reverse(model.created.unwrap_or(i64::MIN)));
    rows.extend(others.into_iter().map(|model| Row {
        model: model.id.clone(),
        label: model.name.clone().unwrap_or_else(|| model.id.clone()),
    }));
    rows
}
