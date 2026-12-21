//! The dev allowlist: the command lines `--gate dev` (`gate.dev_allowlist`) runs without asking.
//!
//! A line is on the list when every command in it is one of two kinds, written so that it
//! neither writes a file nor runs a program of the author's choosing.
//!
//! A tool that only reads, searches or reports ([`PURE_READ_TOOLS`], `sort`, `rg`, `sed`, `find`,
//! `git` and the like):
//!
//! - It is named bare (`grep`) or by a path in a system folder (`/usr/bin/grep`). `./ls` and
//!   `script/test` are files in the project, not `ls` and `test`.
//! - An assignment in front of it is one of [`HARMLESS_ENV_NAMES`]. `PATH=. ls` is not.
//! - No option makes it write or run something: `sort -o`, `uniq in out`, `rg --pre`, `fd -x`,
//!   a `sed` script that writes or runs ([`sed`]), `git -c`, `git diff --output`.
//! - Every argument is text this reader can see: no `$NAME` and no unquoted brace list such as
//!   `{-o,out}`. Tools with no such option ([`PURE_READ_TOOLS`]) take any argument.
//!
//! A build, test or lint tool ([`PROJECT_TOOLS`]):
//!
//! - It only builds, tests or checks. `cargo clippy --fix`, `eslint --fix`, `ruff format`,
//!   `prettier --write` and `npm install` change files or fetch packages.
//! - It may be the project's own copy (`.venv/bin/pytest`) and take any variable but `PATH`
//!   (`PYTHONPATH=src pytest`), because it runs the project's code or loads its configuration
//!   whatever its path and variables are.
//!
//! Limits: this is a floor against surprises, not confinement; the booth confines. Build and
//! test tools run the project's own code (`make test`, `npm test`, `cargo test`, `pytest`),
//! which can do whatever the booth allows. `git` reads the repository's configuration, which
//! can name a pager, a file-system monitor or a diff program. A bare name is whatever `PATH`
//! finds first. An unquoted glob that matches a file whose name starts with `-` hands that name
//! to the tool as an option.

use crate::shell::{self, Node, Pipeline, Redirect, Seg, Simple, Word};

mod sed;

/// Folders whose programs are the system's own, so `/usr/bin/grep` is `grep`.
const SYSTEM_PROGRAM_DIRS: &[&str] = &["/bin", "/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"];

/// Variables that change how output looks or how much is printed, never which program runs.
const HARMLESS_ENV_NAMES: &[&str] = &[
    "CI",
    "NO_COLOR",
    "FORCE_COLOR",
    "CLICOLOR",
    "CLICOLOR_FORCE",
    "TERM",
    "COLUMNS",
    "LINES",
    "LANG",
    "LC_ALL",
    "TZ",
    "RUST_BACKTRACE",
    "CARGO_TERM_COLOR",
    "NODE_ENV",
    "PYTHONUNBUFFERED",
    "GIT_TERMINAL_PROMPT",
    "GIT_OPTIONAL_LOCKS",
];

/// Build, test and lint tools. Each runs the project's own code or loads its configuration, so
/// its copy inside the project and a variable in front of it change nothing about what it can
/// do.
const PROJECT_TOOLS: &[&str] = &[
    "cargo", "npm", "pnpm", "yarn", "bun", "eslint", "ruff", "mypy", "pytest", "pyright", "tsc",
    "vitest", "jest", "ctest", "prettier", "python", "python3", "go", "make",
];

/// Tools with no option that writes a file or runs a program, so their arguments are not read.
const PURE_READ_TOOLS: &[&str] = &[
    "ls", "ll", "la", "cat", "head", "tail", "wc", "cut", "tr", "grep", "egrep", "fgrep", "stat",
    "readlink", "realpath", "basename", "dirname", "which", "type", "pwd", "printenv", "id",
    "whoami", "uname", "date", "echo", "true", "false", "test", "[", "diff", "cmp", "comm", "jq",
];

/// Whether every pipeline stage in `command` is a recognized non-destructive read-only,
/// status, search, linter, or test/build dev command with no write redirections or command
/// substitutions. Used by `--gate dev` (`gate.dev_allowlist`).
pub fn is_safe_dev_command(command: &str) -> bool {
    let script = shell::parse(command);
    if script.fork_bomb || script.pipelines.is_empty() {
        return false;
    }
    pipelines_are_safe_dev(&script.pipelines)
}

