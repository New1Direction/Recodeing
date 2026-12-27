//! What a `git` or `gh` command does: which ones lose work, which ones send commits to another
//! repository, and which command lines git runs itself.
//!
//! A push has many names: `git push`, the commands under it (`git send-pack`), those built on it
//! (`git subtree push`, `git lfs push`) and those of other systems (`git svn dcommit`). Each is
//! also a program of its own (`git-push`). Git runs the text given to `submodule foreach`,
//! `rebase --exec`, `bisect run`, `for-each-repo` and an alias set with `-c`, so that is read too.
//!
//! Limits: an alias saved in a config file is not seen, nor is a hook, nor a push by a program
//! that is not named here (`git annex sync`, `cargo release`, `make publish`). `gh pr create` can
//! offer to push the branch and counts as a change on GitHub, not as a push.

use super::arguments::{option_values, skip_options};
use super::rows::GH_WRITES;
use super::{Arg, CommandClass, Env, Inspector, StageInfo};
use crate::shell::Word;

/// Git's own options, before the subcommand, that take the next word as their value.
const OWN_VALUED: &[&str] = &[
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--super-prefix",
    "--config-env",
    "--attr-source",
];

/// Git commands that send commits to another repository, with the word after them that says so.
/// Without words, the command always does.
const SENDS: &[(&str, &[&str])] = &[
    ("push", &[]),
    ("send-pack", &[]),
    ("http-push", &[]),
    ("subtree", &["push"]),
    ("lfs", &["push"]),
    (
        "svn",
        &["dcommit", "set-tree", "commit-diff", "branch", "tag"],
    ),
    ("p4", &["submit"]),
];

/// Options of `git subtree` that take the next word as their value.
const SUBTREE_VALUED: &[&str] = &[
    "-P",
    "--prefix",
    "-b",
    "--branch",
    "-m",
    "--message",
    "--annotate",
    "--onto",
];

pub(super) const SENDS_COMMITS: &str =
    "it sends commits to a remote repository, where others will see them";
pub(super) const OVERWRITES_REMOTE: &str =
    "it pushes to a remote repository and may overwrite or delete history there";

/// Whether the git command `sub` with `args` sends commits away.
fn sends_commits(sub: &str, args: &[Arg]) -> bool {
    let Some((_, verbs)) = SENDS.iter().find(|(name, _)| *name == sub) else {
        return false;
    };
    let verb = args.get(skip_options(args, SUBTREE_VALUED, false));
    let named = verbs.is_empty() || verb.is_some_and(|verb| verbs.contains(&verb.text.as_str()));
    named && !is_dry_run(args)
}

/// Whether the options of a push say that nothing is to be sent. The last one counts, and the
/// value of `-o` is not an option, whatever it looks like.
fn is_dry_run(args: &[Arg]) -> bool {
    let mut dry = false;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        index += 1;
        let text = arg.text.as_str();
        match text {
            "--" => break,
            "--dry-run" => dry = true,
            "--push-option" => index += 1,
            // Git takes a long option by its first letters as well.
            _ if text.starts_with("--no-d") => dry = false,
            _ if text.starts_with("--") => {}
            _ if text.starts_with('-') => {
                let (flags, value) = match text.split_once('o') {
                    Some((flags, value)) => (flags, Some(value)),
                    None => (text, None),
                };
                dry |= flags.contains('n');
                index += usize::from(value == Some(""));
            }
            _ => {}
        }
    }
    dry
}

/// What `-c alias.NAME=..` makes of the subcommand `name`.
fn alias<'a>(settings: &[&'a Arg], name: &str) -> Option<&'a str> {
    settings.iter().rev().find_map(|setting| {
        let (key, value) = setting.text.split_once('=')?;
        let (section, key) = key.split_once('.')?;
        (section.eq_ignore_ascii_case("alias") && key.eq_ignore_ascii_case(name)).then_some(value)
    })
}

