//! Variables while a command line is read, and how far they are followed.
//!
//! A line of 200 characters can ask for gigabytes: `a=$a$a` doubles a variable each time it is
//! repeated. So every use of a variable, and every copy of the variables made for a subshell, is
//! counted, and past [`MAX_EXPANDED`] variables count as unknown. What the line would do can then
//! not be told, which is reported as [`CommandClass::Catastrophic`]: it is refused, not let through.
//!
//! Limits: the count is of characters, not of time or memory. Ordinary lines stay far below it; a
//! script of thousands of commands and hundreds of variables, given as one command line, can pass
//! it and has to be put in a file.

use super::{CommandClass, Env, Inspector};
use std::collections::HashMap;

/// The most characters of variables that are written out or copied for one command line.
const MAX_EXPANDED: usize = 32 * 1024 * 1024;

impl Inspector<'_> {
    /// Count `amount` characters. `false` when that is past the limit.
    fn expand(&self, amount: usize) -> bool {
        let expanded = self.expanded.get().saturating_add(amount);
        self.expanded.set(expanded);
        expanded <= MAX_EXPANDED
    }

    /// What a variable holds, when that is known.
    pub(super) fn variable(&self, name: &str, env: &Env) -> Option<String> {
        if let Some(known) = env.vars.get(name) {
            let known = known.as_ref()?;
            return self.expand(known.len()).then(|| known.clone());
        }
        match name {
            "HOME" => Some(self.cx.home.to_string_lossy().into_owned()),
            "PWD" => env
                .cwd
                .as_ref()
                .map(|cwd| cwd.to_string_lossy().into_owned()),
            "TMPDIR" => self
                .cx
                .temp_dirs
                .first()
                .map(|temp| temp.to_string_lossy().into_owned()),
            _ => None,
        }
    }

    /// What a subshell starts with: a copy of what is known, which it changes for itself.
    pub(super) fn fork(&self, env: &Env) -> Env {
        let is_spent = self.expanded.get() > MAX_EXPANDED;
        let held = |(name, value): (&String, &Option<String>)| {
            name.len() + value.as_ref().map_or(0, String::len) + size_of::<Option<String>>()
        };
        if is_spent || !self.expand(env.vars.iter().map(held).sum()) {
            return Env {
                vars: HashMap::new(),
                cwd: None,
            };
        }
        env.clone()
    }

    /// Say so when the variables of `line` were not followed to the end.
    pub(super) fn refuse_unread_growth(&mut self, line: &str) {
        if self.expanded.get() <= MAX_EXPANDED {
            return;
        }
        self.uncertain = true;
        self.find(
            CommandClass::Catastrophic,
            "unreadable",
            "its variables grow past what can be followed, so it cannot be told what it would do",
            line.trim(),
        );
    }
}
