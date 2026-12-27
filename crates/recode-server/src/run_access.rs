//! What the workers of a thread or a swarm may do.
//!
//! A run can wait for a long time for others to end, and the person can choose another level on the page while it
//! does. A worker gets what both the level at the time the run was asked for and the one now allow. So it is asked
//! for each worker again, just before it starts. A worker that is at work already keeps what it started with.

use crate::Shared;
use crate::permissions_api::{PermissionState, gate_label_and_desc};
use crate::worktree_api::thread_permission_args;
use std::sync::{Arc, PoisonError};

/// The levels of the page, the loosest first.
const LEVELS: [&str; 5] = ["free", "workspace", "dev", "full_auto", "ask"];

/// The level that is chosen on the page, with the sandbox that the dashboard was started with.
#[derive(Clone, Debug)]
pub(crate) struct Access {
    pub(crate) gate_mode: String,
    pub(crate) booth: String,
    pub(crate) no_push: bool,
    no_secret_reads: bool,
}

impl Access {
    /// What the page says that a level refuses, a run without a person at it is refused as well.
    pub(crate) fn new(gate_mode: &str, booth: &str) -> Self {
        let is_full_auto = gate_mode == "full_auto";
        Self {
            gate_mode: gate_mode.to_owned(),
            booth: if is_full_auto { "required" } else { booth }.to_owned(),
            no_push: is_full_auto,
            no_secret_reads: is_full_auto || gate_mode == "dev",
        }
    }

    fn in_force(state: &Shared) -> Self {
        let chosen = state.permission_state.lock();
        let chosen = chosen.unwrap_or_else(PoisonError::into_inner);
        // The dashboard starts without the sandbox in Full Access only, so a safer level brings it back, as it does
        // for the chat (`session_args`).
        let booth = match (chosen.gate_mode.as_str(), state.config.intro.booth.as_str()) {
            ("free", booth) => booth,
            (_, "off") => "required",
            (_, booth) => booth,
        };
        Self::of(&chosen, booth)
    }

    /// What `chosen` allows, with this sandbox.
    pub(crate) fn of(chosen: &PermissionState, booth: &str) -> Self {
        let level = Self::new(&chosen.gate_mode, booth);
        Self {
            no_push: level.no_push || chosen.no_push,
            ..level
        }
    }

    /// What this and `other` both allow.
    pub(crate) fn and(&self, other: &Self) -> Self {
        let looser_first = [&self.booth, &other.booth].map(|booth| match booth.as_str() {
            "off" => 0,
            "auto" => 1,
            _ => 2,
        });
        // One that is not known counts as the strictest.
        let rank = |gate: &str| LEVELS.iter().position(|known| *known == gate);
        let [ours, theirs] =
            [&self.gate_mode, &other.gate_mode].map(|gate| rank(gate).unwrap_or(LEVELS.len()));
        Self {
            gate_mode: if ours < theirs {
                other.gate_mode.clone()
            } else {
                self.gate_mode.clone()
            },
            booth: if looser_first[0] < looser_first[1] {
                other.booth.clone()
            } else {
                self.booth.clone()
            },
            no_push: self.no_push || other.no_push,
            no_secret_reads: self.no_secret_reads || other.no_secret_reads,
        }
    }

    /// The arguments of a `recode` process that may do this.
    pub(crate) fn args(&self) -> Vec<&'static str> {
        let blocks = [
            (self.no_push, "--no-push"),
            (self.no_secret_reads, "--no-secret-reads"),
        ];
        let blocks = blocks.into_iter().filter(|(is_on, _)| *is_on);
        let level = thread_permission_args(&self.gate_mode, &self.booth);
        level
            .into_iter()
            .chain(blocks.map(|(_, flag)| flag))
            .collect()
    }

    fn name(&self) -> &'static str {
        gate_label_and_desc(&self.gate_mode).0
    }
}

/// What one run may do, from the time it was asked for.
pub(crate) struct RunAccess {
    asked_with: Access,
    in_force: Box<dyn Fn() -> Access + Send + Sync>,
    /// Tells the person that the run gets less than what it was asked for with.
    tell: Box<dyn Fn(String) + Send + Sync>,
}

impl RunAccess {
    /// For a run that is asked for now.
    pub(crate) fn from_now_on(
        state: &Arc<Shared>,
        tell: impl Fn(String) + Send + Sync + 'static,
    ) -> Self {
        let asked_with = Access::in_force(state);
        let state = Arc::clone(state);
        Self::new(asked_with, move || Access::in_force(&state), tell)
    }

    pub(crate) fn new(
        asked_with: Access,
        in_force: impl Fn() -> Access + Send + Sync + 'static,
        tell: impl Fn(String) + Send + Sync + 'static,
    ) -> Self {
        Self {
            asked_with,
            in_force: Box::new(in_force),
            tell: Box::new(tell),
        }
    }

    /// What a worker that starts now may do.
    pub(crate) fn for_a_worker(&self) -> Access {
        let in_force = (self.in_force)();
        let both = self.asked_with.and(&in_force);
        if both.args() != self.asked_with.args() {
            (self.tell)(format!(
                "The access level was changed from \"{}\" to \"{}\" before this started. It may only do what both allow.",
                self.asked_with.name(),
                in_force.name(),
            ));
        }
        both
    }
}

#[cfg(test)]
impl RunAccess {
    /// For a run during which nobody changes the level.
    pub(crate) fn unchanged(gate_mode: &str, booth: &str) -> Arc<Self> {
        let access = Access::new(gate_mode, booth);
        Arc::new(Self::new(access.clone(), move || access.clone(), |_| {}))
    }
}

#[cfg(test)]
mod tests {
    use super::Access;

    #[test]
    fn two_levels_together_allow_what_both_allow() {
        for (one, other, both) in [
            (("free", "off"), ("free", "off"), ["free", "off"]),
            (("free", "off"), ("ask", "off"), ["workspace", "off"]),
            (
                ("workspace", "off"),
                ("free", "auto"),
                ["workspace", "auto"],
            ),
            (
                ("workspace", "required"),
                ("free", "off"),
                ["workspace", "required"],
            ),
            (
                ("free", "auto"),
                ("", "nonsense"),
                ["workspace", "required"],
            ),
        ] {
            let [one, other] = [one, other].map(|(gate, booth)| Access::new(gate, booth));
            let wanted = ["--gate", both[0], "--booth", both[1]];
            assert_eq!(one.and(&other).args(), wanted);
            assert_eq!(other.and(&one).args(), wanted);
        }
    }

    #[test]
    fn a_worker_is_refused_all_that_the_level_refuses() {
        let args = |level: &str| Access::new(level, "off").args().join(" ");
        let full_auto = "--gate workspace --booth required --no-push --no-secret-reads";
        assert_eq!(args("full_auto"), full_auto);
        assert_eq!(
            args("dev"),
            "--gate workspace --booth off --no-secret-reads"
        );

        let changed = Access::new("free", "off").and(&Access::new("full_auto", "off"));
        assert_eq!(changed.args().join(" "), full_auto);
    }
}