fn pipelines_are_safe_dev(pipelines: &[Pipeline]) -> bool {
    let mut saw_any_simple = false;
    for pipeline in pipelines {
        if pipeline.stages.is_empty() {
            return false;
        }
        for node in &pipeline.stages {
            match node {
                Node::Group { body, redirects } => {
                    if !redirects_are_safe_dev(redirects) || !pipelines_are_safe_dev(body) {
                        return false;
                    }
                    saw_any_simple = true;
                }
                Node::Simple(simple) => {
                    if !simple_is_safe_dev(simple) {
                        return false;
                    }
                    saw_any_simple = true;
                }
            }
        }
    }
    saw_any_simple
}

fn redirects_are_safe_dev(redirects: &[Redirect]) -> bool {
    redirects.iter().all(|redir| {
        if word_has_dynamic_eval(&redir.target) {
            return false;
        }
        if let Some(doc) = &redir.heredoc {
            return doc.quoted || shell::substitutions_in(&doc.body).is_empty();
        }
        if redir.op.writes() {
            return redir.target.literal().as_deref() == Some("/dev/null");
        }
        if redir.op == shell::RedirOp::Dup {
            // Allow descriptor dups such as `2>&1` or `2>/dev/null`, reject writing arbitrary files.
            return redir.target.literal().is_some_and(|t| {
                t == "-" || t == "/dev/null" || t.chars().all(|c| c.is_ascii_digit())
            });
        }
        true
    })
}

fn word_has_dynamic_eval(word: &Word) -> bool {
    word.segs
        .iter()
        .any(|seg| matches!(seg, Seg::Subst(_) | Seg::Opaque(_)))
}

fn word_static_text(word: &Word) -> Option<String> {
    let mut out = String::new();
    for seg in &word.segs {
        match seg {
            Seg::Lit { text, .. } => out.push_str(text),
            Seg::Tilde => out.push('~'),
            _ => return None,
        }
    }
    Some(out)
}

/// The program a command word names, and whether it is the system's: a bare name, which `PATH`
/// resolves, or a path in a system folder. Any other path is a file somebody wrote.
fn program_name(head: &str) -> (&str, bool) {
    match head.rsplit_once('/') {
        None => (head, true),
        Some((dir, name)) => (name, SYSTEM_PROGRAM_DIRS.contains(&dir)),
    }
}

/// Whether the variables set in front of `prog` leave it the program the list knows. `PATH`
/// changes what its name means. A tool that only reads takes [`HARMLESS_ENV_NAMES`]; a build,
/// test or lint tool runs the project's code whatever the other variables say.
fn variables_suit(prog: &str, variables: &[Variable]) -> bool {
    if PROJECT_TOOLS.contains(&prog) {
        !variables.iter().any(|(name, _)| name == "PATH")
    } else {
        variables.iter().all(is_harmless_variable)
    }
}

/// A variable set on the command line: its name, and its value when that is plain text.
type Variable = (String, Option<String>);

/// One of [`HARMLESS_ENV_NAMES`], or the pager set to `cat`, which is no pager.
fn is_harmless_variable((name, value): &Variable) -> bool {
    HARMLESS_ENV_NAMES.contains(&name.as_str())
        || (matches!(name.as_str(), "PAGER" | "GIT_PAGER") && value.as_deref() == Some("cat"))
}

/// The text of an argument the shell passes on as written. A variable, or an unquoted brace list
/// such as `{-o,out}`, becomes words this reader cannot see, so it has no text to give.
fn arg_text(word: &Word) -> Option<String> {
    if has_brace_list(word) {
        return None;
    }
    word_static_text(word)
}

/// Whether the word holds an unquoted `{a,b}` or `{1..3}`, which the shell turns into several
/// words. `HEAD@{1}` is not one.
fn has_brace_list(word: &Word) -> bool {
    let mut depth = 0usize;
    let mut separated = false;
    let mut previous = '\0';
    for seg in &word.segs {
        let Seg::Lit {
            text,
            quoted: false,
        } = seg
        else {
            previous = '\0';
            continue;
        };
        for c in text.chars() {
            match c {
                '{' => depth += 1,
                ',' if depth > 0 => separated = true,
                '.' if depth > 0 && previous == '.' => separated = true,
                '}' if depth > 0 => {
                    if separated {
                        return true;
                    }
                    depth -= 1;
                }
                _ => {}
            }
            previous = c;
        }
    }
    false
}

