//! Whether Git ignores a folder. Only asked for folders with a name that output has, such as `target`,
//! because a person's own files can lie in one too.
//!
//! It reads rule files and runs no program: each `.gitignore` from the repository's folder down, the
//! repository's `.git/info/exclude`, and the person's own list for all repositories, which is the only
//! file outside the project. A rule file that cannot be read or understood, or that is a link, means
//! that the folder is not ignored: rather too much is looked at than a change passed over.
//!
//! # Limits
//!
//! - Only a repository in the project counts. When the project is a folder inside a repository, its rule
//!   files lie outside the project, and nobody can tell.
//! - A file that Git tracks in a folder it ignores is passed over with the folder.

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder, gitconfig_excludes_path};
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const MAX_RULE_BYTES: u64 = 512 * 1024;
/// Stands for any file in a folder whose own rules ignore everything in it.
const ANY_NAME: &str = "any-name";

pub(in crate::turn_undo) struct Ignored<'a> {
    project: &'a Path,
    /// The person's list for all repositories, once it was looked for.
    own_list: Option<Option<PathBuf>>,
    /// What was read, by file and the folder it is about. `None` when it could not be.
    rules: HashMap<(PathBuf, PathBuf), Option<Gitignore>>,
    known: HashMap<PathBuf, bool>,
}

impl<'a> Ignored<'a> {
    pub(in crate::turn_undo) fn new(project: &'a Path) -> Self {
        Self {
            project,
            own_list: None,
            rules: HashMap::new(),
            known: HashMap::new(),
        }
    }

    /// Whether `folder` in the project is to be passed over: Git ignores it, or there is no repository
    /// that could tell.
    pub(super) fn is_passed_over(&mut self, folder: &Path) -> bool {
        let project = self.project;
        let mut up = folder.ancestors().skip(1);
        let repository = up
            .by_ref()
            .take_while(|up| up.starts_with(project))
            .find(|up| fs::symlink_metadata(up.join(".git")).is_ok());
        repository.is_none_or(|top| self.is_ignored(top, folder) || self.ignores_itself(folder))
    }

    /// Whether Git ignores `file` by the rules from the folder `top` down, where the repository is.
    pub(in crate::turn_undo) fn is_file_ignored(&mut self, top: &Path, file: &Path) -> bool {
        let up = file.parent().filter(|up| up.starts_with(top));
        up.is_some_and(|up| self.is_ignored(top, up))
            || self.decided(top, file, false).unwrap_or(false)
    }

    /// What lies in an ignored folder is ignored too, whatever other rules say.
    fn is_ignored(&mut self, top: &Path, folder: &Path) -> bool {
        if folder == top {
            return false;
        }
        if let Some(known) = self.known.get(folder) {
            return *known;
        }
        let up = folder.parent();
        let is_ignored = up.is_some_and(|up| self.is_ignored(top, up))
            || self.decided(top, folder, true).unwrap_or(false);
        self.known.insert(folder.to_path_buf(), is_ignored);
        is_ignored
    }

    /// What the rules say about the folder or file `named`. The nearest rule file that names it decides. `None` when
    /// one before that cannot be read.
    fn decided(&mut self, top: &Path, named: &Path, is_folder: bool) -> Option<bool> {
        let up = named.ancestors().skip(1);
        for base in up.take_while(|up| up.starts_with(top)) {
            if let Some(decided) = matched(self.of(base, &[".gitignore"])?, named, is_folder) {
                return Some(decided);
            }
        }
        let rules = self.of(top, &[".git", "info", "exclude"])?;
        let decided = matched(rules, named, is_folder);
        if decided.is_some() {
            return decided;
        }
        let own = self.own_list.get_or_insert_with(gitconfig_excludes_path);
        let Some(own) = own.clone().filter(|own| own.is_absolute()) else {
            return Some(false);
        };
        let key = (own.clone(), top.to_path_buf());
        let rules = self.rules.entry(key).or_insert_with(|| match own.exists() {
            true => read(&own, top),
            false => Some(Gitignore::empty()),
        });
        Some(matched(rules.as_ref()?, named, is_folder).unwrap_or(false))
    }

    /// Such as `.venv`, where Python puts a `.gitignore` with only `*` in it.
    fn ignores_itself(&mut self, folder: &Path) -> bool {
        let rules = self.of(folder, &[".gitignore"]);
        rules.and_then(|rules| matched(rules, &folder.join(ANY_NAME), false)) == Some(true)
    }

    /// The rules in the file that `parts` lead to in `base`, for what is in `base`.
    fn of(&mut self, base: &Path, parts: &[&str]) -> Option<&Gitignore> {
        let file = parts
            .iter()
            .fold(base.to_path_buf(), |to, part| to.join(part));
        let key = (file, base.to_path_buf());
        let rules = self
            .rules
            .entry(key)
            .or_insert_with(|| read_inside(base, parts));
        rules.as_ref()
    }
}

fn matched(rules: &Gitignore, path: &Path, is_folder: bool) -> Option<bool> {
    match rules.matched(path, is_folder) {
        Match::None => None,
        Match::Ignore(_) => Some(true),
        Match::Whitelist(_) => Some(false),
    }
}

