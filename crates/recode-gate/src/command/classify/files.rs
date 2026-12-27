//! The commands that write files or disks. `rm`, `find`, `cp`, `mv` and `git` have files of their own next to this folder.

use super::super::arguments::{option_values, quoted_word};
use super::super::tables::OWNABLE_SYSTEM_DIRS;
use super::super::targets::{device_name, is_disk, operand_targets};
use super::super::{CommandClass, Env, Inspector, StageInfo, Target};
use super::Call;
use crate::paths::same_path;
use crate::shell;
use std::path::Path;

impl Inspector<'_> {
    /// What the arguments that do not start with a dash name, after the first `skipped` of them.
    fn named_files(&self, call: &Call<'_>, env: &Env, skipped: usize) -> Vec<Target> {
        call.words
            .iter()
            .zip(call.args)
            .filter(|(_, arg)| !arg.text.starts_with('-'))
            .skip(skipped)
            .flat_map(|(word, _)| self.targets(word, env))
            .collect()
    }

    /// `chmod`, `chown` and `chgrp`, for a whole tree.
    pub(super) fn permissions(&mut self, call: &Call<'_>, env: &Env) {
        if !call.has("--recursive") && !call.has_short('R') {
            return;
        }
        // The first operand is the mode or owner; the rest are files. A mode that takes permissions away (`-w`) starts
        // with a dash and is not an operand.
        let dash_mode = call.args.iter().any(|arg| {
            arg.text.len() > 1
                && arg.text.starts_with('-')
                && arg.text[1..].chars().all(|c| "rwxXstugo".contains(c))
        });
        let files = self.named_files(call, env, usize::from(!dash_mode));
        let fold = self.cx.case_insensitive;
        let is_ownable = |path: &Path| {
            let mut dirs = OWNABLE_SYSTEM_DIRS.iter();
            dirs.any(|dir| same_path(path, Path::new(dir), fold))
        };
        let hit = files.iter().find_map(|target| match target {
            Target::Exact(path) | Target::ChildrenOf(path)
                if self.system_dir(path) && !is_ownable(path) =>
            {
                Some(path.display().to_string())
            }
            _ => None,
        });
        if let Some(path) = hit {
            self.find(
                CommandClass::Catastrophic,
                "permissions",
                format!("it changes the owner or permissions of everything under `{path}`, which breaks the system"),
                &call.label,
            );
        }
    }

    pub(super) fn dd(&mut self, call: &Call<'_>, env: &Env) {
        for (word, arg) in call.words.iter().zip(call.args) {
            let Some(rest) = arg.text.strip_prefix("of=") else {
                continue;
            };
            // `of=path` written plainly keeps its pieces (a `~`, a variable). Quoted any other way (`"of=/dev/sda"`,
            // `of\=..`) it is still the same operand.
            let value = match shell::split_assignment(word) {
                Some((key, value)) if key == "of" => value,
                _ if arg.exact => quoted_word(rest),
                _ => continue,
            };
            let targets = self.targets(&value, env);
            self.disk_write(&targets, &call.label);
            self.note_writes(&targets);
        }
    }

    pub(super) fn disk_tool(&mut self, call: &Call<'_>) {
        let only_asking = ["--help", "-h", "-V", "--version"];
        if !only_asking.into_iter().any(|flag| call.has(flag)) {
            self.find(
                CommandClass::Catastrophic,
                "disk",
                "it formats or wipes a disk",
                &call.label,
            );
        }
    }

    pub(super) fn shred(&mut self, call: &Call<'_>, env: &Env) {
        let files = self.named_files(call, env, 0);
        let has_a_disk = files.iter().any(|target| {
            matches!(target, Target::Exact(path) if device_name(path).is_some_and(is_disk))
        });
        let (class, category, reason) = if has_a_disk {
            (
                CommandClass::Catastrophic,
                "disk",
                "it overwrites a whole disk",
            )
        } else {
            (
                CommandClass::Destructive,
                "filesystem",
                "it overwrites files so that they cannot be recovered",
            )
        };
        self.find(class, category, reason, &call.label);
        self.note_writes(&files);
    }

    pub(super) fn truncate(&mut self, call: &Call<'_>, env: &Env) {
        let valued = ["-s", "--size", "-r", "--reference"];
        let is_size = |text: &str| matches!(text, "-s" | "--size");
        let mut pairs = call.args.windows(2);
        let to_zero = pairs.any(|pair| is_size(&pair[0].text) && pair[1].text == "0")
            || call.has("-s0")
            || call.has("--size=0");
        if to_zero {
            self.find(
                CommandClass::Destructive,
                "filesystem",
                "it empties files",
                &call.label,
            );
        }
        let files = operand_targets(self, call.words, call.args, env, &valued);
        self.note_writes(&files);
    }

    pub(super) fn tee(&mut self, call: &Call<'_>, env: &Env, info: &mut StageInfo) {
        let files = operand_targets(self, call.words, call.args, env, &[]);
        info.passes_stdin = true;
        self.disk_write(&files, &call.label);
        let appends = call.has("-a") || call.has("--append");
        for target in files.iter().filter(|_| !appends) {
            let Target::Exact(path) = target else {
                continue;
            };
            if device_name(path).is_none() && self.important(path) && (self.cx.exists)(path) {
                self.find(
                    CommandClass::Destructive,
                    "filesystem",
                    format!("it replaces the contents of `{}`", path.display()),
                    &call.label,
                );
            }
        }
        self.note_writes(&files);
    }

    /// `touch`, `mkdir` and `rmdir`.
    pub(super) fn make(&mut self, call: &Call<'_>, env: &Env) {
        let valued = ["-m", "--mode", "-t", "-d", "--date", "-r", "--reference"];
        let files = operand_targets(self, call.words, call.args, env, &valued);
        self.note_writes(&files);
    }

    /// Where `curl` and `wget` put a download. `-` is standard output.
    pub(super) fn download(&mut self, call: &Call<'_>, env: &Env) {
        // The short options of each that take a value: in `-uname:o.key` the `o` is part of a value, not the output
        // option.
        let (letter, longs, valued): (char, &[&str], &str) = if call.name == "curl" {
            ('o', &["--output"], "AbcCdDeEFHKmPQrtTuUwxXyYz")
        } else {
            ('O', &["--output-document"], "oaeiBtTwQPUlARDIX")
        };
        let files: Vec<Target> = option_values(call.words, call.args, letter, longs, valued)
            .into_iter()
            .filter(|value| value.literal().as_deref() != Some("-"))
            .flat_map(|value| self.targets(&value, env))
            .collect();
        self.disk_write(&files, &call.label);
        self.note_writes(&files);
    }
}