/// Whether `args` holds one of the `short` option letters, alone or in a cluster such as `-uo`,
/// or one of the `long` options: written whole, with `=value`, or cut short the way GNU tools
/// allow (`--outp`).
fn has_option(args: &[&str], short: &str, long: &[&str]) -> bool {
    args.iter().any(|arg| {
        if let Some(name) = arg.strip_prefix("--") {
            let name = name.split('=').next().unwrap_or(name);
            !name.is_empty() && long.iter().any(|option| option.starts_with(name))
        } else if let Some(cluster) = arg.strip_prefix('-') {
            let cluster = cluster.split('=').next().unwrap_or(cluster);
            cluster.chars().any(|c| short.contains(c))
        } else {
            false
        }
    })
}

/// How many files `uniq` is given: a second one is written to. A lone `-` and everything after
/// `--` are files. `-f`, `-s` and `-w` take a number, which is not a file; anything else after
/// them is counted, so `uniq -f in out` is two.
fn uniq_file_count(args: &[&str]) -> usize {
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let mut count = 0;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i];
        i += 1;
        if arg == "--" {
            return count + args.len() - i;
        }
        if arg == "-" || !arg.starts_with('-') {
            count += 1;
            continue;
        }
        let takes_number = match arg.strip_prefix("--") {
            Some(long) => matches!(long, "skip-fields" | "skip-chars" | "check-chars"),
            None => arg.ends_with(['f', 's', 'w']),
        };
        if takes_number && args.get(i).is_some_and(|next| is_number(next)) {
            i += 1;
        }
    }
    count
}

fn simple_is_safe_dev(simple: &Simple) -> bool {
    if !redirects_are_safe_dev(&simple.redirects) {
        return false;
    }
    if simple
        .assigns
        .iter()
        .any(|(_, val)| word_has_dynamic_eval(val))
        || simple.words.iter().any(word_has_dynamic_eval)
    {
        return false;
    }
    let mut variables: Vec<Variable> = simple
        .assigns
        .iter()
        .map(|(name, value)| (name.clone(), word_static_text(value)))
        .collect();
    if simple.words.is_empty() {
        // An assignment with no command lasts for the rest of the line: `PATH=.; ls`.
        return !variables.is_empty() && variables.iter().all(is_harmless_variable);
    }

    // Peel only benign wrappers; reject shells/sudo/eval/xargs.
    let mut words: &[Word] = &simple.words;
    for _ in 0..8 {
        let Some(head_word) = words.first() else {
            return false;
        };
        let Some(head_text) = word_static_text(head_word) else {
            return false;
        };
        let (prog, is_system) = program_name(&head_text);
        let rest_words = &words[1..];
        let rest_literals: Vec<Option<String>> = rest_words.iter().map(arg_text).collect();
        if !is_system {
            // Only a build, test or lint tool may be the project's own copy; a wrapper may not.
            return PROJECT_TOOLS.contains(&prog)
                && variables_suit(prog, &variables)
                && is_allowlisted_program(prog, &rest_literals);
        }

        match prog {
            "command" => {
                if rest_literals
                    .first()
                    .and_then(|o| o.as_deref())
                    .is_some_and(|flag| flag == "-v" || flag == "-V")
                {
                    return true;
                }
                words = rest_words;
            }
            "env" => {
                let mut idx = 0;
                while let Some(arg) = rest_literals.get(idx) {
                    let Some(arg) = arg.as_deref() else {
                        return false;
                    };
                    if matches!(arg, "-u" | "--unset" | "-C" | "--chdir") {
                        idx += 2;
                    } else if matches!(arg, "-i" | "-" | "--ignore-environment")
                        || arg.starts_with("--unset=")
                        || arg.starts_with("--chdir=")
                    {
                        idx += 1;
                    } else if arg.starts_with('-') {
                        // `-S` splits a string into a command; `-P dir` looks for the program
                        // in `dir`.
                        return false;
                    } else if let Some((name, value)) = arg.split_once('=') {
                        variables.push((name.to_string(), Some(value.to_string())));
                        idx += 1;
                    } else {
                        break;
                    }
                }
                if idx >= rest_words.len() {
                    // `env` alone prints the environment.
                    return variables.iter().all(is_harmless_variable);
                }
                words = &rest_words[idx..];
            }
            "nice" | "time" | "nohup" => {
                let mut idx = 0;
                while let Some(Some(arg)) = rest_literals.get(idx) {
                    // `time -o FILE` writes its report to FILE.
                    if has_option(&[arg.as_str()], "o", &["output"]) {
                        return false;
                    }
                    if matches!(arg.as_str(), "-n" | "--adjustment" | "-f") {
                        idx += 2;
                    } else if arg.starts_with('-') {
                        idx += 1;
                    } else {
                        break;
                    }
                }
                words = &rest_words[idx.min(rest_words.len())..];
            }
            "timeout" | "gtimeout" => {
                let mut idx = 0;
                while let Some(Some(arg)) = rest_literals.get(idx) {
                    if matches!(arg.as_str(), "-s" | "--signal" | "-k" | "--kill-after") {
                        idx += 2;
                    } else if arg.starts_with('-') {
                        idx += 1;
                    } else {
                        break;
                    }
                }
                // Skip duration operand.
                idx = (idx + 1).min(rest_words.len());
                words = &rest_words[idx..];
            }
            _ => {
                return variables_suit(prog, &variables)
                    && is_allowlisted_program(prog, &rest_literals);
            }
        }
    }
    false
}

