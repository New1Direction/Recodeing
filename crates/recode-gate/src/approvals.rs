//! Remembered approvals: "do not ask me about this again in this take".
//!
//! When the person answers a gate question they can go further than "allow once":
//!
//! - **Allow this exact command for the rest of the take.** The same tool, the same command text
//!   and the same working directory will not be asked about again, whatever the reason was.
//! - **Allow this tool for the rest of the take.** The tool is no longer asked about just for
//!   being a tool that changes things (`ask` mode) or an outside tool (`ask` or `workspace`). It is
//!   still asked about when the command guard, the workspace guard or a rule has a specific
//!   concern.
//!
//! - **Run this exact command outside the sandbox for the rest of the take.** Kept apart from
//!   the first list: a command allowed inside the sandbox is asked about again outside it.
//! - **Always allow this program outside the sandbox.** Later commands of that program are not
//!   asked about for leaving the sandbox; see [`crate::outside_sandbox`] for what that covers.
//!
//! Limits: approvals live in memory only and are gone when the take ends; the caller may save
//! the programs allowed outside the sandbox and put them back with
//! [`Approvals::allow_outside_sandbox_program`]. "The same command"
//! means the same text: an extra space is a different command. Approvals never weaken the
//! floor: a guarded file or a catastrophic command is blocked before approvals are looked at.
//!
//! [`Approvals`] is a cheap handle; clones share one list. Build a new [`crate::Gate`] with the
//! same handle to keep approvals across a change of mode, or to share them with overdubs.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

/// One exact command, as approved.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CommandKey {
    /// The tool that runs the command.
    pub tool: String,
    /// The command line, byte for byte.
    pub command: String,
    /// The directory it runs in.
    pub cwd: Option<PathBuf>,
}

#[derive(Default)]
struct State {
    commands: BTreeSet<CommandKey>,
    tools: BTreeSet<String>,
    once_commands: BTreeMap<CommandKey, u32>,
    once_tools: BTreeMap<String, u32>,
    outside_commands: BTreeSet<CommandKey>,
    outside_programs: BTreeSet<String>,
}

/// The approvals remembered for one take. Clones share the same list.
#[derive(Clone, Default)]
pub struct Approvals {
    state: Arc<Mutex<State>>,
}

