//! The person's answer "allow the network in this folder": its commands stay in the sandbox, with the network on.
//!
//! [`recode_ext::folder_network`] has the file it is kept in and says who decides. A command that asks to leave the
//! sandbox while the answer holds runs in the sandbox first, without a question, because most of them want the
//! network and nothing else. Its result says so. When the same command asks once more, that was not enough, and
//! the person is asked as before. What the person already allowed outside leaves as before.
//!
//! # Limits
//!
//! - It holds for the agent the person talks to, and for its `--until` check in the sandbox. Helpers, swarm
//!   workers and worktree tasks keep the network the run was started with.
//! - A command that ran in the sandbox first and then outside has run twice.
//! - An answer given elsewhere counts from the next start of the conversation. One that is taken back elsewhere, in a
//!   terminal or another window, counts from the next command on: the file is read again before each. A command that
//!   runs already keeps what it has.
//! - A file that cannot be read allows nothing and is never overwritten; a notice says so. An answer that cannot be kept
//!   counts for its command only: one that is in no file could not be taken back elsewhere.
//! - A run that saves nothing has no file, and an answer lasts as long as it.

use crate::*;
use recode_core::CallFacts;
use recode_core::config::BoothNetwork;
use recode_ext::folder_network::{self, NetworkFrom, NetworkRule};
use recode_gate::CommandKey;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Mutex;

#[derive(Default)]
pub(crate) struct FolderNetwork {
    /// Where an answer is kept, and the folder that it is for.
    file: Option<PathBuf>,
    folder: PathBuf,
    /// Whether an answer counts in this run: no flag and no limit of the project stands above it.
    counts: bool,
    /// What commands may reach where an answer does not count.
    fixed: Option<BoothNetwork>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    is_on: bool,
    /// The calls that asked to leave the sandbox and stay in it.
    kept_in: HashSet<String>,
    /// Those of them that have the network by an answer which could not be kept.
    once: HashSet<String>,
    /// Hashes of the commands that ran in the sandbox with the network on. Two that share one cost a question.
    ran: HashSet<u64>,
    /// What the person should be told at the next opportunity.
    notices: Vec<String>,
}

fn hash(command: &CommandKey) -> u64 {
    let mut hasher = DefaultHasher::new();
    command.hash(&mut hasher);
    hasher.finish()
}

impl FolderNetwork {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        let state = self.state.lock();
        state.unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether the file has the answer now. Where there is none, nobody can take it back.
    fn is_kept(&self) -> bool {
        let file = self.file.as_deref();
        file.is_none_or(|file| folder_network::is_allowed(file, &self.folder).unwrap_or(false))
    }

    /// The caller has kept the answer.
    fn switch(&self, is_on: bool) {
        let is_on = is_on && self.counts && self.is_kept();
        let mut state = self.state();
        state.is_on = is_on;
        state.ran.clear();
    }

