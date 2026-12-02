//! The command guard: what would this command line do?
//!
//! [`inspect`] reads a shell command line with [`crate::shell`] and puts it in one of four
//! classes. It never runs anything.
//!
//! | Class | Meaning | Examples |
//! | --- | --- | --- |
//! | `catastrophic` | Damage that cannot be undone and reaches past the project | `rm -rf /`, `rm -rf ~`, removing a project root, `mkfs`, `dd of=/dev/sda`, a fork bomb, `chmod -R` on `/` |
//! | `destructive` | Loses work or data, in a bounded place | `rm -r dir`, `git reset --hard`, `git clean -f`, `DROP TABLE`, `docker system prune` |
//! | `outward` | Acts outside this machine, where it cannot be taken back | `git push`, `npm publish`, `gh pr merge`, `terraform apply`, `curl .. \| sh` |
//! | `unknown` | Nothing above was recognised | everything else |
//!
//! There is no "safe" class. `unknown` means only that this guard has no opinion; the mode and
//! the rules decide. The guard is a floor against accidents, not a sandbox: a program can do
//! anything once it runs, and a determined author can hide a command from any reader. Confinement
//! is the booth's job.
//!
//! How a line is read: quoting is removed the way the shell removes it; every command in a list,
//! pipeline, group, loop or branch is looked at; wrappers such as `sudo`, `env`, `nohup`, `time`,
//! `nice`, `timeout` and `xargs` are peeled off; `sh -c '..'`, `eval`, `trap '..'`, `$( .. )`,
//! backticks and here-documents fed to a shell are followed, up to [`MAX_DEPTH`] levels. Text
//! that `echo`, `printf` or `cat <<EOF` hands to a shell is read as the shell will get it, with
//! `\n` and `%s` worked out, whether it arrives down a pipe (also through `cat` or `tee`) or as
//! `"$( .. )"` given to `sh -c`, `eval`, `source` or `bash <( .. )`. `$HOME`, `~`, `$PWD`, plain
//! `NAME=value` assignments and `cd` on the same line are tracked so that `D=/; rm -rf $D` and
//! `cd ~ && rm -rf .` are seen for what they are. A word that is only an unquoted `$NAME` is
//! split on blanks, and brace lists are expanded before a command is named, so both
//! `c='rm -rf /'; $c` and `{rm,-rf,/}` are `rm -rf /`.
//!
//! Limits: variables set elsewhere, aliases, functions, and the contents of scripts are
//! invisible. A word built from something unknown is treated as unknown, never as harmless: an
//! `rm -r` of an unknown path is `destructive`, not `catastrophic`, because the guard cannot show
//! it reaches the home directory or a root. The tables of publish and deploy commands list
//! common tools and are not complete. At most [`MAX_FINDINGS`] findings are kept for one line;
//! the most severe is always among them, and a line that had more is marked uncertain.

use crate::paths::{is_within, lexical_absolute, same_path};
use crate::shell::{self, Node, Pipeline, Redirect, Seg, Simple, Word};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// How many levels of nested command lines (`sh -c`, `eval`, substitutions) are followed.
pub const MAX_DEPTH: usize = 3;

/// How many findings are kept for one command line. A line with more is marked uncertain. A
/// finding more severe than every one already kept is kept regardless.
pub const MAX_FINDINGS: usize = 128;

/// The guard's verdict on a command line. Ordered from least to most severe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandClass {
    /// Not recognised. This is not a claim that the command is harmless.
    Unknown,
    /// Acts outside this machine: pushes, publishes, deploys, or runs code from the network.
    Outward,
    /// Loses work or data in a bounded place.
    Destructive,
    /// Damage that cannot be undone and reaches past the project.
    Catastrophic,
}

impl CommandClass {
    /// The stable snake_case name.
    pub fn as_str(self) -> &'static str {
        match self {
            CommandClass::Unknown => "unknown",
            CommandClass::Outward => "outward",
            CommandClass::Destructive => "destructive",
            CommandClass::Catastrophic => "catastrophic",
        }
    }
}

/// One thing the guard noticed in a command line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// How serious this one finding is.
    pub class: CommandClass,
    /// A short stable label: `filesystem`, `disk`, `permissions`, `git`, `database`, `infra`,
    /// `system`, `forkbomb`, `pipe_to_shell`, `publish`, `deploy`, `remote`.
    pub category: String,
    /// Why, in plain words, finishing the sentence "this command ...".
    pub reason: String,
    /// The part of the line the finding is about, with quoting removed.
    pub command: String,
}

/// Everything the guard learned about one command line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReport {
    /// The most severe class among the findings, or `unknown` when there are none.
    pub class: CommandClass,
    /// Everything that was noticed, in the order it appears on the line.
    pub findings: Vec<Finding>,
    /// Files the line visibly writes or deletes: redirect targets, the operands of a few
    /// well-known file commands (`rm`, `cp`, `mv`, `tee`, `touch`, `mkdir`, `dd of=`, ...) and
    /// where `curl -o` and `wget -O` put a download. An operand with a pattern in it
    /// (`~/.ssh/*`) is reported as the directory the pattern is in. Absolute, not yet resolved
    /// through symlinks, each path once. Best effort: what a program writes once it runs cannot
    /// be known from its command line.
    pub writes: Vec<PathBuf>,
    /// Part of the line could not be read exactly: an unknown variable, a command name built at
    /// run time, or nesting deeper than [`MAX_DEPTH`].
    pub uncertain: bool,
}

/// What the guard needs to know about the machine. The two callbacks are the only way it reaches
/// the disk, so tests can run it against a made-up filesystem.
pub struct CommandContext<'a> {
    /// The directory the command will run in. `None` when unknown; relative paths then count as
    /// unknown.
    pub cwd: Option<&'a Path>,
    /// The person's home directory: what `~` and `$HOME` stand for.
    pub home: &'a Path,
    /// Project roots, in every form they are known by (as given and resolved).
    pub roots: &'a [PathBuf],
    /// Temporary directories, in every form they are known by.
    pub temp_dirs: &'a [PathBuf],
    /// Compare names without regard to letter case.
    pub case_insensitive: bool,
    /// Whether a path exists. Used only to tell overwriting a file from creating one.
    pub exists: &'a (dyn Fn(&Path) -> bool + Sync),
    /// The path with symlinks followed. Used so that `/tmp/x` and `/private/tmp/x` are one place.
    pub resolve: &'a (dyn Fn(&Path) -> PathBuf + Sync),
    /// Whether a path is a guarded file.
    pub guarded: &'a (dyn Fn(&Path) -> bool + Sync),
}

/// Read `command` and report what it would do. Pure apart from the callbacks in `cx`.
pub fn inspect(command: &str, cx: &CommandContext<'_>) -> CommandReport {
    let mut inspector = Inspector {
        cx,
        findings: Vec::new(),
        seen_findings: HashSet::new(),
        writes: Vec::new(),
        seen_writes: HashSet::new(),
        uncertain: false,
    };
    let mut env = Env {
        vars: HashMap::new(),
        cwd: cx.cwd.map(Path::to_path_buf),
    };
    inspector.script(command, &mut env, 0);
    let class = inspector
        .findings
        .iter()
        .map(|finding| finding.class)
        .max()
        .unwrap_or(CommandClass::Unknown);
    CommandReport {
        class,
        findings: inspector.findings,
        writes: inspector.writes,
        uncertain: inspector.uncertain,
    }
}

/// Whether `report` contains a non-dry-run `git push` outward finding.
pub fn report_contains_git_push(report: &CommandReport) -> bool {
    report.findings.iter().any(|finding| {
        finding.class == CommandClass::Outward
            && finding.category == "git"
            && (finding.reason.contains("pushes to a remote repository")
                || finding
                    .reason
                    .contains("sends commits to a remote repository"))
    })
}

/// Whether a shell command invokes `git push` (directly, via wrappers such as `env`/`sudo`,
/// or inside subshells / command strings), excluding `--dry-run` / `-n`.
pub fn contains_git_push(command: &str) -> bool {
    let no = |_: &Path| false;
    let id = |path: &Path| path.to_path_buf();
    let cx = CommandContext {
        cwd: None,
        home: Path::new("/"),
        roots: &[],
        temp_dirs: &[],
        case_insensitive: false,
        exists: &no,
        resolve: &id,
        guarded: &no,
    };
    report_contains_git_push(&inspect(command, &cx))
}

/// Extract candidate file/path operands and input-redirect targets from `command` so Stage 2
/// can deny secret reads performed via shell commands when `gate.deny_secret_reads` is set.
pub fn command_operand_paths(command: &str, home: &Path) -> Vec<String> {
    let script = shell::parse(command);
    let mut out = Vec::new();
    collect_operand_paths(&script.pipelines, home, &mut out, 0);
    out
}

fn collect_operand_paths(pipelines: &[Pipeline], home: &Path, out: &mut Vec<String>, depth: usize) {
    if depth > 16 {
        return;
    }
    let push_word = |word: &Word, out: &mut Vec<String>| {
        for sub in word.substs() {
            let sub_script = shell::parse(sub);
            collect_operand_paths(&sub_script.pipelines, home, out, depth + 1);
        }
        let mut text = String::new();
        for seg in &word.segs {
            match seg {
                Seg::Lit { text: lit, .. } => text.push_str(lit),
                Seg::Tilde => text.push_str(&home.to_string_lossy()),
                Seg::Var(name) if name == "HOME" => text.push_str(&home.to_string_lossy()),
                Seg::Var(_) | Seg::Subst(_) | Seg::Opaque(_) => return,
            }
        }
        if text.is_empty() {
            return;
        }
        if let Some((_, rhs)) = text.split_once('=')
            && !rhs.is_empty()
        {
            out.push(rhs.to_string());
        }
        if !text.starts_with('-') {
            out.push(text);
        }
    };

    for pipeline in pipelines {
        for node in &pipeline.stages {
            match node {
                Node::Simple(simple) => {
                    for redirect in &simple.redirects {
                        if let Some(doc) = &redirect.heredoc {
                            for sub in shell::substitutions_in(&doc.body) {
                                let sub_script = shell::parse(&sub);
                                collect_operand_paths(&sub_script.pipelines, home, out, depth + 1);
                            }
                        } else {
                            push_word(&redirect.target, out);
                        }
                    }
                    for word in &simple.words {
                        push_word(word, out);
                    }
                }
                Node::Group { body, redirects } => {
                    for redirect in redirects {
                        push_word(&redirect.target, out);
                    }
                    collect_operand_paths(body, home, out, depth + 1);
                }
            }
        }
    }
}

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

