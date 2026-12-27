//! Where words and file operands point, and what losing or overwriting a target would mean.

use super::braces::expand_braces;
use super::tables::{DISK_NAMES, DiskShape, SYSTEM_DIRS};
use super::{Arg, CommandClass, Env, Inspector, Target};
use crate::paths::{is_within, lexical_absolute, same_path};
use crate::shell::{Seg, Word};
use std::path::{Path, PathBuf};

impl Inspector<'_> {
    pub(super) fn resolve(&self, word: &Word, env: &Env) -> Arg {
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

    /// Where a file operand points. Brace lists such as `/{bin,etc}` give several targets.
    pub(super) fn targets(&self, word: &Word, env: &Env) -> Vec<Target> {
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

    /// A file whose old contents matter beyond the project's own working files: outside every
    /// root and temporary directory, inside a `.git` directory, or guarded.
    pub(super) fn important(&self, path: &Path) -> bool {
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

    /// What losing this target would mean, when it is too much to lose.
    pub(super) fn grave(&self, target: &Target) -> Option<String> {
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

    pub(super) fn system_dir(&self, path: &Path) -> bool {
        path == Path::new("/")
            || SYSTEM_DIRS
                .iter()
                .any(|dir| same_path(path, Path::new(dir), self.cx.case_insensitive))
    }

    /// Whether the target lies inside a temporary directory, where deleting is routine.
    pub(super) fn scratch(&self, target: &Target) -> bool {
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
    pub(super) fn note_writes(&mut self, targets: &[Target]) {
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
    pub(super) fn disk_write(&mut self, targets: &[Target], label: &str) {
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
}

pub(super) fn operand_targets(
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

/// The name under `/dev`, for a path there.
pub(super) fn device_name(path: &Path) -> Option<&str> {
    path.to_str()?.strip_prefix("/dev/")
}

pub(super) fn is_disk(device: &str) -> bool {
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