/// Follows no link on the way, so that nothing outside the project is read.
fn read_inside(base: &Path, parts: &[&str]) -> Option<Gitignore> {
    let mut file = base.to_path_buf();
    for part in parts {
        file.push(part);
        match fs::symlink_metadata(&file) {
            Ok(meta) if !meta.is_symlink() => {}
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                return Some(Gitignore::empty());
            }
            _ => return None,
        }
    }
    read(&file, base)
}

fn read(file: &Path, base: &Path) -> Option<Gitignore> {
    let meta = fs::metadata(file).ok()?;
    if !meta.is_file() || meta.len() > MAX_RULE_BYTES {
        return None;
    }
    let text = String::from_utf8(fs::read(file).ok()?).ok()?;
    let mut rules = GitignoreBuilder::new(base);
    for line in text.trim_start_matches('\u{feff}').lines() {
        rules.add_line(None, line).ok()?;
    }
    rules.build().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Place(tempfile::TempDir);

    impl Place {
        /// A repository with these rule files. The person's own list is empty.
        fn new(files: &[(&str, &str)]) -> Self {
            let place = Self(tempfile::tempdir().unwrap());
            place.write("project/.git/HEAD", "ref");
            place.write("own-list", "");
            for (name, text) in files {
                place.write(name, text);
            }
            place
        }

        fn write(&self, name: &str, text: &str) {
            let file = self.0.path().join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }

        /// The folders of `asked` that are passed over.
        fn passed_over<'a>(&self, asked: &[&'a str]) -> Vec<&'a str> {
            let project = self.0.path().join("project");
            let mut ignored = Ignored::new(&project);
            ignored.own_list = Some(Some(self.0.path().join("own-list")));
            let asked = asked.iter().copied();
            asked
                .filter(|folder| ignored.is_passed_over(&project.join(folder)))
                .collect()
        }
    }

    #[test]
    fn the_nearest_rule_decides_and_an_ignored_folder_takes_all_in_it_along() {
        let place = Place::new(&[
            (
                "project/.gitignore",
                "\u{feff}# output\n/target\ndist/\nold\ncoverage\n",
            ),
            ("project/web/.gitignore", "!dist\nnode_modules\n"),
            ("project/.git/info/exclude", "/tool/.venv\n!coverage\n"),
            ("own-list", ".turbo\n"),
        ]);
        let asked = [
            "target",
            "src/target",
            "dist",
            "web/dist",
            "web/node_modules",
            "node_modules",
            "old/web/dist",
            "old/node_modules",
            "tool/.venv",
            "coverage",
            "a/.turbo",
        ];
        let ignored = [
            "target",
            "dist",
            "web/node_modules",
            "old/web/dist",
            "old/node_modules",
            "tool/.venv",
            "coverage",
            "a/.turbo",
        ];
        assert_eq!(place.passed_over(&asked), ignored);
    }

    #[test]
    fn a_folder_can_ignore_itself() {
        let place = Place::new(&[
            ("project/.venv/.gitignore", "*\n"),
            ("project/dist/.gitignore", "*.map\n"),
        ]);
        assert_eq!(place.passed_over(&[".venv", "dist"]), [".venv"]);
    }

    #[test]
    fn without_a_repository_in_the_project_nobody_can_tell() {
        let place = Place::new(&[]);
        assert!(place.passed_over(&["dist"]).is_empty());
        let project = place.0.path().join("project");
        fs::remove_dir_all(project.join(".git")).unwrap();
        // One above the project does not count: its rules would have to be read there.
        place.write(".git/HEAD", "ref");
        assert_eq!(place.passed_over(&["dist"]), ["dist"]);
        // A worktree has a file in its place, and another repository can lie in the project.
        place.write("project/site/.git", "gitdir: elsewhere");
        place.write("project/site/.gitignore", "target");
        let asked = ["dist", "site/dist", "site/target"];
        assert_eq!(place.passed_over(&asked), ["dist", "site/target"]);
    }

    #[test]
    fn a_rule_file_that_cannot_be_understood_means_not_ignored() {
        for wrong in [&b"dist\n\xff\n"[..], b"dist\n{a\n"] {
            let place = Place::new(&[("project/web/.gitignore", "dist")]);
            assert_eq!(place.passed_over(&["dist", "web/dist"]), ["web/dist"]);
            fs::write(place.0.path().join("project/.gitignore"), wrong).unwrap();
            assert!(place.passed_over(&["dist", "a/dist"]).is_empty());
            place.write("project/.gitignore", "dist");
            fs::write(place.0.path().join("own-list"), wrong).unwrap();
            // The nearer one has decided.
            assert_eq!(place.passed_over(&["dist", "target"]), ["dist"]);
        }
    }

    /// Git does not follow such a link either.
    #[cfg(unix)]
    #[test]
    fn rules_outside_the_project_are_not_read() {
        use std::os::unix::fs::symlink;
        let place = Place::new(&[("outside/rules", "dist"), ("outside/info/exclude", "dist")]);
        let project = place.0.path().join("project");
        let outside = place.0.path().join("outside");
        symlink(outside.join("rules"), project.join(".gitignore")).unwrap();
        assert!(place.passed_over(&["dist"]).is_empty());
        fs::remove_file(project.join(".gitignore")).unwrap();
        fs::remove_dir_all(project.join(".git")).unwrap();
        symlink(&outside, project.join(".git")).unwrap();
        assert!(place.passed_over(&["dist"]).is_empty());
    }
}