impl Inspector<'_> {
    /// `git` and the arguments after it.
    pub(super) fn git(
        &mut self,
        words: &[Word],
        args: &[Arg],
        env: &Env,
        depth: usize,
        label: &str,
    ) {
        // Step over git's own options to reach the subcommand.
        let mut settings = Vec::new();
        let mut index = 0;
        while let Some(arg) = args.get(index)
            && arg.text.starts_with('-')
        {
            if arg.text == "-c" {
                settings.extend(args.get(index + 1));
            }
            index += if OWN_VALUED.contains(&arg.text.as_str()) {
                2
            } else {
                1
            };
        }
        let Some(sub) = args.get(index) else { return };
        let (words, args) = (&words[index + 1..], &args[index + 1..]);
        if let Some(meaning) = alias(&settings, &sub.text) {
            self.git_alias(meaning, words, args, env, depth);
        }
        self.git_subcommand(&sub.text, words, args, env, depth, label);
    }

    /// An alias stands for git arguments, or after a `!` for a shell command.
    fn git_alias(&mut self, meaning: &str, words: &[Word], args: &[Arg], env: &Env, depth: usize) {
        if let Some(line) = meaning.strip_prefix('!') {
            let line = Arg {
                text: line.to_string(),
                exact: true,
            };
            let line: Vec<Arg> = std::iter::once(line).chain(args.iter().cloned()).collect();
            self.nested(&line, env, depth);
            return;
        }
        let git = ["git"].into_iter().chain(meaning.split_whitespace());
        let line: Vec<Word> = git.map(Word::plain).chain(words.iter().cloned()).collect();
        self.git_runs(&line, env, depth);
    }

    /// A git subcommand and what follows it. `git-push x` is `git push x`.
    pub(super) fn git_subcommand(
        &mut self,
        sub: &str,
        words: &[Word],
        rest: &[Arg],
        env: &Env,
        depth: usize,
        label: &str,
    ) {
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
        match sub {
            _ if sends_commits(sub, rest) => {
                let forced = has("--force")
                    || has("--force-with-lease")
                    || short('f')
                    || has("--mirror")
                    || has("--delete")
                    || operands.iter().any(|operand| operand.starts_with('+'));
                let reason = if forced {
                    OVERWRITES_REMOTE
                } else {
                    SENDS_COMMITS
                };
                self.find(CommandClass::Outward, "git", reason, label);
            }
            "send-email" => self.find(
                CommandClass::Outward,
                "git",
                "it emails patches to other people",
                label,
            ),
            "submodule" | "bisect" | "for-each-repo" | "rebase" => {
                self.git_hands_on(sub, words, rest, env, depth);
            }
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

    /// The git commands that run another command line, once for each submodule, commit or
    /// repository.
    fn git_hands_on(&mut self, sub: &str, words: &[Word], args: &[Arg], env: &Env, depth: usize) {
        let valued: &[&str] = if sub == "for-each-repo" {
            &["--config"]
        } else {
            &[]
        };
        let first = skip_options(args, valued, false);
        let verb = args.get(first).map(|arg| arg.text.as_str());
        match (sub, verb) {
            ("rebase", _) => {
                for line in option_values(words, args, 'x', &["--exec"], "sXC") {
                    self.git_runs(&[line], env, depth);
                }
            }
            ("submodule", Some("foreach")) => {
                let start = first + 1 + skip_options(&args[first + 1..], &[], false);
                self.git_runs(&words[start..], env, depth);
            }
            ("bisect", Some("run")) => self.git_runs(&words[first + 1..], env, depth),
            ("for-each-repo", Some(_)) => {
                let git = std::iter::once(Word::plain("git"));
                let line: Vec<Word> = git.chain(words[first..].iter().cloned()).collect();
                self.git_runs(&line, env, depth);
            }
            _ => {}
        }
    }

    /// What git runs, in a directory that is not known here: one text for the shell, or a program
    /// and its arguments.
    fn git_runs(&mut self, words: &[Word], env: &Env, depth: usize) {
        let mut env = Env {
            cwd: None,
            ..self.fork(env)
        };
        let Some(first) = words.first().map(|word| self.resolve(word, &env)) else {
            return;
        };
        if words.len() == 1 || first.text.contains(char::is_whitespace) {
            let args: Vec<Arg> = words.iter().map(|word| self.resolve(word, &env)).collect();
            self.nested(&args, &env, depth);
            return;
        }
        let mut info = StageInfo::default();
        self.run(words, &mut env, depth + 1, None, &mut info, false);
    }

    pub(super) fn gh(&mut self, args: &[Arg], positional: &[&str], label: &str) {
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
        if (group, verb) == ("repo", "create") && args.iter().any(|arg| arg.text == "--push") {
            self.find(CommandClass::Outward, "git", SENDS_COMMITS, label);
        }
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
