//! Finding the command under its wrappers (`sudo`, `env`, `xargs`, ..) and in the text given to a shell.

use super::arguments::{is_python, pure_substitution, skip_options};
use super::classify::Call;
use super::describe::describe;
use super::tables::{GNU, SHELLS};
use super::{Arg, CommandClass, Env, Inspector, MAX_DEPTH, StageInfo};
use crate::shell::Word;

impl Inspector<'_> {
    /// Peel wrappers off `words`, then classify the command underneath.
    pub(super) fn run(
        &mut self,
        words: &[Word],
        env: &mut Env,
        depth: usize,
        stdin_text: Option<&str>,
        info: &mut StageInfo,
        mut fed_by_xargs: bool,
    ) {
        if depth > MAX_DEPTH {
            // `find -exec find -exec ...` nested past the limit.
            self.uncertain = true;
            return;
        }
        let mut rest: &[Word] = words;
        // Each pass removes one wrapper. The bound only stops a pathological line.
        for _ in 0..16 {
            let Some(first) = rest.first() else { return };
            let head = self.resolve(first, env);
            if !head.exact {
                // The program's name is decided at run time.
                self.uncertain = true;
                return;
            }
            let name = self.command_name(&head.text);
            let after = &rest[1..];
            let args: Vec<Arg> = after.iter().map(|word| self.resolve(word, env)).collect();
            match name.as_str() {
                "sudo" | "doas" => {
                    let skipped = skip_options(
                        &args,
                        &[
                            "-u", "-g", "-h", "-p", "-C", "-D", "-R", "-T", "-U", "-r", "-t",
                            "--user", "--group", "--host", "--prompt", "--chdir", "--role",
                            "--type",
                        ],
                        true,
                    );
                    rest = &after[skipped..];
                }
                "env" => {
                    let split = args
                        .iter()
                        .position(|a| a.text == "-S" || a.text == "--split-string");
                    if let Some(at) = split
                        && let Some(script) = args.get(at + 1).filter(|a| a.exact)
                    {
                        self.script(&script.text.clone(), &mut self.fork(env), depth + 1);
                        return;
                    }
                    // The same with the text attached: `-S'cmd'`, `--split-string=cmd`.
                    let attached = args.iter().find_map(|a| {
                        a.text
                            .strip_prefix("--split-string=")
                            .or_else(|| a.text.strip_prefix("-S"))
                            .filter(|text| !text.is_empty())
                            .map(|text| (text.to_string(), a.exact))
                    });
                    if let Some((script, exact)) = attached {
                        if exact {
                            self.script(&script, &mut self.fork(env), depth + 1);
                        } else {
                            self.uncertain = true;
                        }
                        return;
                    }
                    let skipped = skip_options(&args, &["-u", "--unset", "-C", "--chdir"], true);
                    rest = &after[skipped..];
                }
                "nohup" | "setsid" | "builtin" | "chronic" | "unbuffer" | "time" | "busybox"
                | "toybox" | "exec" | "caffeinate" | "arch" | "ionice" | "nice" | "stdbuf"
                | "coproc" => {
                    let value_flags: &[&str] = match name.as_str() {
                        "exec" => &["-a"],
                        "caffeinate" => &["-t", "-w"],
                        "arch" => &["-arch"],
                        "ionice" => &["-c", "-n", "-p"],
                        "nice" => &["-n", "--adjustment"],
                        "stdbuf" => &["-i", "-o", "-e"],
                        "time" => &["-f", "-o"],
                        _ => &[],
                    };
                    let skipped = skip_options(&args, value_flags, false);
                    rest = &after[skipped..];
                }
                "command" => {
                    if args
                        .first()
                        .is_some_and(|a| a.text == "-v" || a.text == "-V")
                    {
                        // A lookup, not a run.
                        return;
                    }
                    let skipped = skip_options(&args, &[], false);
                    rest = &after[skipped..];
                }
                "timeout" | "gtimeout" => {
                    let skipped =
                        skip_options(&args, &["-s", "--signal", "-k", "--kill-after"], false);
                    // The first operand is the duration.
                    rest = &after[(skipped + 1).min(after.len())..];
                }
                "watch" => {
                    let skipped =
                        skip_options(&args, &["-n", "--interval", "-q", "--equexit"], false);
                    self.nested(&args[skipped..], env, depth);
                    return;
                }
                "xargs" | "gxargs" => {
                    let skipped = skip_options(
                        &args,
                        &[
                            "-I",
                            "-n",
                            "-P",
                            "-L",
                            "-s",
                            "-d",
                            "-E",
                            "-a",
                            "-J",
                            "-R",
                            "-S",
                            "--max-args",
                            "--max-procs",
                            "--delimiter",
                            "--arg-file",
                            "--max-lines",
                            "--max-chars",
                            "--eof",
                            "--replace",
                        ],
                        false,
                    );
                    fed_by_xargs = true;
                    rest = &after[skipped..];
                }
                "npx" | "bunx" | "pnpx" | "uvx" => {
                    if let Some(at) = args
                        .iter()
                        .position(|a| a.text == "-c" || a.text == "--call")
                    {
                        self.nested(&args[at + 1..(at + 2).min(args.len())], env, depth);
                        return;
                    }
                    let skipped =
                        skip_options(&args, &["-p", "--package", "--from", "--with"], false);
                    rest = &after[skipped..];
                }
                "npm" | "pnpm" | "yarn" | "bun" | "uv" | "poetry" | "pdm" | "bundle" | "pipx"
                    if runs_another(&name, &args).is_some() =>
                {
                    let skip = runs_another(&name, &args).unwrap_or(0);
                    rest = &after[skip.min(after.len())..];
                }
                "su" => {
                    if let Some(at) = args
                        .iter()
                        .position(|a| a.text == "-c" || a.text == "--command")
                    {
                        self.nested(&args[at + 1..(at + 2).min(args.len())], env, depth);
                    }
                    return;
                }
                "trap" => {
                    // `trap 'commands' SIGNAL..`: the first operand runs later, as a command
                    // line. `trap - INT`, `trap -p` and `trap -l` run nothing.
                    let listing = args
                        .first()
                        .is_some_and(|a| matches!(a.text.as_str(), "-p" | "-l"));
                    let skipped = usize::from(args.first().is_some_and(|a| a.text == "--"));
                    if !listing
                        && let Some(action) = args.get(skipped)
                        && action.text != "-"
                    {
                        self.nested(std::slice::from_ref(action), env, depth);
                    }
                    return;
                }
                "eval" => {
                    if info.network {
                        self.find(
                            CommandClass::Outward,
                            "pipe_to_shell",
                            "it downloads a program and runs it straight away, before anyone can read it",
                            &describe(&name, &args),
                        );
                    }
                    self.substituted(info, env, depth);
                    self.nested(&args, env, depth);
                    return;
                }
                _ if SHELLS.contains(&name.as_str()) => {
                    if fed_by_xargs {
                        // The program text, or part of it, arrives on a pipe.
                        self.uncertain = true;
                    }
                    self.shell(&name, after, &args, env, depth, stdin_text, info);
                    return;
                }
                _ if is_python(&name) && module_run(&args).is_some() => {
                    // `python -m twine upload` is `twine upload`.
                    let at = module_run(&args).unwrap_or(0);
                    rest = &after[at..];
                }
                _ => {
                    let call = Call::of(&name, after, &args, stdin_text, depth);
                    self.classify(&call, env, info, fed_by_xargs);
                    return;
                }
            }
        }
        self.uncertain = true;
    }

    pub(super) fn command_name(&self, text: &str) -> String {
        let base = text.rsplit('/').next().unwrap_or(text);
        let name = if self.cx.case_insensitive {
            base.to_lowercase()
        } else {
            base.to_string()
        };
        match name.strip_prefix('g') {
            Some(plain) if GNU.contains(&plain) => plain.to_owned(),
            _ => name,
        }
    }

    /// Read arguments that are themselves a command line (`eval a b`, `watch cmd`, `su -c cmd`).
    pub(super) fn nested(&mut self, args: &[Arg], env: &Env, depth: usize) {
        if args.is_empty() {
            return;
        }
        if args.iter().any(|arg| !arg.exact) {
            self.uncertain = true;
        }
        let source = args
            .iter()
            .map(|arg| arg.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        self.script(&source, &mut self.fork(env), depth + 1);
    }

    #[allow(clippy::too_many_arguments)]
    fn shell(
        &mut self,
        name: &str,
        words: &[Word],
        args: &[Arg],
        env: &Env,
        depth: usize,
        stdin_text: Option<&str>,
        info: &mut StageInfo,
    ) {
        // Options first. `-c` only says that the first operand is the program text; other
        // options, and `--`, may still come between the two (`bash -c -e -- 'text'`).
        let mut index = 0;
        let mut program_text = false;
        let mut stdin_flag = false;
        while index < args.len() {
            let text = args[index].text.as_str();
            if text == "--" || text == "-" {
                index += 1;
                break;
            }
            if matches!(text, "-o" | "+o" | "-O" | "+O" | "--rcfile" | "--init-file") {
                index += 2;
                continue;
            }
            if !(text.starts_with('-') || text.starts_with('+')) {
                break;
            }
            if text.starts_with('-') && !text.starts_with("--") {
                program_text |= text.contains('c');
                stdin_flag |= text.contains('s');
            }
            index += 1;
        }
        let operand = match (words.get(index), args.get(index)) {
            (Some(word), Some(arg)) => Some((word, arg)),
            _ => None,
        };
        let from_network = |inspector: &mut Self, word: &Word| {
            if info.network && pure_substitution(word) {
                inspector.find(
                    CommandClass::Outward,
                    "pipe_to_shell",
                    "it downloads a program and runs it straight away, before anyone can read it",
                    &describe(name, args),
                );
            }
        };

        if program_text {
            // Standard input is only data, and what follows the text is `$0` and arguments.
            match operand {
                Some((word, script)) => {
                    from_network(self, word);
                    if script.exact {
                        self.script(&script.text, &mut self.fork(env), depth + 1);
                    } else {
                        self.uncertain = true;
                        if pure_substitution(word) {
                            self.substituted(info, env, depth);
                        }
                    }
                }
                None => self.uncertain = true,
            }
            return;
        }
        let mut script_from_stdin = true;
        if !stdin_flag && let Some((word, file)) = operand {
            // A script file. Its contents are not read; a file produced by a download is the
            // same thing as a pipe from the network.
            script_from_stdin = file.text == "/dev/stdin";
            from_network(self, word);
            if pure_substitution(word) {
                // `bash <(..)`: the file is whatever the substitution prints.
                self.uncertain = true;
                self.substituted(info, env, depth);
            }
        }
        if script_from_stdin {
            match stdin_text {
                Some(text) => {
                    self.script(text, &mut self.fork(env), depth + 1);
                }
                None => info.reads_script = true,
            }
        }
    }
}