    /// The state, after a look at whether the answer was taken back.
    fn now(&self) -> std::sync::MutexGuard<'_, State> {
        let mut state = self.state();
        if state.is_on && !self.is_kept() {
            state.is_on = false;
            state.ran.clear();
            state.notices.push(
                "The network was turned off for this folder. Commands that start from now on do not have it."
                    .to_owned(),
            );
        }
        state
    }

    /// What commands may reach, where they could reach `without` before the answer.
    pub(crate) fn network(&self, without: BoothNetwork) -> BoothNetwork {
        match self.now().is_on {
            true => BoothNetwork::Allow,
            false => self.fixed.unwrap_or(without),
        }
    }

    /// What `call` may reach.
    pub(crate) fn network_of(&self, call: &ToolCall, without: BoothNetwork) -> BoothNetwork {
        let is_once = self.state().once.remove(&call.id);
        match is_once {
            true => BoothNetwork::Allow,
            false => self.network(without),
        }
    }

    /// Whether to offer the answer to a command that asks to leave the sandbox.
    pub(crate) fn is_offered(&self, without: BoothNetwork) -> bool {
        self.counts && self.network(without) != BoothNetwork::Allow
    }

    /// Whether a command that asks to leave is to run in the sandbox first.
    pub(crate) fn tries_inside(&self, command: &CommandKey) -> bool {
        let state = self.now();
        state.is_on && !state.ran.contains(&hash(command))
    }

    /// A command is about to run in the sandbox.
    pub(crate) fn runs_inside(&self, command: &CommandKey) {
        let mut state = self.state();
        if state.is_on {
            state.ran.insert(hash(command));
        }
    }

    /// The person answered so when `call` asked: it stays in the sandbox, and the folder's answer is kept.
    pub(crate) fn allow(&self, folder: &Path, call: &ToolCall) {
        let file = self.file.as_deref();
        let saved = file.map_or(Ok(()), |file| folder_network::set(file, folder, true));
        if saved.is_ok() {
            self.switch(true);
        }
        let mut state = self.state();
        state.kept_in.insert(call.id.clone());
        if let Err(problem) = saved {
            state.once.insert(call.id.clone());
            state.notices.push(format!(
                "Could not save \"{}\". {problem} It is allowed for this command only.",
                recode_gate::OPTION_ALLOW_NETWORK
            ));
        }
    }

    /// Whether that was the answer to `call`. Says so once.
    pub(crate) fn takes_kept_in(&self, call: &ToolCall) -> bool {
        self.state().kept_in.remove(&call.id)
    }

    /// The pending notices, once.
    pub(crate) fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut self.state().notices)
    }
}

impl Agent {
    /// Says who decides about the network of this folder's commands, and where an answer for the folder is kept.
    /// Without a file it lasts as long as the run. The person is told `problem`, such as a file that could not
    /// be read. The network in the execution options is the one without the answer, and stays the helpers' own.
    pub fn set_folder_network(
        &mut self,
        rule: NetworkRule,
        file: Option<PathBuf>,
        problem: Option<String>,
    ) {
        let is_on = rule.from == NetworkFrom::Folder;
        self.folder_network = FolderNetwork {
            file,
            folder: self.root.clone(),
            counts: rule.folder_counts,
            fixed: (!rule.folder_counts).then_some(rule.commands),
            state: Mutex::new(State {
                is_on,
                notices: problem.into_iter().collect(),
                ..State::default()
            }),
        };
    }

    /// The person turned the network of this folder's commands on or off. It changes nothing where a flag or the
    /// project's own settings decide. The caller keeps it first: an answer that is not in the file turns nothing on.
    pub fn allow_network_in_folder(&mut self, allowed: bool) {
        self.folder_network.switch(allowed);
    }

    /// What the commands of this conversation may reach from the sandbox.
    pub fn command_network(&self) -> BoothNetwork {
        self.folder_network.network(self.execution.network)
    }

    fn command_key(&self, call: &ToolCall, facts: &CallFacts) -> Option<CommandKey> {
        let cwd = facts.command_cwd.as_deref().unwrap_or(&self.root);
        Some(CommandKey {
            tool: call.name.clone(),
            command: facts.command.clone()?,
            cwd: Some(cwd.to_path_buf()),
        })
    }

    /// Whether a command that asks to leave the sandbox runs in it first. One that the person already allowed
    /// outside does not.
    pub(crate) fn tries_inside_first(&self, call: &ToolCall, facts: &CallFacts) -> bool {
        let key = self.command_key(call, facts);
        facts.outside_sandbox
            && key.is_some_and(|key| self.folder_network.tries_inside(&key))
            && !self.gate.may_leave_sandbox(&call.name, facts, &self.root)
    }

    /// The call begins. A command that stays in the sandbox is noted: asking to leave it again means something.
    pub(crate) fn note_run_inside(&self, call: &ToolCall, facts: &CallFacts) {
        if let Some(key) = self
            .command_key(call, facts)
            .filter(|_| !facts.outside_sandbox)
        {
            self.folder_network.runs_inside(&key);
        }
    }
}