fn is_allowlisted_program(prog: &str, args: &[Option<String>]) -> bool {
    if matches!(prog, "test" | "[") {
        // bash 4.3 and later work out the subscript of `-v 'name[...]'` as arithmetic, and run
        // a `$(...)` found in it, quoted or not. So what `-v` or `-R` asks about has to be a
        // plain name we can see.
        return args.iter().enumerate().all(|(i, arg)| {
            let names_a_variable = matches!(arg.as_deref(), Some("-v" | "-R"));
            let name = args.get(i + 1).and_then(|next| next.as_deref());
            !names_a_variable || name.is_some_and(shell::is_name)
        });
    }
    if PURE_READ_TOOLS.contains(&prog) {
        return true;
    }
    if prog == "printf" {
        // In bash, `printf -v NAME` sets a shell variable, and `PATH` is one. What follows the
        // format is only printed.
        return args
            .first()
            .and_then(|format| format.as_deref())
            .is_some_and(|format| !format.starts_with("-v"));
    }
    // Every other program has options that matter, so each argument must be text we can see.
    let Some(lit_args) = args
        .iter()
        .map(Option::as_deref)
        .collect::<Option<Vec<&str>>>()
    else {
        return false;
    };
    let has_flag = |f: &str| lit_args.contains(&f);
    let first_operand = lit_args.iter().copied().find(|a| !a.starts_with('-'));

    match prog {
        "sort" => !has_option(&lit_args, "o", &["output", "compress-program"]),
        // A second operand is the file `uniq` writes.
        "uniq" => uniq_file_count(&lit_args) <= 1,
        // With `-H`, `-R` runs `tree` again in each folder with `-o 00Tree.html`.
        "tree" => !has_option(&lit_args, "oR", &[]),
        "file" => !has_option(&lit_args, "C", &["compile"]),
        "rg" => !has_option(&lit_args, "", &["pre", "hostname-bin"]),
        "fd" | "fdfind" => !has_option(&lit_args, "xX", &["exec", "exec-batch"]),
        "ag" => !has_option(&lit_args, "", &["pager"]),
        "less" => {
            const LOGS_AND_KEYS: &[&str] = &[
                "log-file",
                "LOG-FILE",
                "lesskey-file",
                "lesskey-src",
                "lesskey-content",
            ];
            !has_option(&lit_args, "oOk", LOGS_AND_KEYS)
                && !lit_args.iter().any(|a| a.starts_with('+'))
        }
        "bat" => {
            !has_option(&lit_args, "", &["pager", "generate-config-file"]) && !has_flag("cache")
        }
        "yq" => !has_option(&lit_args, "is", &["inplace", "in-place", "split-exp"]),
        "sed" => sed::only_prints(&lit_args),
        "find" => !lit_args.iter().any(|a| {
            matches!(
                *a,
                "-delete"
                    | "-exec"
                    | "-execdir"
                    | "-ok"
                    | "-okdir"
                    | "-fls"
                    | "-fprint"
                    | "-fprint0"
                    | "-fprintf"
            )
        }),
        "git" => is_safe_git_dev(&lit_args),
        "cargo" => match first_operand {
            Some("check" | "test" | "build" | "metadata" | "tree" | "version") => true,
            Some("clippy") => !has_flag("--fix"),
            Some("doc") => !has_flag("--open"),
            Some("fmt") => has_flag("--check"),
            None => has_flag("--version") || has_flag("-V"),
            _ => false,
        },
        "rustc" => has_flag("--version") || has_flag("-V"),
        "rustfmt" => has_flag("--check") || has_flag("--version") || has_flag("-V"),
        "npm" | "pnpm" | "yarn" | "bun" => {
            // Handed on to the script, these make a linter or formatter change files.
            if has_flag("--fix") || has_flag("--write") {
                return false;
            }
            let positional: Vec<&str> = lit_args
                .iter()
                .copied()
                .filter(|a| !a.starts_with('-'))
                .collect();
            match positional.as_slice() {
                ["test" | "check" | "typecheck" | "lint", ..] => true,
                ["run", script, ..] => {
                    matches!(*script, "test" | "check" | "typecheck" | "lint" | "build")
                }
                _ => false,
            }
        }
        "eslint" => {
            let changes_files = lit_args
                .iter()
                .any(|a| matches!(*a, "--fix" | "--init") || a.starts_with("--fix="));
            !changes_files && !has_option(&lit_args, "o", &["output-file"])
        }
        "ruff" => ruff_only_checks(&lit_args),
        // `--install-types` installs packages.
        "mypy" => !has_flag("--install-types"),
        "pytest" | "pyright" | "tsc" | "vitest" | "jest" | "ctest" => true,
        "prettier" => {
            (has_flag("--check") || has_flag("-c")) && !has_option(&lit_args, "w", &["write"])
        }
        "python" | "python3" => python_runs_a_checker(&lit_args),
        "go" => matches!(
            first_operand,
            Some("test" | "vet" | "build" | "version" | "list" | "doc")
        ),
        "make" => {
            let targets: Vec<&str> = lit_args
                .iter()
                .copied()
                .filter(|a| !a.starts_with('-') && !a.contains('='))
                .collect();
            !targets.is_empty()
                && targets
                    .iter()
                    .all(|t| matches!(*t, "test" | "check" | "lint"))
        }
        _ => false,
    }
}

