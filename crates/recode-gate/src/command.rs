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
//! common tools and are not complete. A line whose variables grow without end (`a=$a$a`, repeated)
//! is followed only so far, and is `catastrophic` because nobody can say what it would do. At most
//! [`MAX_FINDINGS`] findings are kept for one line;
//! the most severe is always among them, and a line that had more is marked uncertain.

use describe::clip;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

mod arguments;
mod braces;
mod classify;
mod delete;
mod describe;
mod dev_allowlist;
mod expansion;
mod git;
mod operand_paths;
mod placed;
mod printed;
mod reading;
mod rows;
mod tables;
mod targets;
mod wrappers;

pub use dev_allowlist::is_safe_dev_command;
pub use operand_paths::command_operand_paths;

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
    /// Whether a path exists. Used to tell overwriting a file from creating one, and, with `/.` at its end,
    /// a folder from a file.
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
        expanded: Cell::new(0),
    };
    let mut env = Env {
        vars: HashMap::new(),
        cwd: cx.cwd.map(Path::to_path_buf),
    };
    inspector.script(command, &mut env, 0);
    inspector.refuse_unread_growth(command);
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

/// Whether `report` has a finding of commits sent to a remote repository: a `git push` that is not
/// a dry run, the same under another name ([`git`]), `hg push` or `jj git push`.
pub fn report_contains_git_push(report: &CommandReport) -> bool {
    report.findings.iter().any(|finding| {
        finding.class == CommandClass::Outward
            && [git::SENDS_COMMITS, git::OVERWRITES_REMOTE].contains(&finding.reason.as_str())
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
    /// How many characters of variables were written out or copied so far: see [`expansion`].
    expanded: Cell<usize>,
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
}

#[cfg(test)]
mod tests;
