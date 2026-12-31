//! A command that asks to run outside the sandbox.
//!
//! The sandbox (the booth) confines commands: no network unless the person turned it on, and
//! writes only under the project. A command that needs more can ask to leave it. That is always
//! a question for the person: no mode and no rule answers it for them. They can allow the one
//! command, or say "always allow `gh` outside the sandbox", after which later `gh` commands
//! leave without a question.
//!
//! Most commands that ask want the network and nothing else. Where the caller says that it would count, the
//! person can answer "allow the network in this folder" instead: the command then stays in the sandbox, with
//! the network on, and so do later ones. The caller does that and keeps the answer; nothing is remembered here.
//!
//! What "always" covers is decided here by reading the command line with [`crate::shell`]:
//!
//! - Every command in the line must be a plainly named program (`gh`, not `./gh`, `$TOOL` or
//!   `PATH=/x gh`), joined only by `|`, `&&`, `||`, `;` or `&`.
//! - Each program must be one the person allowed, or one of a few that ride along: `cd`, `echo`,
//!   `pwd`, `true` anywhere, and after a pipe `cat`, `head`, `tail`, `sort`, `uniq`, `wc` and a
//!   few more, with only the arguments that cannot name a file or a program (`head -20`,
//!   `wc -l`, `sort -u`). Any other filter (`grep`, `jq`) is a program the person allows by name.
//! - Nothing in the line may make the shell run something else: no `$( .. )`, backticks or
//!   `( .. )` groups.
//! - The shell opens no file for the line: a redirect may copy a descriptor (`2>&1`) or go to
//!   or from `/dev/null`, and nothing else. No output file, no input file, no here-document.
//!
//! Anything else is asked about again; "allow once" is always there.
//!
//! # Limits
//!
//! - An allowed program is trusted with any arguments. `gh` allowed outside the sandbox can
//!   upload a file as well as list pull requests. The other stages of the gate still apply.
//! - Programs are told apart by name. Which file that name runs is the shell's business.
//!   It is also trusted with whatever it runs itself: `git` runs hooks and aliases, `npm` runs
//!   the project's scripts, `make` runs the Makefile.
//! - `for` and `case` are never covered: their keywords read as programs nobody allowed. `if`
//!   and `while` are covered when every command inside them is.
//! - Shells, interpreters, wrappers and launchers that run whatever they are given (`bash`,
//!   `python3`, `env`, `sudo`, `xargs`, `npx`, `open` and the like), and the shell's own
//!   builtins, are never offered for "always" and never count as allowed, whatever a saved
//!   list says.
//! - The gate does not know whether a sandbox is on. It acts on
//!   [`recode_core::CallFacts::outside_sandbox`], which the caller sets only when the command
//!   would otherwise run confined.

use crate::approvals::CommandKey;
use crate::gate::Gate;
use crate::shell::{Node, RedirOp, Redirect, Simple, Word, parse};
use recode_core::CallFacts;
use std::path::Path;

/// The answer that keeps a command in the sandbox and turns the network on for the commands of the folder.
pub const OPTION_ALLOW_NETWORK: &str = "Allow the network in this folder";

/// The tape event of the question.
pub(crate) const ASK_EVENT: &str = "sandbox.leave";
/// The tape event when a remembered program answered the question.
pub(crate) const APPROVAL_EVENT: &str = "approval.outside_sandbox";
/// Why the person is asked, finishing "you are being asked because ...".
pub(crate) const ASK_TEXT: &str = "it asks to run outside the sandbox, where it can use the network and reach files outside the project";

const OPTION_PREFIX: &str = "Always allow ";
const OPTION_SUFFIX: &str = " outside the sandbox";
const MAX_PROGRAM_NAME: usize = 64;

/// The answer that lets every later command of `program` leave the sandbox.
pub fn option_allow_outside_sandbox(program: &str) -> String {
    format!("{OPTION_PREFIX}{program}{OPTION_SUFFIX}")
}

