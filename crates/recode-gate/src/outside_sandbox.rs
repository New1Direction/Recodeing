//! A command that asks to run outside the sandbox.
//!
//! The sandbox (the booth) confines commands: no network unless the person turned it on, and
//! writes only under the project. A command that needs more can ask to leave it. That is always
//! a question for the person: no mode and no rule answers it for them. They can allow the one
//! command, or say "always allow `gh` outside the sandbox", after which later `gh` commands
//! leave without a question.
//!
//! What "always" covers is decided here by reading the command line with [`crate::shell`]:
//!
//! - Every command in the line must be a plainly named program (`gh`, not `./gh`, `$TOOL` or
//!   `PATH=/x gh`), joined only by `|`, `&&`, `||`, `;` or `&`.
//! - Each program must be one the person allowed, or one of a few that ride along: `cd`, `echo`,
//!   `pwd`, `true` anywhere, and text filters such as `head`, `grep` and `jq` after a pipe when
//!   none of their arguments is a path.
//! - Nothing in the line may make the shell run something else: no `$( .. )`, backticks,
//!   `( .. )` groups, or expanding here-documents. Output may be redirected only to `/dev/null`
//!   or to a relative path that does not climb out with `..`.
//!
//! Anything else is asked about again; "allow once" is always there.
//!
//! # Limits
//!
//! - An allowed program is trusted with any arguments. `gh` allowed outside the sandbox can
//!   upload a file as well as list pull requests. The other stages of the gate still apply.
//! - Programs are told apart by name. Which file that name runs is the shell's business.
//! - Loops and conditionals (`for`, `if`, `while`) are never covered: their keywords read as
//!   programs nobody allowed.
//! - Shells, interpreters and wrappers that run whatever they are given (`bash`, `python3`,
//!   `env`, `sudo`, `xargs` and the like) are never offered for "always".
//! - The gate does not know whether a sandbox is on. It acts on
//!   [`recode_core::CallFacts::outside_sandbox`], which the caller sets only when the command
//!   would otherwise run confined.

use crate::shell::{Node, RedirOp, Redirect, Simple, Word, parse, substitutions_in};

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
    /// Ask the person. `program` is the one program "always" may be offered for.
    Ask { program: Option<String> },
}

/// Rule on a command line, given the programs the person allowed outside the sandbox.
pub(crate) fn judge(command: Option<&str>, allowed: &[String]) -> Leaving {
    let Some(programs) = command.and_then(plain_programs) else {
        return Leaving::Ask { program: None };
    };
    let is_allowed = |program: &Program| allowed.iter().any(|name| *name == program.name);
    let mut open: Vec<&str> = programs
        .iter()
        .filter(|program| !is_allowed(program) && !program.rides_along)
        .map(|program| program.name.as_str())
        .collect();
    open.sort_unstable();
    open.dedup();
    match open.as_slice() {
        [] if programs.iter().any(is_allowed) => Leaving::Covered,
        [program] if !runs_anything(program) => Leaving::Ask {
            program: Some((*program).to_string()),
        },
        _ => Leaving::Ask { program: None },
    }
}

/// What to tell the model when the question cannot be put to anyone.
pub(crate) fn nobody_to_ask(tool: &str) -> String {
    format!(
        "`{tool}` did not run. Running a command outside the sandbox needs the person's approval, and nobody can be asked in this session. If the command can work inside the sandbox, send it again without `outside_sandbox`. Otherwise carry on without it and say in your answer that this step needs the person: they can approve it in an interactive session, or allow the program outside the sandbox."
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
    if !simple.redirects.iter().all(redirect_stays_put) {
        return None;
    }
    let (name, arguments) = simple.words.split_first()?;
    let name = name.literal().filter(|name| is_program_name(name))?;
    let rides_along = BUILTINS.contains(&name.as_str())
        || (after_pipe && FILTERS.contains(&name.as_str()) && arguments.iter().all(is_not_a_path));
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

/// A filter's argument that cannot name a file outside the working directory.
fn is_not_a_path(word: &Word) -> bool {
    word.literal()
        .is_some_and(|text| !text.contains('/') && !text.starts_with('~'))
}

fn redirect_stays_put(redirect: &Redirect) -> bool {
    if !runs_nothing(&redirect.target) {
        return false;
    }
    if let Some(heredoc) = &redirect.heredoc
        && !heredoc.quoted
        && !substitutions_in(&heredoc.body).is_empty()
    {
        return false;
    }
    let Some(target) = redirect.target.literal() else {
        // An input whose name is a variable: the program could open that file itself.
        return !writes_a_file(redirect, None);
    };
    !writes_a_file(redirect, Some(&target))
        || target == "/dev/null"
        || (!target.starts_with('/')
            && !target.starts_with('~')
            && !target.split('/').any(|part| part == ".."))
}

/// Whether the redirect creates or changes a file. `>&2` and `2>&1` copy a descriptor; `>&name`
/// writes `name`.
fn writes_a_file(redirect: &Redirect, target: Option<&str>) -> bool {
    match redirect.op {
        RedirOp::Dup => {
            !target.is_some_and(|text| text == "-" || text.chars().all(|c| c.is_ascii_digit()))
        }
        op => op.writes(),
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

/// Shell builtins that change nothing outside the shell. They ride along anywhere.
const BUILTINS: &[&str] = &["cd", "echo", "pwd", "true"];

/// Text filters. After a pipe, with no path among their arguments, they ride along.
const FILTERS: &[&str] = &[
    "cat", "column", "cut", "egrep", "fgrep", "fold", "grep", "head", "jq", "nl", "rev", "rg",
    "sort", "tac", "tail", "tr", "uniq", "wc",
];

/// Names that say nothing about what will run: shells, interpreters, wrappers, and the shell's
/// own keywords. Never offered for "always".
const RUNS_ANYTHING: &[&str] = &[
    "ash",
    "awk",
    "bash",
    "builtin",
    "bun",
    "busybox",
    "caffeinate",
    "case",
    "chroot",
    "command",
    "coproc",
    "csh",
    "dash",
    "deno",
    "do",
    "doas",
    "done",
    "elif",
    "else",
    "env",
    "esac",
    "eval",
    "exec",
    "expect",
    "export",
    "fi",
    "find",
    "fish",
    "flock",
    "for",
    "function",
    "gawk",
    "if",
    "in",
    "ionice",
    "ksh",
    "lua",
    "nice",
    "node",
    "nodejs",
    "nohup",
    "osascript",
    "parallel",
    "perl",
    "php",
    "pwsh",
    "script",
    "sed",
    "select",
    "setsid",
    "sh",
    "source",
    "stdbuf",
    "su",
    "sudo",
    "tclsh",
    "tcsh",
    "then",
    "time",
    "timeout",
    "trap",
    "unshare",
    "until",
    "watch",
    "while",
    "xargs",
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
    fn output_may_go_only_to_the_working_directory_or_nowhere() {
        for command in [
            "gh pr list > prs.txt",
            "gh pr list >> out/prs.txt",
            "gh pr list > /dev/null 2>&1",
            "gh pr list 2>/dev/null | head -3",
            "gh api --input - < body.json",
            "gh api --input - <<'EOF'\n$(not run)\nEOF",
        ] {
            assert!(covered(command, &["gh"]), "{command}");
        }
        for command in [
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