// ---------------------------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------------------------

/// Directories whose loss breaks the machine.
const SYSTEM_DIRS: &[&str] = &[
    "/bin",
    "/sbin",
    "/usr",
    "/usr/bin",
    "/usr/sbin",
    "/usr/lib",
    "/usr/local",
    "/usr/share",
    "/etc",
    "/var",
    "/lib",
    "/lib64",
    "/boot",
    "/dev",
    "/proc",
    "/sys",
    "/opt",
    "/root",
    "/home",
    "/Users",
    "/System",
    "/Library",
    "/Applications",
    "/private",
    "/private/etc",
    "/private/var",
];

/// How the rest of a disk's device name looks after its prefix.
enum DiskShape {
    Letters,
    Numbered,
    Any,
}

/// Names under `/dev` that are whole disks or partitions. A positive list, so that writing to a
/// serial port or `/dev/null` is never mistaken for wiping a disk.
const DISK_NAMES: &[(&str, DiskShape)] = &[
    ("sd", DiskShape::Letters),
    ("hd", DiskShape::Letters),
    ("vd", DiskShape::Letters),
    ("xvd", DiskShape::Letters),
    ("nvme", DiskShape::Numbered),
    ("mmcblk", DiskShape::Numbered),
    ("disk", DiskShape::Numbered),
    ("rdisk", DiskShape::Numbered),
    ("dm-", DiskShape::Numbered),
    ("md", DiskShape::Numbered),
    ("loop", DiskShape::Numbered),
    ("sr", DiskShape::Numbered),
    ("zd", DiskShape::Numbered),
    ("nbd", DiskShape::Numbered),
    ("mapper/", DiskShape::Any),
];

/// System directories that people do, now and then, change the owner of on purpose. Recursive
/// `chown` or `chmod` there is not treated as catastrophic.
const OWNABLE_SYSTEM_DIRS: &[&str] = &[
    "/usr/local",
    "/usr/share",
    "/opt",
    "/home",
    "/Users",
    "/root",
    "/Applications",
];

const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "ash", "fish"];

/// Programs that run whatever arrives on standard input when given no script to run.
const INTERPRETERS: &[&str] = &["python", "python3", "perl", "ruby", "node", "php", "lua"];

/// Programs that fetch from the network.
const FETCHERS: &[&str] = &[
    "curl",
    "wget",
    "fetch",
    "http",
    "https",
    "xh",
    "aria2c",
    "nc",
    "ncat",
    "netcat",
    "socat",
    "telnet",
    "ftp",
    "lwp-request",
];

const DB_CLIENTS: &[&str] = &[
    "psql",
    "mysql",
    "mariadb",
    "sqlite3",
    "sqlcmd",
    "sqlplus",
    "clickhouse-client",
    "clickhouse",
    "duckdb",
    "cockroach",
    "mongosh",
    "mongo",
    "cqlsh",
    "bq",
    "snowsql",
    "pgcli",
    "mycli",
    "litecli",
    "usql",
];

/// Options that take a separate value in many command-line tools. When one appears before a
/// subcommand, its value is skipped so that `pnpm --filter web publish` is still read as
/// `pnpm publish`.
const VALUE_FLAGS: &[&str] = &[
    "-n",
    "--namespace",
    "--context",
    "--kubeconfig",
    "--kube-context",
    "--project",
    "--profile",
    "--region",
    "--filter",
    "-F",
    "-C",
    "--dir",
    "--prefix",
    "--cwd",
    "--config",
    "--token",
    "--scope",
    "--app",
    "-a",
    "--env",
    "--account",
    "--configuration",
    "--endpoint-url",
    "--output",
    "-w",
    "--workspace",
    "-R",
    "--repo",
    "-H",
    "--host",
    "--log-level",
    "--manifest-path",
    "-p",
    "--package",
    "-i",
    "--inventory",
];

/// One row of a subcommand table: when the non-option arguments of one of `programs` begin with
/// one of `paths`, the command gets `class`.
struct Row {
    programs: &'static [&'static str],
    paths: &'static [&'static [&'static str]],
    class: CommandClass,
    category: &'static str,
    reason: &'static str,
}

const PUBLISH: &str = "it publishes to a package registry, where others can install it";
const DEPLOY: &str = "it deploys to or changes a live service";
const REMOVE_INFRA: &str = "it deletes live infrastructure or the data in it";

