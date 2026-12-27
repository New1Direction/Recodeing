//! Settings that are read and checked, and that nothing acts on yet.
//!
//! They stay accepted, so a settings file from any version opens. A person who set one is told that it
//! has no effect. `scripts/settings_used.py` keeps this list true: every setting is used somewhere or is
//! listed here, and none is both.

use super::AppliedSettings;

/// A group stands for everything in it.
const WITHOUT_EFFECT: [&str; 13] = [
    "gain",
    "pedals",
    "players",
    "rack_dirs",
    // `--second-ear` picks its own model.
    "routing.channels.ear",
    "tape",
    "tools.command_yield_ms",
    "tools.read_max_bytes",
    "ui.delivery",
    "ui.keymap",
    "ui.leader",
    "ui.notifications",
    "ui.sound",
];

impl AppliedSettings {
    /// One sentence naming what is set and has no effect, or `None` when nothing is.
    pub fn without_effect_notice(&self) -> Option<String> {
        let set: Vec<&str> = WITHOUT_EFFECT
            .into_iter()
            .filter(|key| self.is_set(&key.split('.').collect::<Vec<_>>()))
            .collect();
        (!set.is_empty()).then(|| {
            format!(
                "these settings have no effect in this version: {}",
                set.join(", ")
            )
        })
    }
}

#[cfg(test)]
mod documented;
