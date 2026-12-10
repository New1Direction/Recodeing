//! The riffs the agent can run by name, as the TUI shows them: in /help, in Tab completion after
//! the built-in commands, and to tell a riff's name from a mistyped command. The list comes from
//! the agent when the TUI starts and after each turn, so a riff added in between shows up after
//! the next turn.

#[derive(Clone, Debug, Default)]
pub(crate) struct RiffMenu {
    /// `/name`, then the description with where the riff came from.
    entries: Vec<(String, String)>,
}

impl RiffMenu {
    /// From `(name, description, came with the project)` for each riff.
    pub(crate) fn new(riffs: Vec<(String, String, bool)>) -> Self {
        let entries = riffs
            .into_iter()
            .map(|(name, description, from_project)| {
                let from = if from_project { " (this project)" } else { "" };
                (format!("/{name}"), format!("{description}{from}"))
            })
            .collect();
        Self { entries }
    }

    /// `command` (such as `/greet`) is a riff's name.
    pub(crate) fn has(&self, command: &str) -> bool {
        self.entries.iter().any(|(name, _)| name == command)
    }

    pub(crate) fn entries(&self) -> &[(String, String)] {
        &self.entries
    }

    /// The riffs for /help, such as `Riffs (/name [arguments]): /deploy, /greet (this project)`,
    /// or `None` when there are none.
    pub(crate) fn help_line(&self) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let names: Vec<String> = self
            .entries
            .iter()
            .map(|(name, description)| {
                if description.ends_with(" (this project)") {
                    format!("{name} (this project)")
                } else {
                    name.clone()
                }
            })
            .collect();
        Some(format!("Riffs (/name [arguments]): {}", names.join(", ")))
    }
}
