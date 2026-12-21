//! Which paths a command in the booth may not read.
//!
//! Limits: this is a list for the booth. Only a booth that can hide a path (macOS) applies it;
//! a command run outside the booth, and the file tools, are not covered by it.

use super::Gate;
use std::path::PathBuf;

impl Gate {
    /// The paths a confined command may not read: the credential stores of
    /// `GuardedSet::command_unreadable`, unless the person turned `hide_credentials` off and did
    /// not set `deny_secret_reads`.
    pub fn command_unreadable(&self) -> Vec<PathBuf> {
        if !self.inner.deny_secret_reads && !self.inner.hide_credentials {
            return Vec::new();
        }
        self.inner.guarded.command_unreadable()
    }
}

#[cfg(test)]
mod tests {
    use crate::gate::{Gate, GateEnv};
    use recode_core::config::GateSettings;
    use std::path::{Path, PathBuf};

    fn hidden(home: &Path, settings: &GateSettings) -> Vec<PathBuf> {
        let env = GateEnv::new(vec![home.join("project")], home);
        Gate::new(settings, env).unwrap().command_unreadable()
    }

    #[test]
    fn commands_are_kept_from_credential_stores_unless_the_person_turns_that_off() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(home.join("project")).unwrap();
        let ssh = std::fs::canonicalize(home.join(".ssh")).unwrap();
        let off = GateSettings {
            hide_credentials: false,
            ..GateSettings::default()
        };
        let strict = GateSettings {
            deny_secret_reads: true,
            ..off.clone()
        };

        let by_default = hidden(home, &GateSettings::default());
        let turned_off = hidden(home, &off);
        let with_strict = hidden(home, &strict);

        assert!(by_default.contains(&ssh), "{by_default:?}");
        assert!(turned_off.is_empty(), "{turned_off:?}");
        assert!(
            with_strict.contains(&ssh),
            "`deny_secret_reads` hides them too: {with_strict:?}"
        );
    }
}
