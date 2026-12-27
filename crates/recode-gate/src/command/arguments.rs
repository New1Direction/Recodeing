//! Reading the name and the arguments of a command: options, operands and what they look like.

use super::Arg;
use super::tables::VALUE_FLAGS;
use crate::shell::{self, Seg, Word};

/// A word that is one piece of quoted text: no patterns, no expansions.
pub(super) fn quoted_word(text: &str) -> Word {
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
pub(super) fn option_values(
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

/// How many leading arguments are options (and, when `assignments` is set, `NAME=value` words).
/// Stops after `--`.
pub(super) fn skip_options(args: &[Arg], value_flags: &[&str], assignments: bool) -> usize {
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
pub(super) fn positionals(args: &[Arg]) -> Vec<&str> {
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

pub(super) fn is_python(name: &str) -> bool {
    name == "python"
        || name
            .strip_prefix("python")
            .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

/// The script or target name a task runner was asked to run.
pub(super) fn script_name<'a>(name: &str, positional: &[&'a str]) -> Option<&'a str> {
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
pub(super) fn deployish(name: &str) -> bool {
    name.split([':', '_', '.', '-', '/'])
        .any(|part| part.eq_ignore_ascii_case("deploy") || part.eq_ignore_ascii_case("publish"))
}

/// `host:path` or `user@host:path`, but not a local path or a Windows drive.
pub(super) fn is_remote_spec(text: &str) -> bool {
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
pub(super) fn pure_substitution(word: &Word) -> bool {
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
pub(super) fn is_format_tool(name: &str) -> bool {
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

/// Whether text contains `DROP DATABASE|TABLE|SCHEMA`, `TRUNCATE TABLE`, or the MongoDB calls
/// that do the same.
pub(super) fn destructive_sql(text: &str) -> bool {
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
