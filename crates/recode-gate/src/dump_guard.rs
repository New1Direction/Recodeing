//! Built-in AST check for unbounded giant shell dumps that would flood agent context
//! (`block_giant_dumps` / `--block-giant-dumps`). Reads only command syntax and file metadata.

use crate::shell::{self, Node, Pipeline, Redirect, Simple, Word};
use std::path::Path;

const MAX_CAT_FILE_BYTES: u64 = 64 * 1024;

/// A detected unbounded shell dump.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DumpFinding {
    /// Short human-readable summary of the command segment.
    pub command: String,
    /// Why it was classified as a giant dump.
    pub reason: String,
    /// Actionable bounded alternative.
    pub hint: String,
}

fn word_text(word: &Word) -> String {
    let mut out = String::new();
    for seg in &word.segs {
        match seg {
            crate::shell::Seg::Lit { text, .. } => out.push_str(text),
            crate::shell::Seg::Var(name) => {
                out.push('$');
                out.push_str(name);
            }
            crate::shell::Seg::Tilde => out.push('~'),
            crate::shell::Seg::Subst(inner) => {
                out.push_str("$(");
                out.push_str(inner);
                out.push(')');
            }
            crate::shell::Seg::Opaque(raw) => out.push_str(raw),
        }
    }
    out
}

fn redirects_stdout_to_file(redirects: &[Redirect]) -> bool {
    redirects.iter().any(|r| {
        r.op.writes()
            && r.fd.is_none_or(|fd| fd == 1)
            && r.target.literal().is_some_and(|t| t != "-")
    })
}

fn base_name(cmd: &str) -> &str {
    Path::new(cmd)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(cmd)
}

fn is_bounding_sink(cmd: &str) -> bool {
    matches!(
        base_name(cmd),
        "head"
            | "tail"
            | "wc"
            | "grep"
            | "rg"
            | "ag"
            | "ack"
            | "awk"
            | "gawk"
            | "mawk"
            | "sed"
            | "cut"
            | "jq"
            | "yq"
            | "less"
            | "more"
            | "sort"
            | "uniq"
            | "tr"
    )
}

fn unwrap_prefix(words: &[String]) -> Option<(&str, &[String])> {
    let mut i = 0;
    while i < words.len() {
        let w = words[i].as_str();
        if w.contains('=')
            && !w.starts_with('-')
            && w.split_once('=').is_some_and(|(k, _)| !k.is_empty())
        {
            i += 1;
            continue;
        }
        let name = base_name(w);
        match name {
            "env" => {
                // Scan past env flags / NAME=val assignments. If a command remains, unwrap it;
                // otherwise bare `env` IS the command being evaluated.
                let mut j = i + 1;
                while j < words.len() {
                    let arg = words[j].as_str();
                    if arg == "-u" || arg == "--unset" || arg == "-C" || arg == "--chdir" {
                        j += 2;
                    } else if arg.starts_with('-')
                        || arg.split_once('=').is_some_and(|(k, _)| !k.is_empty())
                    {
                        j += 1;
                    } else {
                        break;
                    }
                }
                if j < words.len() {
                    i = j;
                    continue;
                }
                return Some((name, &words[i + 1..]));
            }
            "sudo" | "nohup" | "time" | "command" => {
                let mut j = i + 1;
                while j < words.len() && words[j].starts_with('-') {
                    j += 1;
                }
                if j < words.len() {
                    i = j;
                    continue;
                }
                return None;
            }
            "nice" | "timeout" => {
                let mut j = i + 1;
                while j < words.len() && words[j].starts_with('-') {
                    j += 1;
                }
                // `timeout` takes a duration word before the wrapped command.
                if name == "timeout" && j < words.len() {
                    j += 1;
                }
                if j < words.len() {
                    i = j;
                    continue;
                }
                return None;
            }
            _ => return Some((name, &words[i + 1..])),
        }
    }
    None
}

fn is_noisy_file_name(path: &str) -> bool {
    let file = base_name(path);
    matches!(
        file,
        "Cargo.lock"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "bun.lock"
            | "bun.lockb"
            | "poetry.lock"
            | "Pipfile.lock"
            | "composer.lock"
    ) || file.ends_with(".min.js")
        || file.ends_with(".min.css")
        || file.ends_with(".map")
}

fn exceeds_cat_limit(path: &str, cwd: &Path) -> bool {
    let target = Path::new(path);
    let full = if target.is_absolute() {
        target.to_path_buf()
    } else {
        cwd.join(target)
    };
    std::fs::metadata(full).is_ok_and(|md| md.is_file() && md.len() > MAX_CAT_FILE_BYTES)
}

fn git_subcommand_and_args(args: &[String]) -> Option<(&str, &[String])> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(a, "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace") {
            i += 2;
        } else if a.starts_with('-') {
            i += 1;
        } else {
            return Some((a, &args[i + 1..]));
        }
    }
    None
}