/// The program an "always allow outside the sandbox" answer names, when `option` is one.
pub fn outside_sandbox_option_program(option: &str) -> Option<&str> {
    option
        .strip_prefix(OPTION_PREFIX)?
        .strip_suffix(OPTION_SUFFIX)
        .filter(|program| is_program_name(program))
}

/// What the gate does with a command that asks to leave the sandbox.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Leaving {
    /// Programs the person already allowed cover the whole line.
    Covered,
    /// Ask the person. `program` is the program "always" may be offered for: the first in the
    /// line that is not allowed yet and may be.
    Ask { program: Option<String> },
}

/// Rule on a command line, given the programs the person allowed outside the sandbox.
pub(crate) fn judge(command: Option<&str>, allowed: &[String]) -> Leaving {
    let Some(programs) = command.and_then(plain_programs) else {
        return Leaving::Ask { program: None };
    };
    let is_allowed =
        |program: &Program| allowed.contains(&program.name) && !runs_anything(&program.name);
    let mut open = programs
        .iter()
        .filter(|program| !is_allowed(program) && !program.rides_along)
        .peekable();
    if open.peek().is_none() && programs.iter().any(is_allowed) {
        return Leaving::Covered;
    }
    // "Always" is offered for one program at a time: the first in the line that is not allowed
    // yet and can be. A second one is offered the next time the line comes up.
    Leaving::Ask {
        program: open
            .find(|program| may_always_leave(&program.name))
            .map(|program| program.name.clone()),
    }
}

impl Gate {
    /// Whether the person already said that this command may run outside the sandbox: its programs for good, or
    /// this exact command for the rest of the take. `root` is where it runs when it names no folder.
    pub fn may_leave_sandbox(&self, tool: &str, facts: &CallFacts, root: &Path) -> bool {
        let Some(command) = &facts.command else {
            return false;
        };
        let approvals = self.approvals();
        let key = CommandKey {
            tool: tool.to_string(),
            command: command.clone(),
            cwd: Some(facts.command_cwd.as_deref().unwrap_or(root).to_path_buf()),
        };
        approvals.has_outside_sandbox_command(&key)
            || judge(Some(command), &approvals.outside_sandbox_programs()) == Leaving::Covered
    }
}

/// What to tell the model when the question cannot be put to anyone. `offers_network` is as in
/// [`crate::GateRequest`].
pub(crate) fn nobody_to_ask(tool: &str, offers_network: bool) -> String {
    let network = match offers_network {
        true => {
            ", or, if the network is all it needs, run `recode access network on` in this folder"
        }
        false => "",
    };
    format!(
        "`{tool}` did not run. Running a command outside the sandbox needs the person's approval, and nobody can be asked in this session. If the command can work inside the sandbox, send it again without `outside_sandbox`. Otherwise carry on without it and say in your answer that this step needs the person: they can approve it in an interactive session, or allow the program outside the sandbox{network}."
    )
}

/// One command of a plain line.
struct Program {
    name: String,
    /// It needs no approval of its own where it stands.
    rides_along: bool,
}

/// The programs of a line made only of plainly named commands, or `None` when the line has
/// anything this module does not vouch for.
fn plain_programs(command: &str) -> Option<Vec<Program>> {
    let script = parse(command);
    if script.fork_bomb || script.pipelines.is_empty() {
        return None;
    }
    let mut programs = Vec::new();
    for pipeline in &script.pipelines {
        for (position, stage) in pipeline.stages.iter().enumerate() {
            let Node::Simple(simple) = stage else {
                return None;
            };
            programs.push(plain_program(simple, position > 0)?);
        }
    }
    Some(programs)
}

fn plain_program(simple: &Simple, after_pipe: bool) -> Option<Program> {
    if !simple.assigns.is_empty() || !simple.words.iter().all(runs_nothing) {
        return None;
    }
    if !simple.redirects.iter().all(opens_no_file) {
        return None;
    }
    let (name, arguments) = simple.words.split_first()?;
    let name = name.literal().filter(|name| is_program_name(name))?;
    let rides_along =
        BUILTINS.contains(&name.as_str()) || (after_pipe && reads_only_its_input(&name, arguments));
    Some(Program { name, rides_along })
}