impl Approvals {
    /// An empty list.
    pub fn new() -> Approvals {
        Approvals::default()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while the lock was held cannot leave the two sets half-updated in a way that
        // matters: each update is a single insert. Carry on with what is there.
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Remember that this exact command may run without asking.
    pub fn allow_command(&self, key: CommandKey) {
        self.lock().commands.insert(key);
    }

    /// Remember that this tool need not be asked about just for changing things.
    pub fn allow_tool(&self, tool: &str) {
        self.lock().tools.insert(tool.to_string());
    }

    /// Permit this exact command one additional time (consumed on next matching check).
    pub fn allow_command_once(&self, key: CommandKey) {
        let mut state = self.lock();
        let entry = state.once_commands.entry(key).or_insert(0);
        *entry = entry.saturating_add(1);
    }

    /// Permit this tool one additional time (consumed on next matching check).
    pub fn allow_tool_once(&self, tool: &str) {
        let mut state = self.lock();
        let entry = state.once_tools.entry(tool.to_string()).or_insert(0);
        *entry = entry.saturating_add(1);
    }

    /// Consume one single-use command approval if present.
    pub fn take_command_once(&self, key: &CommandKey) -> bool {
        let mut state = self.lock();
        let Some(remaining) = state.once_commands.get_mut(key) else {
            return false;
        };
        if *remaining <= 1 {
            state.once_commands.remove(key);
        } else {
            *remaining -= 1;
        }
        true
    }

    /// Consume one single-use tool approval if present.
    pub fn take_tool_once(&self, tool: &str) -> bool {
        let mut state = self.lock();
        let Some(remaining) = state.once_tools.get_mut(tool) else {
            return false;
        };
        if *remaining <= 1 {
            state.once_tools.remove(tool);
        } else {
            *remaining -= 1;
        }
        true
    }

    /// Whether this exact command was approved.
    pub fn has_command(&self, key: &CommandKey) -> bool {
        self.lock().commands.contains(key)
    }

    /// Whether this exact command was approved for where it wants to run. One that was allowed inside the
    /// sandbox is not thereby allowed outside it.
    pub(crate) fn remembers(&self, key: &CommandKey, outside_sandbox: bool) -> bool {
        match outside_sandbox {
            true => self.has_outside_sandbox_command(key),
            false => self.has_command(key),
        }
    }

    /// Whether this tool was approved.
    pub fn has_tool(&self, tool: &str) -> bool {
        self.lock().tools.contains(tool)
    }

    /// The approved tools, sorted.
    pub fn tools(&self) -> Vec<String> {
        self.lock().tools.iter().cloned().collect()
    }

    /// The approved commands, sorted.
    pub fn commands(&self) -> Vec<CommandKey> {
        self.lock().commands.iter().cloned().collect()
    }

    /// Remember that this exact command may run outside the sandbox without asking.
    pub fn allow_outside_sandbox_command(&self, key: CommandKey) {
        self.lock().outside_commands.insert(key);
    }

    /// Whether this exact command was approved to run outside the sandbox.
    pub fn has_outside_sandbox_command(&self, key: &CommandKey) -> bool {
        self.lock().outside_commands.contains(key)
    }

    /// Remember that commands of this program may run outside the sandbox without asking. A
    /// name that says nothing about what will run (a shell, an interpreter, a wrapper) is not
    /// kept: see [`crate::outside_sandbox::may_always_leave`].
    pub fn allow_outside_sandbox_program(&self, program: &str) {
        if crate::outside_sandbox::may_always_leave(program) {
            self.lock().outside_programs.insert(program.to_string());
        }
    }

    /// The programs approved to run outside the sandbox, sorted.
    pub fn outside_sandbox_programs(&self) -> Vec<String> {
        self.lock().outside_programs.iter().cloned().collect()
    }

    /// Forget everything.
    pub fn clear(&self) {
        let mut state = self.lock();
        state.commands.clear();
        state.tools.clear();
        state.once_commands.clear();
        state.once_tools.clear();
        state.outside_commands.clear();
        state.outside_programs.clear();
    }
}

impl std::fmt::Debug for Approvals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.lock();
        f.debug_struct("Approvals")
            .field("commands", &state.commands.len())
            .field("tools", &state.tools)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(command: &str, cwd: &str) -> CommandKey {
        CommandKey {
            tool: "execute_command".into(),
            command: command.into(),
            cwd: Some(PathBuf::from(cwd)),
        }
    }

    #[test]
    fn commands_are_matched_exactly() {
        let approvals = Approvals::new();
        approvals.allow_command(key("git push origin main", "/w/app"));
        assert!(approvals.has_command(&key("git push origin main", "/w/app")));
        assert!(!approvals.has_command(&key("git push origin main ", "/w/app")));
        assert!(!approvals.has_command(&key("git push origin main", "/w/other")));
        assert!(!approvals.has_command(&key("git push --force origin main", "/w/app")));
        let other_tool = CommandKey {
            tool: "rack__shell".into(),
            ..key("git push origin main", "/w/app")
        };
        assert!(!approvals.has_command(&other_tool));
    }

    #[test]
    fn clones_share_one_list_and_clear_empties_it() {
        let approvals = Approvals::new();
        let shared = approvals.clone();
        shared.allow_tool("edit_file");
        assert!(approvals.has_tool("edit_file"));
        assert!(!approvals.has_tool("write_file"));
        assert_eq!(approvals.tools(), vec!["edit_file".to_string()]);
        approvals.allow_command(key("ls", "/"));
        assert_eq!(shared.commands().len(), 1);
        approvals.clear();
        assert!(!shared.has_tool("edit_file"));
        assert!(shared.commands().is_empty());
        assert!(format!("{approvals:?}").contains("Approvals"));
    }
}