fn inspect_simple(simple: &Simple, cwd: &Path) -> Option<DumpFinding> {
    if redirects_stdout_to_file(&simple.redirects) {
        return None;
    }

    for word in &simple.words {
        for inner in word.substs() {
            if let Some(found) = inspect_for_giant_dump(inner, cwd) {
                return Some(found);
            }
        }
    }

    let words: Vec<String> = simple.words.iter().map(word_text).collect();
    let (cmd, args) = unwrap_prefix(&words)?;

    match cmd {
        "env" | "printenv" => {
            let positional = args.iter().filter(|a| !a.starts_with('-')).count();
            if positional == 0 {
                return Some(DumpFinding {
                    command: words.join(" "),
                    reason: "unbounded `env`/`printenv` dumps every environment variable"
                        .to_string(),
                    hint: "query one variable (e.g. `printenv PATH`)".to_string(),
                });
            }
        }
        "find" if !args.iter().any(|a| a == "-maxdepth") => {
            return Some(DumpFinding {
                command: words.join(" "),
                reason: "unbounded `find` without `-maxdepth` can flood context".to_string(),
                hint: "pass `-maxdepth N`, pipe to `head`, or use `find_files`".to_string(),
            });
        }
        "tree" if !args.iter().any(|a| a == "-L" || a.starts_with("-L")) => {
            return Some(DumpFinding {
                command: words.join(" "),
                reason: "unbounded `tree` without `-L` dumps entire directory trees".to_string(),
                hint: "pass `-L 2` or use `list_files`".to_string(),
            });
        }
        "ls" => {
            let recursive = args.iter().any(|a| {
                a == "--recursive"
                    || (a.starts_with('-') && !a.starts_with("--") && a.contains('R'))
            });
            if recursive {
                return Some(DumpFinding {
                    command: words.join(" "),
                    reason: "`ls -R` recursively dumps directory trees".to_string(),
                    hint: "list one directory or use `find_files`".to_string(),
                });
            }
        }
        "git" => {
            if let Some(("log", log_args)) = git_subcommand_and_args(args) {
                let wants_patch_or_stat = log_args.iter().any(|a| {
                    matches!(
                        a.as_str(),
                        "-p" | "--patch" | "--stat" | "--numstat" | "--shortstat"
                    )
                });
                let has_limit = log_args.iter().any(|a| {
                    a == "-n"
                        || a.starts_with("-n")
                        || a == "--max-count"
                        || a.starts_with("--max-count=")
                        || a.contains("..")
                        || (a.starts_with('-')
                            && a.len() > 1
                            && a[1..].bytes().all(|b| b.is_ascii_digit()))
                });
                if wants_patch_or_stat && !has_limit {
                    return Some(DumpFinding {
                        command: words.join(" "),
                        reason: "unbounded `git log -p`/`--stat` can dump entire repo history"
                            .to_string(),
                        hint: "pass `-n 5` or a commit range (`A..B`)".to_string(),
                    });
                }
            }
        }
        "cat" | "nl" | "xxd" | "hexdump" | "od" | "strings" => {
            for arg in args {
                if arg == "-" || arg.starts_with('-') {
                    continue;
                }
                if is_noisy_file_name(arg) || exceeds_cat_limit(arg, cwd) {
                    return Some(DumpFinding {
                        command: words.join(" "),
                        reason: format!("dumping `{arg}` can flood context with >64 KiB or lockfile noise"),
                        hint: "use `read_file` with `offset`/`limit`, `search_code`, or pipe to `head`/`tail`".to_string(),
                    });
                }
            }
        }
        "base64" => {
            let decode = args
                .iter()
                .any(|a| a == "-d" || a == "-D" || a == "--decode");
            if !decode {
                return Some(DumpFinding {
                    command: words.join(" "),
                    reason: "unbounded `base64` encode dumps large blobs to stdout".to_string(),
                    hint: "redirect to a file or pipe to `head`".to_string(),
                });
            }
        }
        _ => {}
    }

    None
}

fn node_is_bounded_sink(node: &Node) -> bool {
    match node {
        Node::Simple(s) => {
            if redirects_stdout_to_file(&s.redirects) {
                return true;
            }
            let words: Vec<String> = s.words.iter().map(word_text).collect();
            unwrap_prefix(&words).is_some_and(|(cmd, _)| is_bounding_sink(cmd))
        }
        Node::Group { redirects, .. } => redirects_stdout_to_file(redirects),
    }
}

fn inspect_pipeline(pipeline: &Pipeline, cwd: &Path) -> Option<DumpFinding> {
    if pipeline.stages.last().is_some_and(node_is_bounded_sink) {
        return None;
    }
    for stage in &pipeline.stages {
        if let Some(found) = inspect_node(stage, cwd) {
            return Some(found);
        }
    }
    None
}

fn inspect_node(node: &Node, cwd: &Path) -> Option<DumpFinding> {
    match node {
        Node::Simple(simple) => inspect_simple(simple, cwd),
        Node::Group { body, redirects } => {
            if redirects_stdout_to_file(redirects) {
                return None;
            }
            for pipeline in body {
                if let Some(found) = inspect_pipeline(pipeline, cwd) {
                    return Some(found);
                }
            }
            None
        }
    }
}

/// Inspect `command` (parsed by `shell::parse`) for unbounded context-flooding dumps.
pub fn inspect_for_giant_dump(command: &str, cwd: &Path) -> Option<DumpFinding> {
    let script = shell::parse(command);
    for pipeline in &script.pipelines {
        if let Some(found) = inspect_pipeline(pipeline, cwd) {
            return Some(found);
        }
    }
    None
}