/// The word holds nothing the shell would run, and nothing this reader cannot read.
fn runs_nothing(word: &Word) -> bool {
    word.segs.iter().all(|seg| {
        !matches!(
            seg,
            crate::shell::Seg::Subst(_) | crate::shell::Seg::Opaque(_)
        )
    })
}

/// Whether a text filter after a pipe can only read what is piped to it: its arguments are among
/// the few that cannot name a file or a program. `sort -o out`, `uniq - out`, `cat notes` and
/// `rg --pre sh` are not.
fn reads_only_its_input(name: &str, arguments: &[Word]) -> bool {
    let Some(arguments) = arguments
        .iter()
        .map(Word::literal)
        .collect::<Option<Vec<String>>>()
    else {
        return false;
    };
    let flags_from = |letters: &str| {
        arguments
            .iter()
            .all(|argument| is_flag_cluster(argument, letters))
    };
    match name {
        "cat" | "column" | "nl" | "rev" | "tac" => arguments.is_empty(),
        "head" | "tail" => only_counts(&arguments),
        "sort" => flags_from("bdfhnruV"),
        "uniq" => flags_from("cdiu"),
        "wc" => flags_from("clmw"),
        _ => false,
    }
}

/// `-rn`: a dash and letters, all of them from `letters`.
fn is_flag_cluster(argument: &str, letters: &str) -> bool {
    argument
        .strip_prefix('-')
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| letters.contains(c)))
}

/// `-20`, `-n 20`, `-n20`, `-c 100`, `-n +3`: how much to show, and nothing else.
fn only_counts(arguments: &[String]) -> bool {
    let is_digits = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    let is_count = |text: &str| is_digits(text.strip_prefix('+').unwrap_or(text));
    let mut rest = arguments.iter().map(String::as_str);
    while let Some(argument) = rest.next() {
        let Some(flag) = argument.strip_prefix('-') else {
            return false;
        };
        let counted = match flag.strip_prefix(['n', 'c']) {
            Some("") => rest.next().is_some_and(is_count),
            Some(value) => is_count(value),
            None => is_digits(flag),
        };
        if !counted {
            return false;
        }
    }
    true
}

/// Whether the shell opens no file for this redirect: it copies or closes a descriptor (`2>&1`,
/// `>&2`, `>&-`), or goes to or from `/dev/null`. A relative output file is only as safe as the
/// folder the line is in by then and the links in it, and an input file or here-document hands
/// a filter something to read that the person never saw named.
fn opens_no_file(redirect: &Redirect) -> bool {
    let Some(target) = redirect.target.literal() else {
        return false;
    };
    match redirect.op {
        RedirOp::Dup => target == "-" || target.chars().all(|c| c.is_ascii_digit()),
        RedirOp::Out | RedirOp::Append | RedirOp::OutBoth | RedirOp::AppendBoth | RedirOp::In => {
            target == "/dev/null"
        }
        RedirOp::ReadWrite | RedirOp::HereDoc | RedirOp::HereString => false,
    }
}

