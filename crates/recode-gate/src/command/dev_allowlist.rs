//! The dev allowlist: the command lines `--gate dev` (`gate.dev_allowlist`) runs without asking.

use crate::shell::{self, Node, Pipeline, Redirect, Seg, Simple, Word};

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

fn simple_is_safe_dev(simple: &Simple) -> bool {
    if !redirects_are_safe_dev(&simple.redirects) {
        return false;
    }
    if simple
        .assigns
        .iter()
        .any(|(_, val)| word_has_dynamic_eval(val))
    {
        return false;
    }
    if simple.words.iter().any(word_has_dynamic_eval) {
        return false;
    }
    if simple.words.is_empty() {
        return !simple.assigns.is_empty();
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
        let prog = head_text.rsplit('/').next().unwrap_or(&head_text);
        let rest_words = &words[1..];
        let rest_literals: Vec<Option<String>> = rest_words.iter().map(word_static_text).collect();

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
                if rest_literals.is_empty() {
                    return true;
                }
                if rest_literals.iter().any(|o| {
                    o.as_deref().is_some_and(|s| {
                        s == "-S" || s.starts_with("-S") || s.starts_with("--split-string")
                    })
                }) {
                    return false;
                }
                let mut idx = 0;
                while let Some(arg_opt) = rest_literals.get(idx) {
                    let Some(arg) = arg_opt.as_deref() else {
                        break;
                    };
                    if matches!(arg, "-u" | "--unset" | "-C" | "--chdir") {
                        idx += 2;
                    } else if arg.starts_with('-') || arg.contains('=') {
                        idx += 1;
                    } else {
                        break;
                    }
                }
                if idx >= rest_words.len() {
                    return true;
                }
                words = &rest_words[idx..];
            }
            "nice" | "time" | "nohup" => {
                let mut idx = 0;
                while let Some(Some(arg)) = rest_literals.get(idx) {
                    if matches!(arg.as_str(), "-n" | "--adjustment" | "-f" | "-o") {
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
            _ => return is_allowlisted_program(prog, &rest_literals),
        }
    }
    false
}

fn is_allowlisted_program(prog: &str, args: &[Option<String>]) -> bool {
    const PURE_READ_TOOLS: &[&str] = &[
        "ls", "ll", "la", "cat", "head", "tail", "wc", "sort", "uniq", "cut", "tr", "grep",
        "egrep", "fgrep", "rg", "fd", "fdfind", "ag", "tree", "file", "stat", "readlink",
        "realpath", "basename", "dirname", "which", "type", "pwd", "printenv", "id", "whoami",
        "uname", "date", "echo", "printf", "true", "false", "test", "[", "diff", "cmp", "comm",
        "jq", "yq", "bat", "less",
    ];
    if PURE_READ_TOOLS.contains(&prog) {
        return true;
    }

    let lit_args: Vec<&str> = args.iter().filter_map(|a| a.as_deref()).collect();
    let has_flag = |f: &str| lit_args.contains(&f);

    match prog {
        "sed" => !lit_args
            .iter()
            .any(|a| *a == "-i" || a.starts_with("-i") || a.starts_with("--in-place")),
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
        "cargo" => match lit_args.iter().copied().find(|a| !a.starts_with('-')) {
            Some(
                "check" | "test" | "clippy" | "build" | "doc" | "metadata" | "tree" | "version",
            ) => true,
            Some("fmt") => has_flag("--check"),
            None => has_flag("--version") || has_flag("-V"),
            _ => false,
        },
        "rustc" => has_flag("--version") || has_flag("-V"),
        "rustfmt" => has_flag("--check") || has_flag("--version") || has_flag("-V"),
        "npm" | "pnpm" | "yarn" | "bun" => {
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
        "pytest" | "ruff" | "mypy" | "pyright" | "eslint" | "tsc" | "vitest" | "jest" | "ctest" => {
            true
        }
        "prettier" => has_flag("--check") || has_flag("-c"),
        "python" | "python3" => {
            if has_flag("--version") || has_flag("-V") {
                return true;
            }
            lit_args
                .windows(2)
                .any(|w| w[0] == "-m" && matches!(w[1], "pytest" | "unittest" | "ruff" | "mypy"))
        }
        "go" => matches!(
            lit_args.iter().copied().find(|a| !a.starts_with('-')),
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

fn is_safe_git_dev(args: &[&str]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i];
        if matches!(
            arg,
            "-C" | "-c"
                | "--git-dir"
                | "--work-tree"
                | "--namespace"
                | "--super-prefix"
                | "--config-env"
                | "--attr-source"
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
    match sub {
        "status" | "diff" | "log" | "show" | "rev-parse" | "describe" | "ls-files" | "ls-tree"
        | "blame" | "shortlog" | "grep" | "check-ignore" => true,
        "reflog" => !rest.iter().any(|a| matches!(*a, "expire" | "delete")),
        "branch" => {
            let mutating = rest.iter().any(|a| {
                matches!(
                    *a,
                    "-d" | "-D"
                        | "-m"
                        | "-M"
                        | "-c"
                        | "-C"
                        | "-f"
                        | "--delete"
                        | "--move"
                        | "--copy"
                        | "--force"
                )
            });
            if mutating {
                return false;
            }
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
            list_mode || operands == 0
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
