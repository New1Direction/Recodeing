//! Settings with nothing left out, for whoever acts on them.
//!
//! [`super::load`] goes on without a file that it cannot read, which suits a list of recent projects. A run cannot: the
//! person's ceiling, rules and hooks may be in that file.

use super::{LoadedSettings, SettingsError};
use crate::warning::Warning;
use std::fmt;

const UNKNOWN_KEY: &str = "settings_unknown_key";
const SKIPPED: &str = "settings file skipped: ";

/// The file that was left out, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOut(Warning);

impl LeftOut {
    pub(super) fn code(&self) -> &'static str {
        self.0.code
    }
}

impl fmt::Display for LeftOut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let why = self.0.message.strip_prefix(SKIPPED);
        let message = format!(
            "this settings file cannot be used: {}",
            why.unwrap_or(&self.0.message)
        );
        write!(
            f,
            "{}",
            Warning {
                message,
                ..self.0.clone()
            }
        )
    }
}

impl LoadedSettings {
    /// These settings, unless a file that is there was left out.
    ///
    /// # Errors
    ///
    /// [`SettingsError::LeftOut`] for the first such file: one that cannot be read, is too large, or is not a
    /// JSON object.
    pub fn whole(self) -> Result<Self, SettingsError> {
        match self.left_out() {
            Some(file) => Err(SettingsError::LeftOut(file)),
            None => Ok(self),
        }
    }

    /// The first file that is there and was left out.
    #[must_use]
    pub fn left_out(&self) -> Option<LeftOut> {
        let mut files = self
            .warnings
            .iter()
            .filter(|warning| warning.code != UNKNOWN_KEY);
        files.next().cloned().map(LeftOut)
    }

    /// The settings that nothing knows, each with its place. They are ignored.
    pub fn unknown_settings(&self) -> impl Iterator<Item = String> {
        let unknown = self
            .warnings
            .iter()
            .filter(|warning| warning.code == UNKNOWN_KEY);
        unknown.map(Warning::to_string)
    }
}