/// A bare program name: no path, nothing a shell would expand, safe to show in an option.
pub fn is_program_name(text: &str) -> bool {
    text.len() <= MAX_PROGRAM_NAME
        && text.starts_with(|c: char| c.is_ascii_alphanumeric())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

/// Whether "always allow outside the sandbox" may be offered for, or kept for, this name.
pub fn may_always_leave(program: &str) -> bool {
    is_program_name(program) && !runs_anything(program)
}

/// Shell builtins that change nothing outside the shell. They ride along anywhere.
const BUILTINS: &[&str] = &["cd", "echo", "pwd", "true"];

/// Names that say nothing about what will run: shells, interpreters, wrappers, launchers, and the
/// shell's own keywords and builtins. Never offered for "always", and never counted as allowed.
const RUNS_ANYTHING: &[&str] = &[
    "Rscript",
    "alias",
    "arch",
    "ash",
    "at",
    "awk",
    "bash",
    "batch",
    "bind",
    "builtin",
    "bun",
    "bunx",
    "busybox",
    "caffeinate",
    "case",
    "chroot",
    "command",
    "compgen",
    "complete",
    "coproc",
    "crontab",
    "csh",
    "dash",
    "declare",
    "deno",
    "do",
    "doas",
    "done",
    "dotnet",
    "dtruss",
    "elif",
    "else",
    "enable",
    "entr",
    "env",
    "esac",
    "eval",
    "exec",
    "expect",
    "export",
    "fakeroot",
    "fc",
    "fi",
    "find",
    "fish",
    "flock",
    "for",
    "function",
    "gawk",
    "getopts",
    "gtimeout",
    "hash",
    "history",
    "if",
    "in",
    "ionice",
    "irb",
    "java",
    "julia",
    "ksh",
    "launchctl",
    "let",
    "local",
    "ltrace",
    "lua",
    "mapfile",
    "nice",
    "node",
    "nodejs",
    "nohup",
    "npx",
    "open",
    "osascript",
    "parallel",
    "perl",
    "php",
    "pipx",
    "pnpx",
    "printf",
    "pwsh",
    "read",
    "readarray",
    "readonly",
    "rlwrap",
    "runuser",
    "sandbox-exec",
    "screen",
    "script",
    "sed",
    "select",
    "set",
    "setpriv",
    "setsid",
    "sh",
    "shopt",
    "source",
    "ssh-agent",
    "stdbuf",
    "strace",
    "su",
    "sudo",
    "systemd-run",
    "taskpolicy",
    "tclsh",
    "tcsh",
    "test",
    "then",
    "time",
    "timeout",
    "tmux",
    "trap",
    "ts-node",
    "tsx",
    "type",
    "typeset",
    "ulimit",
    "umask",
    "unalias",
    "unset",
    "unshare",
    "until",
    "uvx",
    "wait",
    "watch",
    "while",
    "xargs",
    "xdg-open",
    "zsh",
];

/// Interpreters that come with a version in the name, such as `python3.12`.
const RUNS_ANYTHING_PREFIXES: &[&str] = &["python", "pypy", "ruby", "perl", "php", "lua", "node"];

fn runs_anything(program: &str) -> bool {
    RUNS_ANYTHING.contains(&program)
        || RUNS_ANYTHING_PREFIXES.iter().any(|prefix| {
            program
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    fn covered(command: &str, names: &[&str]) -> bool {
        judge(Some(command), &allowed(names)) == Leaving::Covered
    }

    #[test]
    fn output_may_go_nowhere_but_dev_null_and_the_shell_opens_no_file() {
        for command in [
            "gh pr list > /dev/null 2>&1",
            "gh pr list 2>/dev/null | head -3",
            "gh pr list 2>&1 | wc -l",
            "gh pr list >&2",
        ] {
            assert!(covered(command, &["gh"]), "{command}");
        }
        for command in [
            // A relative name is only as safe as the folder and the links in it.
            "gh pr list > prs.txt",
            "gh pr list >> out/prs.txt",
            "cd ~ && gh pr list > .zshrc",
            // The shell would open the file, for a program that was only meant to filter.
            "gh api --input - < body.json",
            "gh pr list | cat < ~/.aws/credentials",
            "gh api --input - <<< data",
            // A here-document: how its end marker is quoted decides whether its body runs.
            "gh api --input - <<'EOF'\n$(not run)\nEOF",
            "gh api --input - <<EO\\\nF\n$(touch x)\nEOF",
            "gh pr list > /etc/prs.txt",
            "gh pr list > ~/.zshrc",
            "gh pr list >> ../../prs.txt",
            "gh pr list > \"$HOME/.zshrc\"",
            "gh pr list >& /tmp/out",
            "gh pr list | sort -o /tmp/out",
            "gh pr list | uniq - ~/.zshrc",
            "gh pr list | grep -f ~/.ssh/config",
            "gh pr list | tee /tmp/out",
        ] {
            assert!(!covered(command, &["gh"]), "{command}");
        }
    }

    #[test]
    fn a_filter_rides_along_only_with_arguments_that_cannot_name_a_file_or_a_program() {
        for command in [
            "gh pr list | head -20",
            "gh pr list | head -n 20",
            "gh pr list | tail -n +3",
            "gh pr list | tail -c 100",
            "gh pr list | wc -l",
            "gh pr list | sort -u | uniq -c",
            "gh pr list | sort -rn",
            "gh pr list | cat",
            "gh pr list | tac | nl",
        ] {
            assert!(covered(command, &["gh"]), "{command}");
        }
        for command in [
            // Runs a program on every file.
            "gh pr list | rg --pre sh .",
            "gh pr list | sort --compress-program=sh",
            // Writes a file.
            "gh pr list | sort -o out",
            "gh pr list | sort -oout",
            "gh pr list | uniq - out",
            "gh pr list | tee out",
            // Reads a file, which a name without a slash can be too.
            "gh pr list | cat id_rsa",
            "gh pr list | head notes",
            "gh pr list | wc -l notes",
            "gh pr list | grep -r secret ..",
            // A count with nothing to count.
            "gh pr list | head -n",
            // Not on the short list: the person allows these by name.
            "gh pr list | grep draft",
            "gh api repos/o/r | jq -n env",
        ] {
            assert!(!covered(command, &["gh"]), "{command}");
        }
    }

    #[test]
    fn a_name_that_runs_anything_does_not_count_as_allowed() {
        assert!(!covered("bash -c 'gh pr list'", &["bash"]));
        assert!(!covered("env gh pr list", &["env", "gh"]));
        assert!(covered("gh pr list", &["bash", "gh"]));
    }

    #[test]
    fn runners_wrappers_and_shell_builtins_are_not_offered() {
        for program in [
            "npx",
            "bunx",
            "uvx",
            "pipx",
            "tsx",
            "ts-node",
            "arch",
            "gtimeout",
            "rlwrap",
            "strace",
            "sandbox-exec",
            "let",
            "declare",
            "printf",
            "alias",
            "read",
            "mapfile",
        ] {
            assert!(runs_anything(program), "{program}");
            assert_eq!(
                judge(Some(&format!("{program} x")), &[]),
                Leaving::Ask { program: None },
                "{program}"
            );
        }
        // Ordinary tools are offered. Allowing one trusts it with any arguments and with what
        // it runs itself (hooks, scripts, recipes).
        for program in [
            "gh", "git", "npm", "cargo", "make", "docker", "curl", "jq", "grep",
        ] {
            assert!(may_always_leave(program), "{program}");
        }
    }

    #[test]
    fn a_while_or_if_around_allowed_programs_is_covered_and_a_for_loop_is_not() {
        assert!(covered("while true; do gh pr checks; done", &["gh"]));
        assert!(covered("if gh pr view 7; then gh pr merge 7; fi", &["gh"]));
        assert!(!covered("for n in 1 2; do gh pr view $n; done", &["gh"]));
        assert!(!covered("while read n; do gh pr view $n; done", &["gh"]));
    }

    #[test]
    fn a_line_with_only_ride_along_commands_is_still_asked_about() {
        assert_eq!(
            judge(Some("cd docs && echo hi"), &allowed(&["gh"])),
            Leaving::Ask { program: None }
        );
    }

    #[test]
    fn versioned_interpreters_are_not_offered() {
        for program in ["python3.12", "ruby3.3", "node22", "perl5"] {
            assert!(runs_anything(program), "{program}");
        }
        for program in ["gh", "nodemon", "pythonista", "rubyfmt"] {
            assert!(!runs_anything(program), "{program}");
        }
    }

    #[test]
    fn no_command_means_nothing_is_covered_or_offered() {
        assert_eq!(
            judge(None, &allowed(&["gh"])),
            Leaving::Ask { program: None }
        );
        assert_eq!(
            judge(Some(""), &allowed(&["gh"])),
            Leaving::Ask { program: None }
        );
    }
}