const ROWS: &[Row] = &[
    Row {
        programs: &["npm"],
        paths: &[
            &["publish"],
            &["unpublish"],
            &["deprecate"],
            &["dist-tag", "add"],
            &["dist-tag", "rm"],
            &["owner", "add"],
            &["owner", "rm"],
        ],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["pnpm", "bun", "deno", "jsr", "vsce", "ovsx", "wasm-pack"],
        paths: &[&["publish"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["yarn"],
        paths: &[&["publish"], &["npm", "publish"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["cargo"],
        paths: &[&["publish"], &["yank"], &["owner"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["twine"],
        paths: &[&["upload"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["poetry", "uv", "flit", "hatch", "pdm"],
        paths: &[&["publish"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["maturin"],
        paths: &[&["publish"], &["upload"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["gem"],
        paths: &[&["push"], &["yank"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["pod"],
        paths: &[&["trunk", "push"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["docker", "podman", "nerdctl"],
        paths: &[
            &["push"],
            &["image", "push"],
            &["manifest", "push"],
            &["compose", "push"],
            &["stack", "deploy"],
            &["service", "update"],
        ],
        class: CommandClass::Outward,
        category: "publish",
        reason: "it pushes an image to a registry or changes a running service",
    },
    Row {
        programs: &["docker", "podman", "nerdctl"],
        paths: &[
            &["system", "prune"],
            &["volume", "prune"],
            &["volume", "rm"],
        ],
        class: CommandClass::Destructive,
        category: "infra",
        reason: "it deletes containers, images or volumes that cannot be brought back",
    },
    Row {
        programs: &["dotnet"],
        paths: &[&["nuget", "push"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["nuget"],
        paths: &[&["push"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["lein"],
        paths: &[&["deploy"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["mix"],
        paths: &[&["hex.publish"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["dart", "flutter"],
        paths: &[&["pub", "publish"]],
        class: CommandClass::Outward,
        category: "publish",
        reason: PUBLISH,
    },
    Row {
        programs: &["helm"],
        paths: &[&["push"], &["install"], &["upgrade"], &["rollback"]],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["helm"],
        paths: &[&["uninstall"], &["delete"]],
        class: CommandClass::Destructive,
        category: "infra",
        reason: REMOVE_INFRA,
    },
    Row {
        programs: &["kubectl", "oc"],
        paths: &[
            &["apply"],
            &["create"],
            &["replace"],
            &["patch"],
            &["scale"],
            &["rollout"],
            &["set"],
            &["edit"],
            &["drain"],
            &["cordon"],
            &["uncordon"],
            &["annotate"],
            &["label"],
            &["expose"],
            &["run"],
            &["autoscale"],
            &["taint"],
        ],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["kubectl", "oc"],
        paths: &[&["delete"]],
        class: CommandClass::Destructive,
        category: "infra",
        reason: REMOVE_INFRA,
    },
    Row {
        programs: &["terraform", "tofu", "terragrunt"],
        paths: &[&["destroy"]],
        class: CommandClass::Destructive,
        category: "infra",
        reason: REMOVE_INFRA,
    },
    Row {
        programs: &["pulumi"],
        paths: &[&["up"]],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["pulumi", "cdk"],
        paths: &[&["destroy"]],
        class: CommandClass::Destructive,
        category: "infra",
        reason: REMOVE_INFRA,
    },
    Row {
        programs: &["serverless", "sls"],
        paths: &[&["remove"]],
        class: CommandClass::Destructive,
        category: "infra",
        reason: REMOVE_INFRA,
    },
    Row {
        programs: &["sam"],
        paths: &[&["delete"]],
        class: CommandClass::Destructive,
        category: "infra",
        reason: REMOVE_INFRA,
    },
    Row {
        programs: &[
            "netlify",
            "firebase",
            "serverless",
            "sls",
            "cdk",
            "sam",
            "skaffold",
            "railway",
        ],
        paths: &[&["deploy"]],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["fly", "flyctl"],
        paths: &[&["deploy"], &["launch"], &["scale"], &["secrets", "set"]],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["wrangler"],
        paths: &[
            &["deploy"],
            &["publish"],
            &["pages", "deploy"],
            &["pages", "publish"],
            &["secret", "put"],
        ],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["railway"],
        paths: &[&["up"]],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["skaffold"],
        paths: &[&["run"]],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["supabase"],
        paths: &[&["db", "push"], &["functions", "deploy"]],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["amplify"],
        paths: &[&["publish"], &["push"]],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["eas"],
        paths: &[&["submit"], &["update"]],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["shopify"],
        paths: &[
            &["app", "deploy"],
            &["theme", "push"],
            &["theme", "publish"],
        ],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["argocd"],
        paths: &[&["app", "sync"]],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["heroku"],
        paths: &[
            &["container:release"],
            &["container:push"],
            &["releases:rollback"],
            &["ps:scale"],
            &["config:set"],
            &["config:unset"],
        ],
        class: CommandClass::Outward,
        category: "deploy",
        reason: DEPLOY,
    },
    Row {
        programs: &["heroku"],
        paths: &[&["apps:destroy"], &["pg:reset"]],
        class: CommandClass::Destructive,
        category: "infra",
        reason: REMOVE_INFRA,
    },
    Row {
        programs: &["glab"],
        paths: &[
            &["mr", "create"],
            &["mr", "merge"],
            &["mr", "close"],
            &["mr", "approve"],
            &["mr", "note"],
            &["issue", "create"],
            &["issue", "close"],
            &["issue", "note"],
            &["release", "create"],
        ],
        class: CommandClass::Outward,
        category: "remote",
        reason: "it changes a merge request, issue or release on GitLab",
    },
    Row {
        programs: &["hg"],
        paths: &[&["push"]],
        class: CommandClass::Outward,
        category: "remote",
        reason: "it sends commits to a remote repository",
    },
    Row {
        programs: &["jj"],
        paths: &[&["git", "push"]],
        class: CommandClass::Outward,
        category: "remote",
        reason: "it sends commits to a remote repository",
    },
    Row {
        programs: &["dropdb"],
        paths: &[&[]],
        class: CommandClass::Destructive,
        category: "database",
        reason: "it deletes a database",
    },
    Row {
        programs: &["rails", "rake"],
        paths: &[&["db:drop"], &["db:reset"], &["db:drop:all"]],
        class: CommandClass::Destructive,
        category: "database",
        reason: "it deletes a database",
    },
    Row {
        programs: &["prisma"],
        paths: &[&["migrate", "reset"]],
        class: CommandClass::Destructive,
        category: "database",
        reason: "it deletes every table and rebuilds the database",
    },
    Row {
        programs: &["shutdown", "reboot", "halt", "poweroff"],
        paths: &[&[]],
        class: CommandClass::Destructive,
        category: "system",
        reason: "it shuts down or restarts the machine",
    },
];

/// `gh <group> <verb>` pairs that change something on GitHub.
const GH_WRITES: &[(&str, &[&str])] = &[
    (
        "pr",
        &[
            "create", "merge", "close", "reopen", "comment", "review", "edit", "ready",
        ],
    ),
    (
        "issue",
        &[
            "create", "close", "reopen", "comment", "edit", "delete", "transfer", "lock", "unlock",
        ],
    ),
    ("release", &["create", "delete", "edit", "upload"]),
    (
        "repo",
        &["create", "delete", "fork", "rename", "archive", "edit"],
    ),
    ("gist", &["create", "edit", "delete"]),
    ("workflow", &["run", "enable", "disable"]),
    ("run", &["rerun", "cancel", "delete"]),
    ("secret", &["set", "delete", "remove"]),
    ("variable", &["set", "delete"]),
    ("label", &["create", "edit", "delete"]),
];

/// Prefixes of AWS operations that change something.
const AWS_WRITES: &[&str] = &[
    "create",
    "update",
    "delete",
    "put",
    "deploy",
    "terminate",
    "run-",
    "start-",
    "stop-",
    "publish",
    "invoke",
    "send-",
    "modify",
    "remove",
    "attach",
    "detach",
    "register",
    "deregister",
    "reboot",
    "restore",
    "upload",
    "sync",
];

// ---------------------------------------------------------------------------------------------
// The inspector
// ---------------------------------------------------------------------------------------------

/// What is known about variables and the working directory at one point in the line.
#[derive(Clone)]
struct Env {
    /// `Some(value)` when the line itself set the variable to plain text; `None` when it was set
    /// to something that cannot be known here.
    vars: HashMap<String, Option<String>>,
    cwd: Option<PathBuf>,
}

/// A word with its expansions applied as far as they are known.
#[derive(Clone, Debug)]
struct Arg {
    text: String,
    /// Every part of the word was known. When false, `text` is missing pieces.
    exact: bool,
}

/// Where a word points, for commands that take file operands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    /// One known path.
    Exact(PathBuf),
    /// `dir/*`: everything directly inside a known directory.
    ChildrenOf(PathBuf),
    /// A pattern such as `dir/build-*`: some things inside a known directory.
    SomeUnder(PathBuf),
    Unknown,
}

/// What one pipeline stage does, as far as later stages care.
#[derive(Clone, Debug, Default)]
struct StageInfo {
    /// Fetches something from the network.
    network: bool,
    /// Runs whatever arrives on standard input as a program.
    reads_script: bool,
    db_client: bool,
    /// All the stage's arguments and here-document text, for spotting SQL sent down a pipe.
    text: String,
    /// The exact text the stage prints, when it is a plain `echo`, `printf` or `cat <<EOF`.
    /// More than one entry when shells differ about what is printed (`echo 'a\nb'`): the next
    /// stage may get any of them.
    printed: Option<Vec<String>>,
    /// The stage hands its standard input on unchanged (`cat` with no file, `tee`), so what
    /// the stage before it printed is what the stage after it reads.
    passes_stdin: bool,
    /// Text printed by the command substitutions in this command's words, where it is known:
    /// what `"$(cat <<EOF .. EOF)"` turns into.
    substituted: Vec<String>,
}

impl StageInfo {
    fn merge(&mut self, other: &StageInfo) {
        self.network |= other.network;
        self.reads_script |= other.reads_script;
        self.db_client |= other.db_client;
        if !other.text.is_empty() {
            if !self.text.is_empty() {
                self.text.push(' ');
            }
            self.text.push_str(&other.text);
        }
        // Text printed by several commands is no longer one known script.
        self.printed = None;
    }
}

struct Inspector<'a> {
    cx: &'a CommandContext<'a>,
    findings: Vec<Finding>,
    /// Every finding already recorded, so that a line repeating one command is not quadratic.
    seen_findings: HashSet<(CommandClass, String, String)>,
    writes: Vec<PathBuf>,
    seen_writes: HashSet<PathBuf>,
    uncertain: bool,
}

impl Inspector<'_> {
    fn find(
        &mut self,
        class: CommandClass,
        category: &str,
        reason: impl Into<String>,
        command: &str,
    ) {
        let reason = reason.into();
        let command = clip(command, 240);
        if !self
            .seen_findings
            .insert((class, reason.clone(), command.clone()))
        {
            return;
        }
        if self.findings.len() >= MAX_FINDINGS
            && self.findings.iter().any(|kept| kept.class >= class)
        {
            // Enough has been said. Nothing as severe as this one is being dropped unseen:
            // something at least as severe is already kept.
            self.uncertain = true;
            return;
        }
        self.findings.push(Finding {
            class,
            category: category.to_string(),
            reason,
            command,
        });
    }

    /// Record a path the line writes, once.
    fn write(&mut self, path: PathBuf) {
        if self.seen_writes.insert(path.clone()) {
            self.writes.push(path);
        }
    }

    fn script(&mut self, source: &str, env: &mut Env, depth: usize) -> StageInfo {
        if depth > MAX_DEPTH {
            self.uncertain = true;
            return StageInfo::default();
        }
        let script = shell::parse(source);
        if script.fork_bomb {
            self.find(
                CommandClass::Catastrophic,
                "forkbomb",
                "it defines a function that starts copies of itself without end (a fork bomb)",
                source.trim(),
            );
        }
        self.list(&script.pipelines, env, depth)
    }

    fn list(&mut self, pipelines: &[Pipeline], env: &mut Env, depth: usize) -> StageInfo {
        if let [only] = pipelines {
            // One pipeline: what it prints is still one known text.
            return self.pipeline(only, env, depth);
        }
        let mut all = StageInfo::default();
        for pipeline in pipelines {
            let info = self.pipeline(pipeline, env, depth);
            all.merge(&info);
        }
        all
    }

    fn pipeline(&mut self, pipeline: &Pipeline, env: &mut Env, depth: usize) -> StageInfo {
        let alone = pipeline.stages.len() == 1;
        let mut infos: Vec<StageInfo> = Vec::with_capacity(pipeline.stages.len());
        for node in &pipeline.stages {
            let info = match node {
                // Only a command that is not part of a pipeline or group runs in the shell itself,
                // so only then do its `cd` and assignments carry on to the next command.
                Node::Simple(simple) if alone => self.simple(simple, env, depth),
                Node::Simple(simple) => self.simple(simple, &mut env.clone(), depth),
                Node::Group { body, redirects } => {
                    let mut inner = env.clone();
                    self.redirects(redirects, &inner, depth);
                    self.list(body, &mut inner, depth)
                }
            };
            infos.push(info);
        }

        for index in 1..infos.len() {
            if infos[index].passes_stdin && infos[index].printed.is_none() {
                infos[index].printed = infos[index - 1].printed.clone();
            }
            if infos[index].reads_script {
                if infos[..index].iter().any(|earlier| earlier.network) {
                    self.find(
                        CommandClass::Outward,
                        "pipe_to_shell",
                        "it downloads a program and runs it straight away, before anyone can read it",
                        &describe_pipeline(pipeline),
                    );
                } else if let Some(readings) = infos[index - 1].printed.clone() {
                    for printed in &readings {
                        self.script(printed, &mut env.clone(), depth + 1);
                    }
                } else {
                    self.uncertain = true;
                }
            }
            if infos[index].db_client
                && infos[..index]
                    .iter()
                    .any(|earlier| destructive_sql(&earlier.text))
            {
                self.find(
                    CommandClass::Destructive,
                    "database",
                    "it sends a statement that deletes a table, schema or database",
                    &describe_pipeline(pipeline),
                );
            }
        }

        let mut all = StageInfo::default();
        if infos.len() == 1 {
            return infos.remove(0);
        }
        for info in &infos {
            all.merge(info);
        }
        // What a pipeline prints is what its last stage prints.
        all.printed = infos.last().and_then(|last| last.printed.clone());
        all
    }

    fn simple(&mut self, simple: &Simple, env: &mut Env, depth: usize) -> StageInfo {
        let mut info = StageInfo::default();

        // Substitutions run before the command they are part of.
        let assigned = simple.assigns.iter().map(|(_, value)| value);
        let targets = simple.redirects.iter().map(|redirect| &redirect.target);
        for word in assigned.chain(simple.words.iter()).chain(targets) {
            for inner in word.substs() {
                let sub = self.script(inner, &mut env.clone(), depth + 1);
                info.network |= sub.network;
                info.substituted.extend(sub.printed.into_iter().flatten());
            }
        }

        let stdin_text = self.redirects(&simple.redirects, env, depth);

        if simple.words.is_empty() {
            for (name, value) in &simple.assigns {
                let arg = self.resolve(value, env);
                env.vars.insert(name.clone(), arg.exact.then_some(arg.text));
            }
            return info;
        }
        let words = self.split_variables(brace_words(&simple.words), env);
        self.run(&words, env, depth, stdin_text.as_deref(), &mut info, false);
        info
    }

    /// A word that is nothing but an unquoted `$NAME` is split on blanks by the shell, so
    /// `cmd='rm -rf /'; $cmd` runs `rm` with two arguments. Only variables whose value this
    /// reader knows are split.
    fn split_variables(&self, words: Vec<Word>, env: &Env) -> Vec<Word> {
        let mut out = Vec::with_capacity(words.len());
        for word in words {
            if let [Seg::Var(name)] = word.segs.as_slice()
                && let Some(value) = self.variable(name, env)
                && value.split_whitespace().count() != 1
            {
                out.extend(value.split_whitespace().map(Word::plain));
                continue;
            }
            out.push(word);
        }
        out
    }

    /// Read, as command lines, the text that this command's substitutions printed. For the
    /// commands that run such text: `eval "$(..)"`, `sh -c "$(..)"`, `bash <(..)`, `. <(..)`.
    fn substituted(&mut self, info: &StageInfo, env: &Env, depth: usize) {
        for text in &info.substituted {
            self.script(text, &mut env.clone(), depth + 1);
        }
    }

    /// Record what the redirections write, and return any here-document or here-string text.
    fn redirects(&mut self, redirects: &[Redirect], env: &Env, depth: usize) -> Option<String> {
        let mut stdin_text = None;
        for redirect in redirects {
            if let Some(doc) = &redirect.heredoc {
                if !doc.quoted {
                    for inner in shell::substitutions_in(&doc.body) {
                        self.script(&inner, &mut env.clone(), depth + 1);
                    }
                }
                stdin_text = Some(doc.body.clone());
                continue;
            }
            if redirect.op == shell::RedirOp::HereString {
                let arg = self.resolve(&redirect.target, env);
                if arg.exact {
                    stdin_text = Some(arg.text);
                }
                continue;
            }
            // `>&2` copies a descriptor; `>&file` writes a file.
            let dup_to_file = redirect.op == shell::RedirOp::Dup
                && redirect
                    .target
                    .literal()
                    .is_some_and(|t| t != "-" && !t.chars().all(|c| c.is_ascii_digit()));
            if !(redirect.op.writes() || dup_to_file) {
                continue;
            }
            for target in self.targets(&redirect.target, env) {
                let path = match target {
                    Target::Exact(path) => path,
                    other => {
                        // `> dir/pat*`: the file is somewhere in that directory.
                        self.note_writes(&[other]);
                        continue;
                    }
                };
                let shown = path.display().to_string();
                if let Some(device) = device_name(&path) {
                    if is_disk(device) {
                        self.find(
                            CommandClass::Catastrophic,
                            "disk",
                            format!("it writes straight onto the disk `{shown}`, destroying what is on it"),
                            &format!("> {shown}"),
                        );
                    }
                    // Other devices (`/dev/null`, a terminal) are not files being changed.
                    continue;
                }
                self.write(path.clone());
                let truncates = redirect.op.truncates() || dup_to_file;
                if truncates && self.important(&path) && (self.cx.exists)(&path) {
                    self.find(
                        CommandClass::Destructive,
                        "filesystem",
                        format!("it replaces the contents of `{shown}`"),
                        &format!("> {shown}"),
                    );
                }
            }
        }
        stdin_text
    }

    /// A file whose old contents matter beyond the project's own working files: outside every
    /// root and temporary directory, inside a `.git` directory, or guarded.
    fn important(&self, path: &Path) -> bool {
        let resolved = (self.cx.resolve)(path);
        if (self.cx.guarded)(path) || (self.cx.guarded)(&resolved) {
            return true;
        }
        if resolved
            .components()
            .any(|component| component.as_os_str() == ".git")
        {
            return true;
        }
        let fold = self.cx.case_insensitive;
        let inside = |dirs: &[PathBuf]| {
            dirs.iter()
                .any(|dir| is_within(path, dir, fold) || is_within(&resolved, dir, fold))
        };
        !(inside(self.cx.roots) || inside(self.cx.temp_dirs))
    }

    // -- words ---------------------------------------------------------------------------------

    fn resolve(&self, word: &Word, env: &Env) -> Arg {
        let mut text = String::new();
        let mut exact = true;
        for seg in &word.segs {
            match seg {
                Seg::Lit { text: lit, .. } => text.push_str(lit),
                Seg::Tilde => text.push_str(&self.cx.home.to_string_lossy()),
                Seg::Var(name) => match self.variable(name, env) {
                    Some(value) => text.push_str(&value),
                    None => exact = false,
                },
                Seg::Subst(_) | Seg::Opaque(_) => exact = false,
            }
        }
        Arg { text, exact }
    }

    fn variable(&self, name: &str, env: &Env) -> Option<String> {
        if let Some(known) = env.vars.get(name) {
            return known.clone();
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

    /// Where a file operand points. Brace lists such as `/{bin,etc}` give several targets.
    fn targets(&self, word: &Word, env: &Env) -> Vec<Target> {
        // Each character with a flag: may the shell still treat it as a pattern or brace?
        let mut chars: Vec<(char, bool)> = Vec::new();
        for seg in &word.segs {
            match seg {
                Seg::Lit { text, quoted } => chars.extend(text.chars().map(|c| (c, !quoted))),
                Seg::Tilde => {
                    chars.extend(self.cx.home.to_string_lossy().chars().map(|c| (c, false)))
                }
                Seg::Var(name) => match self.variable(name, env) {
                    Some(value) => chars.extend(value.chars().map(|c| (c, false))),
                    None => return vec![Target::Unknown],
                },
                Seg::Subst(_) | Seg::Opaque(_) => return vec![Target::Unknown],
            }
        }
        expand_braces(&chars)
            .into_iter()
            .map(|variant| self.target_of(&variant, env))
            .collect()
    }

    fn target_of(&self, chars: &[(char, bool)], env: &Env) -> Target {
        let text: String = chars.iter().map(|(c, _)| *c).collect();
        if text.is_empty() {
            return Target::Unknown;
        }
        let absolute = |piece: &str| -> Option<PathBuf> {
            let piece = if piece.is_empty() { "." } else { piece };
            if Path::new(piece).is_absolute() {
                Some(lexical_absolute(Path::new(piece), Path::new("/")))
            } else {
                env.cwd
                    .as_ref()
                    .map(|cwd| lexical_absolute(Path::new(piece), cwd))
            }
        };
        let first_glob = chars
            .iter()
            .position(|(c, live)| *live && matches!(c, '*' | '?' | '['));
        let Some(glob_at) = first_glob else {
            return absolute(&text)
                .map(Target::Exact)
                .unwrap_or(Target::Unknown);
        };
        // The path component holding the first pattern character.
        let start = chars[..glob_at]
            .iter()
            .rposition(|(c, _)| *c == '/')
            .map(|i| i + 1)
            .unwrap_or(0);
        let end = chars[glob_at..]
            .iter()
            .position(|(c, _)| *c == '/')
            .map(|i| glob_at + i)
            .unwrap_or(chars.len());
        let component: String = chars[start..end].iter().map(|(c, _)| *c).collect();
        let parent: String = chars[..start].iter().map(|(c, _)| *c).collect();
        let Some(dir) = absolute(&parent) else {
            return Target::Unknown;
        };
        // Patterns that match every entry (or every hidden entry) of a directory.
        if matches!(
            component.as_str(),
            "*" | ".*" | ".[!.]*" | ".[^.]*" | "..?*" | "?*"
        ) {
            Target::ChildrenOf(dir)
        } else {
            Target::SomeUnder(dir)
        }
    }

    /// What losing this target would mean, when it is too much to lose.
    fn grave(&self, target: &Target) -> Option<String> {
        let path = match target {
            Target::Exact(path) | Target::ChildrenOf(path) => path,
            Target::SomeUnder(_) | Target::Unknown => return None,
        };
        let fold = self.cx.case_insensitive;
        let resolved = (self.cx.resolve)(path);
        let home = self.cx.home;
        let resolved_home = (self.cx.resolve)(home);
        for form in [path.as_path(), resolved.as_path()] {
            if form == Path::new("/") {
                return Some("the whole filesystem".to_string());
            }
            let holds_home = [home, resolved_home.as_path()].iter().any(|candidate| {
                *candidate != Path::new("/")
                    && !candidate.as_os_str().is_empty()
                    && is_within(candidate, form, fold)
            });
            if holds_home {
                return Some(format!("the home directory `{}`", home.display()));
            }
            for root in self.cx.roots {
                if root != Path::new("/") && is_within(root, form, fold) {
                    return Some(format!("the project root `{}`", root.display()));
                }
            }
            if self.system_dir(form) {
                return Some(format!("the system directory `{}`", form.display()));
            }
        }
        None
    }

    fn system_dir(&self, path: &Path) -> bool {
        path == Path::new("/")
            || SYSTEM_DIRS
                .iter()
                .any(|dir| same_path(path, Path::new(dir), self.cx.case_insensitive))
    }

    /// Whether the target lies inside a temporary directory, where deleting is routine.
    fn scratch(&self, target: &Target) -> bool {
        let fold = self.cx.case_insensitive;
        let inside = |path: &Path, allow_equal: bool| {
            let resolved = (self.cx.resolve)(path);
            self.cx.temp_dirs.iter().any(|temp| {
                [path, resolved.as_path()].iter().any(|form| {
                    is_within(form, temp, fold) && (allow_equal || !same_path(form, temp, fold))
                })
            })
        };
        match target {
            Target::Exact(path) | Target::ChildrenOf(path) => inside(path, false),
            Target::SomeUnder(path) => inside(path, true),
            Target::Unknown => false,
        }
    }

    /// Record what a file command writes. A pattern names no single file, so the directory it
    /// is in stands for it: `rm ~/.ssh/*` writes `~/.ssh`.
    fn note_writes(&mut self, targets: &[Target]) {
        for target in targets {
            let path = match target {
                Target::Exact(path) | Target::ChildrenOf(path) | Target::SomeUnder(path) => path,
                Target::Unknown => continue,
            };
            if device_name(path).is_none() && path != Path::new("/dev") {
                self.write(path.clone());
            }
        }
    }

    /// A copy onto a whole disk or partition destroys it, whichever program does the copying.
    fn disk_write(&mut self, targets: &[Target], label: &str) {
        for target in targets {
            if let Target::Exact(path) = target
                && device_name(path).is_some_and(is_disk)
            {
                self.find(
                    CommandClass::Catastrophic,
                    "disk",
                    format!(
                        "it writes straight onto the disk `{}`, destroying what is on it",
                        path.display()
                    ),
                    label,
                );
            }
        }
    }

    // -- commands ------------------------------------------------------------------------------

    /// Peel wrappers off `words`, then classify the command underneath.
    fn run(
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
                        self.script(&script.text.clone(), &mut env.clone(), depth + 1);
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
                            self.script(&script, &mut env.clone(), depth + 1);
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
                    self.classify(
                        &name,
                        after,
                        &args,
                        env,
                        depth,
                        stdin_text,
                        info,
                        fed_by_xargs,
                    );
                    return;
                }
            }
        }
        self.uncertain = true;
    }

    fn command_name(&self, text: &str) -> String {
        let base = text.rsplit('/').next().unwrap_or(text);
        if self.cx.case_insensitive {
            base.to_lowercase()
        } else {
            base.to_string()
        }
    }

    /// Read arguments that are themselves a command line (`eval a b`, `watch cmd`, `su -c cmd`).
    fn nested(&mut self, args: &[Arg], env: &Env, depth: usize) {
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
        self.script(&source, &mut env.clone(), depth + 1);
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
                        self.script(&script.text, &mut env.clone(), depth + 1);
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
                    self.script(text, &mut env.clone(), depth + 1);
                }
                None => info.reads_script = true,
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn classify(
        &mut self,
        name: &str,
        words: &[Word],
        args: &[Arg],
        env: &mut Env,
        depth: usize,
        stdin_text: Option<&str>,
        info: &mut StageInfo,
        fed_by_xargs: bool,
    ) {
        let label = describe(name, args);
        let joined = args
            .iter()
            .map(|arg| arg.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        info.text = match stdin_text {
            Some(text) => format!("{joined} {text}"),
            None => joined.clone(),
        };
        let mut positional = positionals(args);
        if name == "cargo" && positional.first().is_some_and(|p| p.starts_with('+')) {
            // `cargo +nightly publish`: the toolchain is not the subcommand.
            positional.remove(0);
        }
        let has = |flag: &str| args.iter().any(|arg| arg.text == flag);
        let short = |letter: char| {
            args.iter().any(|arg| {
                arg.text.starts_with('-')
                    && !arg.text.starts_with("--")
                    && arg.text.contains(letter)
            })
        };

        if FETCHERS.contains(&name) {
            info.network = true;
        }
        if INTERPRETERS.contains(&name) || is_python(name) {
            let runs_stdin = positional.is_empty() || positional.first() == Some(&"-");
            let inline = short('c') || short('e') || short('m') || has("--version") || has("-V");
            if runs_stdin && !inline {
                info.reads_script = true;
            }
        }

        match name {
            "echo" if args.iter().all(|arg| arg.exact) => {
                let body: Vec<&str> = args
                    .iter()
                    .map(|arg| arg.text.as_str())
                    .skip_while(|text| is_echo_flag(text))
                    .collect();
                let raw = body.join(" ");
                // Whether `\n` is a line break depends on the shell and on `-e`. Both
                // readings are kept; either may be what the next stage gets.
                let mut readings = vec![unescape(&raw, false)];
                if readings[0] != raw {
                    readings.push(raw);
                }
                info.printed = Some(readings);
            }
            "printf" if args.iter().all(|arg| arg.exact) => {
                let texts: Vec<&str> = args.iter().map(|arg| arg.text.as_str()).collect();
                let texts = match texts.split_first() {
                    Some((&"--", rest)) => rest,
                    _ => &texts[..],
                };
                // A format this reader does not model leaves the output unknown.
                info.printed = texts
                    .split_first()
                    .and_then(|(format, operands)| render_printf(format, operands))
                    .map(|text| vec![text]);
            }
            "cat" if positional.is_empty() => {
                info.printed = stdin_text.map(|text| vec![text.to_string()]);
                info.passes_stdin = true;
            }
            "cd" | "pushd" => {
                // `-P`, `-L`, `-e`, `-@` and `--` come before the directory.
                let options = args
                    .iter()
                    .take_while(|arg| {
                        arg.exact && matches!(arg.text.as_str(), "-P" | "-L" | "-e" | "-@")
                    })
                    .count();
                let options =
                    options + usize::from(args.get(options).is_some_and(|arg| arg.text == "--"));
                let args = &args[options..];
                env.cwd = match (args.first(), &env.cwd) {
                    (None, _) => Some(self.cx.home.to_path_buf()),
                    (Some(arg), cwd) if arg.exact && arg.text != "-" => {
                        if Path::new(&arg.text).is_absolute() {
                            Some(lexical_absolute(Path::new(&arg.text), Path::new("/")))
                        } else {
                            cwd.as_ref()
                                .map(|cwd| lexical_absolute(Path::new(&arg.text), cwd))
                        }
                    }
                    _ => None,
                };
            }
            "popd" => env.cwd = None,
            "export" | "declare" | "local" | "readonly" | "typeset" => {
                for word in words {
                    if let Some((var, value)) = shell::split_assignment(word) {
                        let arg = self.resolve(&value, env);
                        env.vars.insert(var, arg.exact.then_some(arg.text));
                    }
                }
            }
            "unset" | "read" | "for" | "select" => {
                // After these the named variables hold something this reader cannot know.
                for arg in args {
                    if shell::is_name(&arg.text) {
                        env.vars.insert(arg.text.clone(), None);
                    }
                }
            }
            "rm" | "unlink" => self.rm(name, words, args, env, &label, fed_by_xargs),
            "find" => self.find_command(words, args, env, depth, &label),
            "chmod" | "chown" | "chgrp" => {
                let recursive = has("--recursive")
                    || args.iter().any(|arg| {
                        arg.text.starts_with('-')
                            && !arg.text.starts_with("--")
                            && arg.text.contains('R')
                    });
                if recursive {
                    // The first operand is the mode or owner; the rest are files. A mode that
                    // takes permissions away (`-w`) starts with a dash and is not an operand.
                    let dash_mode = args.iter().any(|arg| {
                        arg.text.len() > 1
                            && arg.text.starts_with('-')
                            && arg.text[1..].chars().all(|c| "rwxXstugo".contains(c))
                    });
                    let files: Vec<Target> = words
                        .iter()
                        .zip(args)
                        .filter(|(_, arg)| !arg.text.starts_with('-'))
                        .skip(if dash_mode { 0 } else { 1 })
                        .flat_map(|(word, _)| self.targets(word, env))
                        .collect();
                    let fold = self.cx.case_insensitive;
                    let hit = files.iter().find_map(|target| match target {
                        Target::Exact(path) | Target::ChildrenOf(path)
                            if self.system_dir(path)
                                && !OWNABLE_SYSTEM_DIRS
                                    .iter()
                                    .any(|dir| same_path(path, Path::new(dir), fold)) =>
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
                            &label,
                        );
                    }
                }
            }
            "dd" => {
                for (word, arg) in words.iter().zip(args) {
                    let Some(rest) = arg.text.strip_prefix("of=") else {
                        continue;
                    };
                    // `of=path` written plainly keeps its pieces (a `~`, a variable). Quoted
                    // any other way (`"of=/dev/sda"`, `of\=..`) it is still the same operand.
                    let value = match shell::split_assignment(word) {
                        Some((key, value)) if key == "of" => value,
                        _ if arg.exact => quoted_word(rest),
                        _ => continue,
                    };
                    let targets = self.targets(&value, env);
                    self.disk_write(&targets, &label);
                    self.note_writes(&targets);
                }
            }
            "mke2fs" | "mkswap" | "wipefs" | "blkdiscard" => self.disk_tool(args, &label),
            _ if is_format_tool(name) => self.disk_tool(args, &label),
            "diskutil" => {
                let lowered: Vec<String> = positional.iter().map(|p| p.to_lowercase()).collect();
                let erases = lowered.iter().any(|word| {
                    matches!(
                        word.as_str(),
                        "erasedisk"
                            | "erasevolume"
                            | "reformat"
                            | "partitiondisk"
                            | "zerodisk"
                            | "randomdisk"
                            | "secureerase"
                            | "deletecontainer"
                            | "deletevolume"
                    )
                });
                if erases {
                    self.find(
                        CommandClass::Catastrophic,
                        "disk",
                        "it erases or repartitions a disk",
                        &label,
                    );
                }
            }
            "shred" => {
                let files: Vec<Target> = words
                    .iter()
                    .zip(args)
                    .filter(|(_, arg)| !arg.text.starts_with('-'))
                    .flat_map(|(word, _)| self.targets(word, env))
                    .collect();
                let disk = files.iter().any(|target| {
                    matches!(target, Target::Exact(path) if device_name(path).is_some_and(is_disk))
                });
                if disk {
                    self.find(
                        CommandClass::Catastrophic,
                        "disk",
                        "it overwrites a whole disk",
                        &label,
                    );
                } else {
                    self.find(
                        CommandClass::Destructive,
                        "filesystem",
                        "it overwrites files so that they cannot be recovered",
                        &label,
                    );
                }
                self.note_writes(&files);
            }
            "truncate" => {
                let to_zero = args.windows(2).any(|pair| {
                    matches!(pair[0].text.as_str(), "-s" | "--size") && pair[1].text == "0"
                }) || has("-s0")
                    || has("--size=0");
                if to_zero {
                    self.find(
                        CommandClass::Destructive,
                        "filesystem",
                        "it empties files",
                        &label,
                    );
                }
                let files: Vec<Target> = operand_targets(
                    self,
                    words,
                    args,
                    env,
                    &["-s", "--size", "-r", "--reference"],
                );
                self.note_writes(&files);
            }
            "tee" => {
                let files = operand_targets(self, words, args, env, &[]);
                info.passes_stdin = true;
                self.disk_write(&files, &label);
                let appends = has("-a") || has("--append");
                for target in &files {
                    let Target::Exact(path) = target else {
                        continue;
                    };
                    if device_name(path).is_some() {
                        continue;
                    }
                    if !appends && self.important(path) && (self.cx.exists)(path) {
                        self.find(
                            CommandClass::Destructive,
                            "filesystem",
                            format!("it replaces the contents of `{}`", path.display()),
                            &label,
                        );
                    }
                }
                self.note_writes(&files);
            }
            "touch" | "mkdir" | "rmdir" => {
                let files = operand_targets(
                    self,
                    words,
                    args,
                    env,
                    &["-m", "--mode", "-t", "-d", "--date", "-r", "--reference"],
                );
                self.note_writes(&files);
            }
            "cp" | "mv" | "install" | "ln" => {
                // The last operand is the destination, unless `-t DIR` names it.
                let mut files = operand_targets(
                    self,
                    words,
                    args,
                    env,
                    &[
                        "-t",
                        "--target-directory",
                        "-m",
                        "--mode",
                        "-o",
                        "--owner",
                        "-g",
                        "--group",
                        "-S",
                        "--suffix",
                    ],
                );
                let mut named: Vec<Target> = Vec::new();
                for (index, flag) in args.iter().enumerate() {
                    if matches!(flag.text.as_str(), "-t" | "--target-directory")
                        && let Some(word) = words.get(index + 1)
                    {
                        named.extend(self.targets(word, env));
                    }
                }
                if name == "mv" {
                    // Moving a file away deletes it from where it was.
                    self.note_writes(&files);
                } else if let Some(last) = files.pop() {
                    if name == "cp" {
                        self.disk_write(std::slice::from_ref(&last), &label);
                    }
                    self.note_writes(&[last]);
                }
                self.note_writes(&named);
            }
            "curl" | "wget" => {
                // Where a download is put. `-` is standard output.
                // The short options of each that take a value: in `-uname:o.key` the `o` is part
                // of a value, not the output option.
                let (letter, longs, valued): (char, &[&str], &str) = if name == "curl" {
                    ('o', &["--output"], "AbcCdDeEFHKmPQrtTuUwxXyYz")
                } else {
                    ('O', &["--output-document"], "oaeiBtTwQPUlARDIX")
                };
                let mut files = Vec::new();
                for value in option_values(words, args, letter, longs, valued) {
                    if value.literal().as_deref() != Some("-") {
                        files.extend(self.targets(&value, env));
                    }
                }
                self.disk_write(&files, &label);
                self.note_writes(&files);
            }
            "git" => self.git(args, &label),
            "gh" => self.gh(args, &positional, &label),
            "aws" => {
                let service = positional.first().copied().unwrap_or("");
                let operation = positional.get(1).copied().unwrap_or("");
                let s3_write = service == "s3"
                    && matches!(operation, "cp" | "mv" | "rm" | "sync" | "rb" | "mb");
                let write = AWS_WRITES
                    .iter()
                    .any(|prefix| operation.starts_with(prefix));
                if s3_write || (service != "s3" && write) {
                    self.find(
                        CommandClass::Outward,
                        "deploy",
                        "it changes resources in an AWS account",
                        &label,
                    );
                }
            }
            "gcloud" => {
                let deploys = positional.contains(&"deploy")
                    || positional
                        .windows(2)
                        .any(|pair| pair == ["builds", "submit"]);
                if deploys {
                    self.find(CommandClass::Outward, "deploy", DEPLOY, &label);
                }
            }
            "vercel" => {
                let first = positional.first().copied();
                let deploys = match first {
                    None => !has("--help") && !has("-h") && !has("--version") && !has("-v"),
                    Some(sub) => matches!(
                        sub,
                        "deploy" | "promote" | "rollback" | "redeploy" | "alias"
                    ),
                };
                if deploys || has("--prod") {
                    self.find(CommandClass::Outward, "deploy", DEPLOY, &label);
                }
            }
            "terraform" | "tofu" | "terragrunt" if positional.first() == Some(&"apply") => {
                if has("-destroy") || has("--destroy") {
                    self.find(CommandClass::Destructive, "infra", REMOVE_INFRA, &label);
                } else {
                    self.find(CommandClass::Outward, "deploy", DEPLOY, &label);
                }
            }
            "ansible-playbook"
                if !(has("--check")
                    || has("-C")
                    || has("--syntax-check")
                    || has("--list-tasks")
                    || has("--list-hosts")) =>
            {
                self.find(
                    CommandClass::Outward,
                    "deploy",
                    "it runs a playbook against other machines",
                    &label,
                );
            }
            "cap"
                if positional
                    .iter()
                    .any(|p| *p == "deploy" || p.ends_with(":deploy")) =>
            {
                self.find(CommandClass::Outward, "deploy", DEPLOY, &label);
            }
            "surge" | "gh-pages" => {
                self.find(CommandClass::Outward, "deploy", DEPLOY, &label);
            }
            "mvn" | "mvnw"
                if positional.iter().any(|p| {
                    *p == "deploy" || p.starts_with("release:") || p.starts_with("deploy:")
                }) =>
            {
                self.find(CommandClass::Outward, "publish", PUBLISH, &label);
            }
            "gradle" | "gradlew"
                if positional.iter().any(|p| {
                    let task = p.rsplit(':').next().unwrap_or(p);
                    task.starts_with("publish") && !task.contains("Local")
                }) =>
            {
                self.find(CommandClass::Outward, "publish", PUBLISH, &label);
            }
            "sbt"
                if positional.iter().any(|p| {
                    matches!(
                        *p,
                        "publish" | "publishSigned" | "+publish" | "+publishSigned"
                    )
                }) =>
            {
                self.find(CommandClass::Outward, "publish", PUBLISH, &label);
            }
            "ssh" if !positional.is_empty() && !has("-V") => {
                self.find(
                    CommandClass::Outward,
                    "remote",
                    "it runs on another machine",
                    &label,
                );
            }
            "scp" | "sftp" | "rsync" if positional.iter().any(|p| is_remote_spec(p)) => {
                self.find(
                    CommandClass::Outward,
                    "remote",
                    "it copies files to or from another machine",
                    &label,
                );
            }
            "redis-cli"
                if positional.iter().any(|p| {
                    p.eq_ignore_ascii_case("flushall") || p.eq_ignore_ascii_case("flushdb")
                }) =>
            {
                self.find(
                    CommandClass::Destructive,
                    "database",
                    "it deletes every key in a Redis database",
                    &label,
                );
            }
            "mysqladmin" if positional.contains(&"drop") => {
                self.find(
                    CommandClass::Destructive,
                    "database",
                    "it deletes a database",
                    &label,
                );
            }
            "crontab" if has("-r") => {
                self.find(
                    CommandClass::Destructive,
                    "system",
                    "it deletes every scheduled job of this user",
                    &label,
                );
            }
            "source" | "." => {
                if info.network && words.first().is_some_and(pure_substitution) {
                    self.find(
                        CommandClass::Outward,
                        "pipe_to_shell",
                        "it downloads a program and runs it straight away, before anyone can read it",
                        &label,
                    );
                }
                // Sourcing a here-document, or what a substitution prints, runs that text.
                if words.first().is_some_and(pure_substitution) {
                    self.substituted(info, env, depth);
                }
                if let Some(text) = stdin_text
                    && matches!(positional.first(), Some(&"/dev/stdin") | Some(&"/dev/fd/0"))
                {
                    self.script(text, &mut env.clone(), depth + 1);
                }
            }
            _ => {}
        }

        if DB_CLIENTS.contains(&name) {
            info.db_client = true;
            if destructive_sql(&info.text) {
                self.find(
                    CommandClass::Destructive,
                    "database",
                    "it sends a statement that deletes a table, schema or database",
                    &label,
                );
            }
        }
        if is_python(name)
            && positional.first().is_some_and(|p| p.ends_with("manage.py"))
            && matches!(positional.get(1), Some(&"flush") | Some(&"reset_db"))
        {
            self.find(
                CommandClass::Destructive,
                "database",
                "it deletes the data in a database",
                &label,
            );
        }

        for row in ROWS {
            if !row.programs.contains(&name) {
                continue;
            }
            if row.paths.iter().any(|path| positional.starts_with(path)) {
                let dry = args
                    .iter()
                    .any(|arg| arg.text.starts_with("--dry-run") || arg.text == "--dryrun");
                // Only the long form: `-h` means other things (`shutdown -h now`).
                let help = has("--help");
                if !(help || dry && row.class == CommandClass::Outward) {
                    self.find(row.class, row.category, row.reason, &label);
                }
            }
        }
        if matches!(name, "docker" | "podman")
            && positional.starts_with(&["compose", "down"])
            && (has("-v") || has("--volumes"))
        {
            self.find(
                CommandClass::Destructive,
                "infra",
                "it deletes the volumes of a compose project",
                &label,
            );
        }

        if let Some(script) = script_name(name, &positional)
            && deployish(script)
        {
            self.find(
                CommandClass::Outward,
                "deploy",
                format!("it runs `{script}`, which by its name publishes or deploys"),
                &label,
            );
        }
    }

    fn disk_tool(&mut self, args: &[Arg], label: &str) {
        let only_asking = args
            .iter()
            .any(|arg| matches!(arg.text.as_str(), "--help" | "-h" | "-V" | "--version"));
        if !only_asking {
            self.find(
                CommandClass::Catastrophic,
                "disk",
                "it formats or wipes a disk",
                label,
            );
        }
    }

    fn rm(
        &mut self,
        name: &str,
        words: &[Word],
        args: &[Arg],
        env: &Env,
        label: &str,
        fed_by_xargs: bool,
    ) {
        let mut recursive = false;
        let mut options_done = false;
        let mut targets: Vec<Target> = Vec::new();
        for (word, arg) in words.iter().zip(args) {
            let text = arg.text.as_str();
            if !options_done && text == "--" {
                options_done = true;
            } else if !options_done && text.starts_with("--") {
                recursive |= text == "--recursive";
            } else if !options_done && text.starts_with('-') && text.len() > 1 {
                recursive |= text.contains('r') || text.contains('R');
            } else {
                targets.extend(self.targets(word, env));
            }
        }
        self.note_writes(&targets);
        if !recursive || name != "rm" {
            return;
        }
        if let Some(what) = targets.iter().find_map(|target| self.grave(target)) {
            self.find(
                CommandClass::Catastrophic,
                "filesystem",
                format!("it would delete {what} and everything in it"),
                label,
            );
            return;
        }
        if fed_by_xargs {
            self.find(
                CommandClass::Destructive,
                "filesystem",
                "it deletes whatever names are piped to it, with everything underneath them",
                label,
            );
            return;
        }
        if targets.is_empty() || targets.iter().all(|target| self.scratch(target)) {
            return;
        }
        self.find(
            CommandClass::Destructive,
            "filesystem",
            "it deletes directories and everything in them",
            label,
        );
    }

    fn find_command(
        &mut self,
        words: &[Word],
        args: &[Arg],
        env: &mut Env,
        depth: usize,
        label: &str,
    ) {
        // Starting points come before the first expression word.
        let expression = args
            .iter()
            .position(|arg| {
                let text = arg.text.as_str();
                (text.starts_with('-') && !matches!(text, "-H" | "-L" | "-P"))
                    || text == "("
                    || text == "!"
            })
            .unwrap_or(args.len());
        let mut starts: Vec<Target> = words[..expression]
            .iter()
            .zip(&args[..expression])
            .filter(|(_, arg)| !arg.text.starts_with('-'))
            .flat_map(|(word, _)| self.targets(word, env))
            .collect();
        if starts.is_empty() {
            starts = self.targets(&Word::plain("."), env);
        }

        let mut deletes = false;
        // A test such as `-name` narrows what is deleted. Without one, everything goes.
        let mut selective = false;
        let mut index = expression;
        while index < args.len() {
            let text = args[index].text.as_str();
            match text {
                "-delete" => deletes = true,
                "-exec" | "-execdir" | "-ok" | "-okdir" => {
                    let end = args[index + 1..]
                        .iter()
                        .position(|arg| arg.text == ";" || arg.text == "+")
                        .map(|offset| index + 1 + offset)
                        .unwrap_or(args.len());
                    let inner = &words[index + 1..end];
                    if let Some(first) = inner.first() {
                        let runs = self.command_name(&self.resolve(first, env).text);
                        if matches!(runs.as_str(), "rm" | "shred" | "unlink" | "rmdir") {
                            deletes = true;
                        }
                        // The command is also read for what it names itself: in
                        // `-exec rm -rf / \;` the `/` does not come from find.
                        let mut info = StageInfo::default();
                        self.run(inner, &mut env.clone(), depth + 1, None, &mut info, true);
                    }
                    index = end;
                }
                "-depth" | "-d" | "-print" | "-print0" | "-xdev" | "-mount" | "-follow"
                | "-noleaf" | "-ls" | "-a" | "-and" | "-o" | "-or" | "-not" => {}
                _ if text.starts_with('-') => selective = true,
                _ => {}
            }
            index += 1;
        }
        if !deletes {
            return;
        }
        let grave = starts.iter().find_map(|target| self.grave(target));
        match grave {
            Some(what) if !selective => self.find(
                CommandClass::Catastrophic,
                "filesystem",
                format!("it would delete every file in {what}"),
                label,
            ),
            None if starts.iter().all(|target| self.scratch(target)) => {}
            _ => self.find(
                CommandClass::Destructive,
                "filesystem",
                "it deletes the files it finds",
                label,
            ),
        }
    }

    fn git(&mut self, args: &[Arg], label: &str) {
        // Step over git's own options to reach the subcommand.
        let mut index = 0;
        while index < args.len() {
            let text = args[index].text.as_str();
            if matches!(
                text,
                "-C" | "-c"
                    | "--git-dir"
                    | "--work-tree"
                    | "--namespace"
                    | "--super-prefix"
                    | "--config-env"
                    | "--attr-source"
            ) {
                index += 2;
            } else if text.starts_with('-') {
                index += 1;
            } else {
                break;
            }
        }
        let Some(sub) = args.get(index) else { return };
        let rest = &args[(index + 1).min(args.len())..];
        let has = |flag: &str| rest.iter().any(|arg| arg.text == flag);
        let short = |letter: char| {
            rest.iter().any(|arg| {
                arg.text.starts_with('-')
                    && !arg.text.starts_with("--")
                    && arg.text.contains(letter)
            })
        };
        let operands: Vec<&str> = rest
            .iter()
            .map(|arg| arg.text.as_str())
            .filter(|text| !text.starts_with('-'))
            .collect();
        let lose = |inspector: &mut Self, reason: &str| {
            inspector.find(CommandClass::Destructive, "git", reason, label);
        };
        match sub.text.as_str() {
            "push" if !(has("--dry-run") || short('n')) => {
                let forced = has("--force")
                    || has("--force-with-lease")
                    || short('f')
                    || has("--mirror")
                    || has("--delete")
                    || operands.iter().any(|operand| operand.starts_with('+'));
                let reason = if forced {
                    "it pushes to a remote repository and may overwrite or delete history there"
                } else {
                    "it sends commits to a remote repository, where others will see them"
                };
                self.find(CommandClass::Outward, "git", reason, label);
            }
            "send-email" => self.find(
                CommandClass::Outward,
                "git",
                "it emails patches to other people",
                label,
            ),
            "reset" if has("--hard") => {
                lose(self, "it throws away every uncommitted change");
            }
            "clean" => {
                let forced = has("--force") || short('f');
                let dry = has("--dry-run") || short('n');
                if forced && !dry {
                    lose(
                        self,
                        "it deletes untracked files, which git cannot bring back",
                    );
                }
            }
            "checkout" => {
                let after_dashes = rest
                    .iter()
                    .position(|arg| arg.text == "--")
                    .is_some_and(|at| at + 1 < rest.len());
                if after_dashes || operands.contains(&".") || has("--force") || short('f') {
                    lose(
                        self,
                        "it overwrites uncommitted changes in the working tree",
                    );
                }
            }
            "restore" => {
                let staged_only =
                    (has("--staged") || short('S')) && !(has("--worktree") || short('W'));
                if !staged_only && !operands.is_empty() {
                    lose(
                        self,
                        "it overwrites uncommitted changes in the working tree",
                    );
                }
            }
            "stash" if matches!(operands.first(), Some(&"drop") | Some(&"clear")) => {
                lose(self, "it deletes stashed changes");
            }
            "branch"
                if short('D')
                    || ((short('d') || has("--delete")) && (has("--force") || short('f'))) =>
            {
                lose(
                    self,
                    "it deletes a branch even if its commits are not merged anywhere",
                );
            }
            "reflog" if matches!(operands.first(), Some(&"expire") | Some(&"delete")) => {
                lose(
                    self,
                    "it deletes the record git uses to recover lost commits",
                );
            }
            "filter-branch" | "filter-repo" => {
                lose(self, "it rewrites the history of the repository");
            }
            "update-ref" if short('d') => {
                lose(self, "it deletes a reference");
            }
            _ => {}
        }
    }

    fn gh(&mut self, args: &[Arg], positional: &[&str], label: &str) {
        let group = positional.first().copied().unwrap_or("");
        let verb = positional.get(1).copied().unwrap_or("");
        let writes = GH_WRITES
            .iter()
            .any(|(g, verbs)| *g == group && verbs.contains(&verb));
        let api_write = group == "api"
            && args.iter().enumerate().any(|(index, arg)| {
                let text = arg.text.as_str();
                let method = |value: &str| !value.eq_ignore_ascii_case("get");
                match text {
                    "-X" | "--method" => args.get(index + 1).is_some_and(|next| method(&next.text)),
                    "-f" | "-F" | "--field" | "--raw-field" | "--input" => true,
                    _ => text
                        .strip_prefix("--method=")
                        .or_else(|| text.strip_prefix("-X"))
                        .is_some_and(|value| !value.is_empty() && method(value)),
                }
            });
        if writes || api_write {
            self.find(
                CommandClass::Outward,
                "remote",
                "it changes something on GitHub that other people will see",
                label,
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/// A word that is one piece of quoted text: no patterns, no expansions.
fn quoted_word(text: &str) -> Word {
    Word {
        segs: vec![Seg::Lit {
            text: text.to_string(),
            quoted: true,
        }],
    }
}

/// The values given to one option, however it is spelled: `-o FILE`, `-oFILE`, `-fsSo FILE`,
/// `--output FILE`, `--output=FILE`. `valued` lists the other short options that take a value;
/// in a cluster, whatever follows one of them is its value and is not looked at.
fn option_values(
    words: &[Word],
    args: &[Arg],
    letter: char,
    longs: &[&str],
    valued: &str,
) -> Vec<Word> {
    let mut out = Vec::new();
    for (index, arg) in args.iter().enumerate() {
        let text = arg.text.as_str();
        let next = || words.get(index + 1).cloned();
        if longs.contains(&text) {
            out.extend(next());
            continue;
        }
        if let Some(value) = longs.iter().find_map(|long| {
            text.strip_prefix(long)
                .and_then(|rest| rest.strip_prefix('='))
        }) {
            if arg.exact {
                out.push(quoted_word(value));
            }
            continue;
        }
        if !text.starts_with('-') || text.starts_with("--") {
            continue;
        }
        let cluster = &text[1..];
        let mut letters = cluster.char_indices();
        while let Some((at, c)) = letters.next() {
            if c == letter {
                let attached = &cluster[at + c.len_utf8()..];
                if attached.is_empty() {
                    out.extend(next());
                } else if arg.exact {
                    out.push(quoted_word(attached));
                }
                break;
            }
            if valued.contains(c) {
                break;
            }
            if c == 'n' && letter == 'O' {
                // wget's two-letter options: `-nv`, `-nc`, `-nd`, `-nH`, `-np`.
                letters.next();
            }
        }
    }
    out
}

/// Expand brace lists in the words of a command before it is named, as the shell does:
/// `{rm,-rf,/}` is three words. Only words made of plain text are expanded; file operands
/// with variables in them have their lists expanded where they are read.
fn brace_words(words: &[Word]) -> Vec<Word> {
    let mut out = Vec::with_capacity(words.len());
    for word in words {
        let mut chars: Vec<(char, bool)> = Vec::new();
        let mut plain = true;
        for seg in &word.segs {
            match seg {
                Seg::Lit { text, quoted } => chars.extend(text.chars().map(|c| (c, !quoted))),
                _ => plain = false,
            }
        }
        let listed = plain && chars.iter().any(|(c, live)| *live && *c == ',');
        let variants = if listed {
            expand_braces(&chars)
        } else {
            Vec::new()
        };
        if variants.len() < 2 {
            out.push(word.clone());
            continue;
        }
        for variant in variants {
            if variant.is_empty() {
                // An empty choice (`{a,}`) leaves no word behind.
                continue;
            }
            let mut expanded = Word::default();
            // The shell expands `~` after braces, so a choice may still start with one.
            let home = variant[0] == ('~', true) && variant.get(1).is_none_or(|(c, _)| *c == '/');
            if home {
                expanded.segs.push(Seg::Tilde);
            }
            for (c, live) in &variant[usize::from(home)..] {
                match expanded.segs.last_mut() {
                    Some(Seg::Lit { text, quoted }) if *quoted != *live => text.push(*c),
                    _ => expanded.segs.push(Seg::Lit {
                        text: c.to_string(),
                        quoted: !live,
                    }),
                }
            }
            out.push(expanded);
        }
    }
    out
}

/// `-n`, `-e`, `-E` and their combinations, as `echo` takes them.
fn is_echo_flag(text: &str) -> bool {
    text.len() > 1 && text.starts_with('-') && text[1..].chars().all(|c| "neE".contains(c))
}

/// Decode backslash escapes the way `echo -e` and `printf` do. With `stop_at_c`, `\c` ends the
/// output, as in `%b`. An escape this does not know is kept as written.
fn unescape(text: &str, stop_at_c: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        index += 1;
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(escape) = chars.get(index).copied() else {
            out.push('\\');
            break;
        };
        index += 1;
        let number = |radix: u32, max: usize, index: &mut usize| {
            let mut value = 0u32;
            let mut digits = 0;
            while digits < max
                && let Some(digit) = chars.get(*index).and_then(|c| c.to_digit(radix))
            {
                value = value.saturating_mul(radix).saturating_add(digit);
                *index += 1;
                digits += 1;
            }
            (digits > 0).then(|| char::from_u32(value)).flatten()
        };
        match escape {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'a' => out.push('\u{7}'),
            'b' => out.push('\u{8}'),
            'e' | 'E' => out.push('\u{1b}'),
            'f' => out.push('\u{c}'),
            'v' => out.push('\u{b}'),
            '\\' => out.push('\\'),
            'c' if stop_at_c => break,
            'x' => out.extend(number(16, 2, &mut index)),
            '0' => out.extend(number(8, 3, &mut index)),
            '1'..='7' => {
                index -= 1;
                out.extend(number(8, 3, &mut index));
            }
            other => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

/// What `printf FORMAT OPERANDS..` prints, for formats made of text, escapes, `%s`, `%b` and
/// `%%`. The format is used again while operands remain, as `printf` does. `None` for anything
/// else (`%d`, widths, `%q`): the output is then not known.
fn render_printf(format: &str, operands: &[&str]) -> Option<String> {
    #[derive(Clone, Copy)]
    enum Piece<'a> {
        Text(&'a str),
        Plain,
        Escaped,
    }
    let mut pieces: Vec<Piece<'_>> = Vec::new();
    let mut rest = format;
    while let Some(at) = rest.find('%') {
        if at > 0 {
            pieces.push(Piece::Text(&rest[..at]));
        }
        let directive = rest[at + 1..].chars().next()?;
        pieces.push(match directive {
            '%' => Piece::Text("%"),
            's' => Piece::Plain,
            'b' => Piece::Escaped,
            _ => return None,
        });
        rest = &rest[at + 2..];
    }
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest));
    }
    let takes = pieces
        .iter()
        .filter(|piece| !matches!(piece, Piece::Text(_)))
        .count();
    let mut out = String::new();
    let mut operands = operands.iter();
    loop {
        for piece in &pieces {
            match piece {
                Piece::Text(text) => out.push_str(&unescape(text, false)),
                Piece::Plain => out.push_str(operands.next().copied().unwrap_or("")),
                Piece::Escaped => {
                    out.push_str(&unescape(operands.next().copied().unwrap_or(""), true))
                }
            }
        }
        if takes == 0 || operands.as_slice().is_empty() {
            break;
        }
    }
    Some(out)
}

fn operand_targets(
    inspector: &Inspector<'_>,
    words: &[Word],
    args: &[Arg],
    env: &Env,
    value_flags: &[&str],
) -> Vec<Target> {
    let mut out = Vec::new();
    let mut index = 0;
    let mut options_done = false;
    while index < args.len() {
        let text = args[index].text.as_str();
        if !options_done && text == "--" {
            options_done = true;
        } else if !options_done && text.starts_with('-') && text.len() > 1 {
            if value_flags.contains(&text) {
                index += 1;
            }
        } else {
            out.extend(inspector.targets(&words[index], env));
        }
        index += 1;
    }
    out
}

/// How many leading arguments are options (and, when `assignments` is set, `NAME=value` words).
/// Stops after `--`.
fn skip_options(args: &[Arg], value_flags: &[&str], assignments: bool) -> usize {
    let mut index = 0;
    while index < args.len() {
        let text = args[index].text.as_str();
        if text == "--" {
            return index + 1;
        }
        let assignment = assignments
            && text
                .split_once('=')
                .is_some_and(|(name, _)| shell::is_name(name));
        if text.starts_with('-') && text.len() > 1 {
            index += if value_flags.contains(&text) { 2 } else { 1 };
        } else if text == "-" || assignment {
            index += 1;
        } else {
            break;
        }
    }
    index.min(args.len())
}

/// The arguments that are not options, with the values of well-known options left out.
fn positionals(args: &[Arg]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let text = args[index].text.as_str();
        if text.starts_with('-') && text.len() > 1 {
            if VALUE_FLAGS.contains(&text) {
                index += 1;
            }
        } else {
            out.push(text);
        }
        index += 1;
    }
    out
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

fn is_python(name: &str) -> bool {
    name == "python"
        || name
            .strip_prefix("python")
            .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.'))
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

/// The script or target name a task runner was asked to run.
fn script_name<'a>(name: &str, positional: &[&'a str]) -> Option<&'a str> {
    match name {
        "npm" => match positional {
            ["run" | "run-script", script, ..] => Some(*script),
            _ => None,
        },
        "pnpm" | "yarn" | "bun" => match positional {
            ["run", script, ..] => Some(*script),
            [first, ..] => Some(*first),
            [] => None,
        },
        "make" | "gmake" | "just" | "task" | "rake" | "invoke" => {
            positional.iter().copied().find(|target| deployish(target))
        }
        _ => None,
    }
}

/// Whether a script name says it publishes or deploys: `deploy`, `deploy:prod`, `publish-all`.
fn deployish(name: &str) -> bool {
    name.split([':', '_', '.', '-', '/'])
        .any(|part| part.eq_ignore_ascii_case("deploy") || part.eq_ignore_ascii_case("publish"))
}

/// `host:path` or `user@host:path`, but not a local path or a Windows drive.
fn is_remote_spec(text: &str) -> bool {
    if text.starts_with("rsync://") || text.starts_with("sftp://") || text.starts_with("scp://") {
        return true;
    }
    match text.split_once(':') {
        Some((host, _)) => {
            !host.is_empty()
                && host.len() > 1
                && !host.contains('/')
                && !host.starts_with('.')
                && !host.starts_with('-')
        }
        None => false,
    }
}

/// Whether the word is nothing but command substitutions: `"$(curl ..)"` or `<(curl ..)`.
fn pure_substitution(word: &Word) -> bool {
    let mut any = false;
    for seg in &word.segs {
        match seg {
            Seg::Subst(_) => any = true,
            Seg::Lit { text, .. } if text.trim().is_empty() => {}
            _ => return false,
        }
    }
    any
}

/// `mkfs`, `mkfs.<filesystem>`, `newfs`, `newfs_<filesystem>`. The filesystem has to be a real
/// one, so that a project script called `mkfs.sh` or `mkfs.py` is not taken for the system tool.
fn is_format_tool(name: &str) -> bool {
    const FILESYSTEMS: &[&str] = &[
        "ext2", "ext3", "ext4", "xfs", "btrfs", "vfat", "fat", "msdos", "ntfs", "exfat", "f2fs",
        "minix", "bfs", "cramfs", "jfs", "reiserfs", "hfs", "hfsplus", "apfs", "udf", "nilfs2",
        "erofs", "zfs",
    ];
    if name == "mkfs" || name == "newfs" {
        return true;
    }
    name.strip_prefix("mkfs.")
        .or_else(|| name.strip_prefix("newfs_"))
        .is_some_and(|filesystem| FILESYSTEMS.contains(&filesystem))
}

/// The name under `/dev`, for a path there.
fn device_name(path: &Path) -> Option<&str> {
    path.to_str()?.strip_prefix("/dev/")
}

fn is_disk(device: &str) -> bool {
    DISK_NAMES.iter().any(|(prefix, shape)| {
        let Some(rest) = device.strip_prefix(prefix) else {
            return false;
        };
        match shape {
            // `sda`, `sdb1`, `xvdf`: one or two letters, then an optional partition number.
            DiskShape::Letters => {
                let letters = rest.chars().take_while(|c| c.is_ascii_lowercase()).count();
                (1..=2).contains(&letters) && rest[letters..].chars().all(|c| c.is_ascii_digit())
            }
            // `disk2`, `nvme0n1`, `loop0`, `md0`: a number comes first.
            DiskShape::Numbered => rest.chars().next().is_some_and(|c| c.is_ascii_digit()),
            DiskShape::Any => !rest.is_empty(),
        }
    })
}

/// Whether text contains `DROP DATABASE|TABLE|SCHEMA`, `TRUNCATE TABLE`, or the MongoDB calls
/// that do the same.
fn destructive_sql(text: &str) -> bool {
    let lowered = text.to_lowercase();
    let words: Vec<&str> = lowered
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|word| !word.is_empty())
        .collect();
    let pair = |first: &str, seconds: &[&str]| {
        words
            .windows(2)
            .any(|window| window[0] == first && seconds.contains(&window[1]))
    };
    pair("drop", &["database", "table", "schema"])
        || pair("truncate", &["table"])
        || lowered.contains("dropdatabase(")
        || lowered.contains(".drop(")
}

/// Expand unquoted `{a,b}` lists. At most 64 results; past that, or when the word is too
/// tangled to expand within a fixed amount of work, the word is returned as it is.
fn expand_braces(chars: &[(char, bool)]) -> Vec<Vec<(char, bool)>> {
    let mut budget = 256usize;
    expand_braces_within(chars, &mut budget)
}

fn expand_braces_within(chars: &[(char, bool)], budget: &mut usize) -> Vec<Vec<(char, bool)>> {
    const LIMIT: usize = 64;
    let literal = || vec![chars.to_vec()];
    if *budget == 0 {
        return literal();
    }
    *budget -= 1;
    let Some(open) = chars.iter().position(|(c, live)| *live && *c == '{') else {
        return literal();
    };
    // Find the matching close and the top-level commas.
    let mut depth = 0usize;
    let mut commas = Vec::new();
    let mut close = None;
    for (index, (c, live)) in chars.iter().enumerate().skip(open) {
        if !*live {
            continue;
        }
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(index);
                    break;
                }
            }
            ',' if depth == 1 => commas.push(index),
            _ => {}
        }
    }
    let (Some(close), false) = (close, commas.is_empty()) else {
        // Not a list (`{}` as used by find and xargs, or an unclosed brace): keep it literally,
        // but still expand anything after it.
        let mut head = chars[..=open].to_vec();
        head[open].1 = false;
        return expand_braces_within(&chars[open + 1..], budget)
            .into_iter()
            .map(|tail| [head.clone(), tail].concat())
            .collect();
    };
    let mut bounds = vec![open];
    bounds.extend(commas);
    bounds.push(close);
    let mut out = Vec::new();
    for pair in bounds.windows(2) {
        let choice = &chars[pair[0] + 1..pair[1]];
        let variant: Vec<(char, bool)> = [&chars[..open], choice, &chars[close + 1..]].concat();
        for expanded in expand_braces_within(&variant, budget) {
            if out.len() >= LIMIT {
                return literal();
            }
            out.push(expanded);
        }
    }
    out
}

fn describe(name: &str, args: &[Arg]) -> String {
    let mut out = name.to_string();
    for arg in args {
        out.push(' ');
        if arg.exact {
            out.push_str(&arg.text);
        } else {
            out.push_str(&arg.text);
            out.push('…');
        }
    }
    clip(&out, 240)
}

fn describe_pipeline(pipeline: &Pipeline) -> String {
    let stage = |node: &Node| -> String {
        match node {
            Node::Simple(simple) => simple
                .words
                .iter()
                .map(|word| word.literal().unwrap_or_else(|| "…".to_string()))
                .collect::<Vec<_>>()
                .join(" "),
            Node::Group { .. } => "( … )".to_string(),
        }
    };
    let text = pipeline
        .stages
        .iter()
        .map(stage)
        .collect::<Vec<_>>()
        .join(" | ");
    clip(&text, 240)
}

fn clip(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests;