/// `ruff` that only reports: `check` without a fix, `format` with `--check` or `--diff`.
fn ruff_only_checks(args: &[&str]) -> bool {
    let rewrites = args
        .iter()
        .any(|a| a.starts_with("--fix") || a.starts_with("--add-noqa"));
    if rewrites || has_option(args, "o", &["output-file"]) {
        return false;
    }
    match args.iter().copied().find(|a| !a.starts_with('-')) {
        Some("check" | "rule" | "linter" | "config" | "version") => true,
        Some("format") => args.contains(&"--check") || args.contains(&"--diff"),
        None => args.contains(&"--version") || args.contains(&"-V"),
        _ => false,
    }
}

/// `python -m pytest` and the like: after switches that do not change what runs, `-m` and a
/// checker module. `python x.py -m pytest` and `python -c '..' -m pytest` run something else
/// first, so where `-m` stands matters.
fn python_runs_a_checker(args: &[&str]) -> bool {
    let mut rest = args;
    while let [first, tail @ ..] = rest {
        if !matches!(
            *first,
            "-u" | "-B" | "-q" | "-O" | "-OO" | "-I" | "-s" | "-E" | "-b" | "-v"
        ) {
            break;
        }
        rest = tail;
    }
    match rest {
        ["--version" | "-V"] => true,
        ["-m", "pytest" | "unittest", ..] => true,
        ["-m", "mypy", tail @ ..] => !tail.contains(&"--install-types"),
        ["-m", "ruff", tail @ ..] => ruff_only_checks(tail),
        _ => false,
    }
}

