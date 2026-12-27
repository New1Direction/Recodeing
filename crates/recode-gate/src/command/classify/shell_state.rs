//! The commands that change what the rest of the line means: what the next stage reads, the folder, the variables, and
//! `source`, which runs a text in the same shell.

use super::super::arguments::pure_substitution;
use super::super::printed::{is_echo_flag, render_printf, unescape};
use super::super::{CommandClass, Env, Inspector, StageInfo};
use super::Call;
use crate::paths::lexical_absolute;
use crate::shell;
use std::path::Path;

/// What `echo` prints, when all of it is known.
pub(super) fn echo(call: &Call<'_>, info: &mut StageInfo) {
    if !call.args.iter().all(|arg| arg.exact) {
        return;
    }
    let texts = call.args.iter().map(|arg| arg.text.as_str());
    let body: Vec<&str> = texts.skip_while(|text| is_echo_flag(text)).collect();
    let raw = body.join(" ");
    // Whether `\n` is a line break depends on the shell and on `-e`. Both readings are kept; either may be what the
    // next stage gets.
    let mut readings = vec![unescape(&raw, false)];
    if readings[0] != raw {
        readings.push(raw);
    }
    info.printed = Some(readings);
}

/// What `printf` prints. A format this reader does not model leaves that unknown.
pub(super) fn printf(call: &Call<'_>, info: &mut StageInfo) {
    if !call.args.iter().all(|arg| arg.exact) {
        return;
    }
    let texts: Vec<&str> = call.args.iter().map(|arg| arg.text.as_str()).collect();
    let texts = match texts.split_first() {
        Some((&"--", rest)) => rest,
        _ => &texts[..],
    };
    info.printed = texts
        .split_first()
        .and_then(|(format, operands)| render_printf(format, operands))
        .map(|text| vec![text]);
}

/// After `unset`, `read` and the like the named variables hold something this reader cannot know.
pub(super) fn forget(call: &Call<'_>, env: &mut Env) {
    for arg in call.args {
        if shell::is_name(&arg.text) {
            env.vars.insert(arg.text.clone(), None);
        }
    }
}

impl Inspector<'_> {
    pub(super) fn change_folder(&self, call: &Call<'_>, env: &mut Env) {
        // `-P`, `-L`, `-e`, `-@` and `--` come before the directory.
        let is_option = |text: &str| matches!(text, "-P" | "-L" | "-e" | "-@");
        let mut args = call
            .args
            .iter()
            .skip_while(|arg| arg.exact && is_option(&arg.text))
            .peekable();
        args.next_if(|arg| arg.text == "--");
        env.cwd = match (args.next(), &env.cwd) {
            (None, _) => Some(self.cx.home.to_path_buf()),
            (Some(arg), cwd) if arg.exact && arg.text != "-" => {
                let folder = Path::new(&arg.text);
                if folder.is_absolute() {
                    Some(lexical_absolute(folder, Path::new("/")))
                } else {
                    cwd.as_ref().map(|cwd| lexical_absolute(folder, cwd))
                }
            }
            _ => None,
        };
    }

    /// `export NAME=value` and its relatives.
    pub(super) fn declare(&self, call: &Call<'_>, env: &mut Env) {
        for word in call.words {
            if let Some((var, value)) = shell::split_assignment(word) {
                let arg = self.resolve(&value, env);
                env.vars.insert(var, arg.exact.then_some(arg.text));
            }
        }
    }

    pub(super) fn source(&mut self, call: &Call<'_>, env: &Env, info: &StageInfo) {
        // Sourcing a here-document, or what a substitution prints, runs that text.
        if call.words.first().is_some_and(pure_substitution) {
            if info.network {
                self.find(
                    CommandClass::Outward,
                    "pipe_to_shell",
                    "it downloads a program and runs it straight away, before anyone can read it",
                    &call.label,
                );
            }
            self.substituted(info, env, call.depth);
        }
        if let Some(text) = call.stdin_text
            && matches!(call.first(), Some("/dev/stdin" | "/dev/fd/0"))
        {
            self.script(text, &mut self.fork(env), call.depth + 1);
        }
    }
}
