//! What one command does, by its name and arguments.
//!
//! [`shell_state`] has the commands that change what the rest of the line means, [`files`] those that write files or
//! disks, and [`noticed`] those of which the arguments alone say enough. The tables in [`super::rows`] have the rest.

mod files;
mod noticed;
mod shell_state;

use super::arguments::{
    deployish, destructive_sql, is_format_tool, is_python, positionals, script_name,
};
use super::describe::describe;
use super::rows::ROWS;
use super::tables::{DB_CLIENTS, FETCHERS, INTERPRETERS};
use super::{Arg, CommandClass, Env, Inspector, StageInfo};
use crate::shell::Word;

/// One command, after wrappers such as `sudo` were taken off.
pub(super) struct Call<'a> {
    name: &'a str,
    /// The words after the name, and `args` the same with their expansions applied.
    words: &'a [Word],
    args: &'a [Arg],
    /// The arguments that are not options.
    positional: Vec<&'a str>,
    /// What is known to arrive on its standard input.
    stdin_text: Option<&'a str>,
    /// How many command lines this one is nested in.
    depth: usize,
    /// As it is shown in a finding.
    label: String,
}

impl<'a> Call<'a> {
    pub(super) fn of(
        name: &'a str,
        words: &'a [Word],
        args: &'a [Arg],
        stdin_text: Option<&'a str>,
        depth: usize,
    ) -> Call<'a> {
        let mut positional = positionals(args);
        if name == "cargo" && positional.first().is_some_and(|p| p.starts_with('+')) {
            // `cargo +nightly publish`: the toolchain is not the subcommand.
            positional.remove(0);
        }
        Call {
            name,
            words,
            args,
            positional,
            stdin_text,
            depth,
            label: describe(name, args),
        }
    }

    fn has(&self, flag: &str) -> bool {
        self.args.iter().any(|arg| arg.text == flag)
    }

    /// Whether `letter` is among the short options, also in a group such as `-rf`.
    fn has_short(&self, letter: char) -> bool {
        self.args.iter().any(|arg| {
            arg.text.starts_with('-') && !arg.text.starts_with("--") && arg.text.contains(letter)
        })
    }

    /// The first argument that is not an option.
    fn first(&self) -> Option<&'a str> {
        self.positional.first().copied()
    }

    fn any_positional(&self, is_it: impl Fn(&str) -> bool) -> bool {
        self.positional.iter().any(|text| is_it(text))
    }

    /// Its arguments and what arrives on its standard input.
    fn text(&self) -> String {
        let texts = self.args.iter().map(|arg| arg.text.as_str());
        let joined = texts.collect::<Vec<_>>().join(" ");
        match self.stdin_text {
            Some(text) => format!("{joined} {text}"),
            None => joined,
        }
    }

    /// Whether it runs what arrives on its standard input as a program.
    fn runs_its_input(&self) -> bool {
        if !INTERPRETERS.contains(&self.name) && !is_python(self.name) {
            return false;
        }
        let runs_stdin = matches!(self.first(), None | Some("-"));
        let inline = ['c', 'e', 'm']
            .into_iter()
            .any(|letter| self.has_short(letter))
            || self.has("--version")
            || self.has("-V");
        runs_stdin && !inline
    }
}

impl Inspector<'_> {
    pub(super) fn classify(
        &mut self,
        call: &Call<'_>,
        env: &mut Env,
        info: &mut StageInfo,
        fed_by_xargs: bool,
    ) {
        info.text = call.text();
        info.network |= FETCHERS.contains(&call.name);
        info.reads_script |= call.runs_its_input();
        self.by_name(call, env, info, fed_by_xargs);
        if let Some((class, category, reason)) = noticed::by_arguments(call) {
            self.find(class, category, reason, &call.label);
        }
        self.database(call, info);
        self.by_table(call);
        self.by_script_name(call);
    }

    /// The commands that change something this reader keeps track of. A name is in one place only: here, or in
    /// [`noticed::by_arguments`].
    fn by_name(
        &mut self,
        call: &Call<'_>,
        env: &mut Env,
        info: &mut StageInfo,
        fed_by_xargs: bool,
    ) {
        let (name, words, args) = (call.name, call.words, call.args);
        let label = call.label.as_str();
        match name {
            "echo" => shell_state::echo(call, info),
            "printf" => shell_state::printf(call, info),
            "cat" if call.positional.is_empty() => {
                info.printed = call.stdin_text.map(|text| vec![text.to_string()]);
                info.passes_stdin = true;
            }
            "cd" | "pushd" => self.change_folder(call, env),
            "popd" => env.cwd = None,
            "export" | "declare" | "local" | "readonly" | "typeset" => self.declare(call, env),
            "unset" | "read" | "for" | "select" => shell_state::forget(call, env),
            "source" | "." => self.source(call, env, info),
            "rm" | "unlink" => self.rm(name, words, args, env, label, fed_by_xargs),
            "find" => self.find_command(words, args, env, call.depth, label),
            "chmod" | "chown" | "chgrp" => self.permissions(call, env),
            "dd" => self.dd(call, env),
            "mke2fs" | "mkswap" | "wipefs" | "blkdiscard" => self.disk_tool(call),
            _ if is_format_tool(name) => self.disk_tool(call),
            "shred" => self.shred(call, env),
            "truncate" => self.truncate(call, env),
            "tee" => self.tee(call, env, info),
            "touch" | "mkdir" | "rmdir" => self.make(call, env),
            "cp" | "mv" | "install" | "ln" => self.put_files(name, words, args, env, label),
            "curl" | "wget" => self.download(call, env),
            "git" | "hub" => self.git(words, args, env, call.depth, label),
            _ if name.starts_with("git-") => {
                self.git_subcommand(&name["git-".len()..], words, args, env, call.depth, label);
            }
            "gh" => self.gh(args, &call.positional, label),
            _ => {}
        }
    }

    fn database(&mut self, call: &Call<'_>, info: &mut StageInfo) {
        let reason = if DB_CLIENTS.contains(&call.name) {
            info.db_client = true;
            destructive_sql(&info.text)
                .then_some("it sends a statement that deletes a table, schema or database")
        } else {
            noticed::empties_a_django_database(call).then_some("it deletes the data in a database")
        };
        if let Some(reason) = reason {
            self.find(CommandClass::Destructive, "database", reason, &call.label);
        }
    }

    /// The subcommands in the tables.
    fn by_table(&mut self, call: &Call<'_>) {
        let is_tried = call
            .args
            .iter()
            .any(|arg| arg.text.starts_with("--dry-run") || arg.text == "--dryrun");
        // Only the long form: `-h` means other things (`shutdown -h now`).
        let asks_for_help = call.has("--help");
        for row in ROWS {
            let is_it = row.programs.contains(&call.name)
                && row
                    .paths
                    .iter()
                    .any(|path| call.positional.starts_with(path));
            if is_it && !asks_for_help && !(is_tried && row.class == CommandClass::Outward) {
                self.find(row.class, row.category, row.reason, &call.label);
            }
        }
        if noticed::deletes_compose_volumes(call) {
            self.find(
                CommandClass::Destructive,
                "infra",
                "it deletes the volumes of a compose project",
                &call.label,
            );
        }
    }

    /// `npm run deploy`: nobody can say what it does, but its name does.
    fn by_script_name(&mut self, call: &Call<'_>) {
        let script = script_name(call.name, &call.positional);
        if let Some(script) = script.filter(|script| deployish(script)) {
            self.find(
                CommandClass::Outward,
                "deploy",
                format!("it runs `{script}`, which by its name publishes or deploys"),
                &call.label,
            );
        }
    }
}