/// For package managers: when the arguments say "run this other program", how many arguments to
/// drop to reach it. `npm exec x`, `pnpm dlx x`, `yarn dlx x`, `bun x x`, `uv run x`,
/// `poetry run x`, `bundle exec x`, `pipx run x`.
fn runs_another(name: &str, args: &[Arg]) -> Option<usize> {
    let wanted: &[&str] = match name {
        "npm" => &["exec"],
        "pnpm" | "yarn" => &["exec", "dlx"],
        "bun" => &["x"],
        "uv" | "poetry" | "pdm" | "pipx" => &["run"],
        "bundle" => &["exec"],
        _ => return None,
    };
    let at = args.iter().position(|arg| !arg.text.starts_with('-'))?;
    if !wanted.contains(&args[at].text.as_str()) {
        return None;
    }
    let mut next = at + 1;
    while args.get(next).is_some_and(|arg| arg.text.starts_with('-')) {
        let dashes = args[next].text == "--";
        next += 1;
        if dashes {
            break;
        }
    }
    (next < args.len()).then_some(next)
}

/// For `python -m module args`: the index of `module`.
fn module_run(args: &[Arg]) -> Option<usize> {
    let at = args.iter().position(|arg| arg.text == "-m")?;
    // Everything before `-m` must be an option, or `-m` belongs to the script being run.
    if args[..at].iter().any(|arg| !arg.text.starts_with('-')) {
        return None;
    }
    (at + 1 < args.len()).then_some(at + 1)
}