/// Options of `git branch` that only choose what is listed and how.
const BRANCH_LIST_OPTIONS: &[&str] = &[
    "-l",
    "--list",
    "-a",
    "--all",
    "-r",
    "--remotes",
    "--show-current",
    "-v",
    "-vv",
    "--verbose",
    "--contains",
    "--no-contains",
    "--merged",
    "--no-merged",
    "--points-at",
    "--sort",
    "--format",
    "--color",
    "--no-color",
    "--column",
    "--no-column",
    "--abbrev",
    "--no-abbrev",
    "-i",
    "--ignore-case",
    "--omit-empty",
];

/// A `git -c` setting that cannot name a program of the project's: a colour, a switch, or the
/// pager turned off.
fn is_harmless_git_setting(setting: &str) -> bool {
    let (name, value) = match setting.split_once('=') {
        Some((name, value)) => (name.to_ascii_lowercase(), Some(value)),
        None => (setting.to_ascii_lowercase(), None),
    };
    if name == "core.pager" {
        return value == Some("cat");
    }
    if name.starts_with("pager.") {
        let value = value.map(str::to_ascii_lowercase);
        return matches!(value.as_deref(), Some("false" | "no" | "off" | "0"));
    }
    name.starts_with("color.") || name.starts_with("advice.") || name == "core.quotepath"
}

fn is_safe_git_dev(args: &[&str]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i];
        // `-c name=value`, `--config-env` and `--exec-path` choose programs git runs:
        // `core.fsmonitor`, `diff.external`, an alias that starts with `!`.
        if arg == "-c" {
            if !args.get(i + 1).is_some_and(|s| is_harmless_git_setting(s)) {
                return false;
            }
            i += 2;
            continue;
        }
        if has_option(&[arg], "", &["config-env", "exec-path"]) {
            return false;
        }
        if matches!(
            arg,
            "-C" | "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix" | "--attr-source"
        ) {
            i += 2;
        } else if arg.starts_with('-') {
            i += 1;
        } else {
            break;
        }
    }
    let Some(&sub) = args.get(i) else {
        return args.iter().any(|a| *a == "--version" || *a == "-v");
    };
    let rest = &args[(i + 1).min(args.len())..];
    // `--output=FILE` writes the diff or the log to FILE.
    if has_option(rest, "", &["output"]) {
        return false;
    }
    match sub {
        "status" | "diff" | "log" | "show" | "rev-parse" | "describe" | "ls-files" | "ls-tree"
        | "blame" | "shortlog" | "check-ignore" => true,
        // `-O` opens the files that match in a program.
        "grep" => !has_option(rest, "O", &["open-files-in-pager"]),
        // `expire`, `delete`, `drop` and `write` change the log. Any other word is a ref to show.
        "reflog" => !rest
            .iter()
            .any(|a| matches!(*a, "expire" | "delete" | "drop" | "write")),
        "branch" => {
            // Any other option sets, renames, copies or deletes a branch, or opens an editor.
            let only_lists = rest.iter().filter(|a| a.starts_with('-')).all(|a| {
                let name = a.split('=').next().unwrap_or(a);
                BRANCH_LIST_OPTIONS.contains(&name)
            });
            let list_mode = rest.iter().any(|a| {
                matches!(
                    *a,
                    "-l" | "--list"
                        | "-a"
                        | "--all"
                        | "-r"
                        | "--remotes"
                        | "--show-current"
                        | "--contains"
                        | "--merged"
                        | "--no-merged"
                )
            });
            let operands = rest.iter().filter(|a| !a.starts_with('-')).count();
            only_lists && (list_mode || operands == 0)
        }
        "tag" => {
            let operands = rest.iter().filter(|a| !a.starts_with('-')).count();
            rest.contains(&"-l") || rest.contains(&"--list") || operands == 0
        }
        "remote" => matches!(
            rest.iter().copied().find(|a| !a.starts_with('-')),
            None | Some("show" | "get-url")
        ),
        "stash" => matches!(
            rest.iter().copied().find(|a| !a.starts_with('-')),
            Some("list" | "show")
        ),
        "worktree" => matches!(
            rest.iter().copied().find(|a| !a.starts_with('-')),
            Some("list")
        ),
        "config" => rest
            .iter()
            .any(|a| matches!(*a, "--get" | "--get-all" | "--list" | "-l")),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
