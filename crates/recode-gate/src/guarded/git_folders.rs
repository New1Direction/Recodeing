//! What the agent's file tools leave alone in a repository: everything named `.git`, and all that is in it.
//!
//! A command may change most of that, so that it can commit, and the booth keeps from it what git runs or follows
//! (`recode/src/booth_git.rs`). The file tools run outside the booth. The agent has git for this.

use super::{GuardHit, GuardedSet};
use crate::paths::NormalPath;
use std::path::Path;

/// The category of the built-in list that guards git's settings and hooks from commands too.
const CATEGORY: &str = "git_internals";

impl GuardedSet {
    /// As [`GuardedSet::check`], for one of the agent's file tools, whether it reads `path` or writes it.
    pub fn check_for_file_tool(&self, path: &NormalPath) -> Option<GuardHit> {
        self.check(path).or_else(|| {
            let forms = [&path.lexical, &path.resolved];
            let is_kept = forms.into_iter().any(|form| self.is_in_git_folder(form));
            is_kept.then(|| GuardHit {
                path: path.lexical.clone(),
                category: CATEGORY.to_string(),
                what: "one of git's own files, which git changes".to_string(),
                pattern: "**/.git/**".to_string(),
            })
        })
    }

    fn is_in_git_folder(&self, path: &Path) -> bool {
        // A project can be in such a folder itself.
        let below = self.places.iter();
        let below = below.filter_map(|place| path.strip_prefix(place).ok());
        let below = below.min_by_key(|rest| rest.as_os_str().len());
        // In any case: to macOS `.GIT` is `.git`.
        let mut parts = below.unwrap_or(path).iter();
        parts.any(|part| part.eq_ignore_ascii_case(".git"))
            && !self.disabled.contains(&CATEGORY)
            && !self.unguarded_set.is_match(path)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{GuardDirs, GuardedSet};
    use crate::paths::NormalPath;
    use recode_core::config::GateSettings;
    use std::path::PathBuf;

    fn category(root: &str, unguarded: &[&str], path: &str) -> Option<String> {
        let dirs = GuardDirs {
            home: vec![PathBuf::from("/home/ada")],
            roots: vec![PathBuf::from(root)],
            ..GuardDirs::default()
        };
        let settings = GateSettings {
            unguarded_files: unguarded.iter().map(|text| text.to_string()).collect(),
            ..GateSettings::default()
        };
        let guarded = GuardedSet::new(&settings, &dirs, false).unwrap();
        let path = NormalPath {
            lexical: PathBuf::from(path),
            resolved: PathBuf::from(path),
        };
        let hit = guarded.check_for_file_tool(&path)?;
        assert_eq!(hit.path, path.lexical);
        Some(hit.category)
    }

    #[test]
    fn a_link_into_a_git_folder_is_known_by_where_it_leads() {
        let dirs = GuardDirs {
            roots: vec![PathBuf::from("/w/app")],
            ..GuardDirs::default()
        };
        let guarded = GuardedSet::new(&GateSettings::default(), &dirs, false).unwrap();
        let path = NormalPath {
            lexical: PathBuf::from("/w/app/notes/commondir"),
            resolved: PathBuf::from("/w/app/.git/commondir"),
        };
        let hit = guarded.check_for_file_tool(&path).unwrap();
        assert_eq!(hit.path, path.lexical);
        assert_eq!(hit.category, "git_internals");
    }

    #[test]
    fn a_project_that_is_in_a_git_folder_itself_can_be_worked_on() {
        for root in ["/w/app/.git/trees/one", "/home/ada/app/.git/trees/one"] {
            let of = |name: &str| category(root, &[], &format!("{root}/{name}"));
            assert_eq!(of("src/main.rs"), None);
            assert_eq!(of(".git").as_deref(), Some("git_internals"));
            assert_eq!(of("lib/.git/commondir").as_deref(), Some("git_internals"));
        }
        let beside = category("/w/app/.git/trees/one", &[], "/w/app/.git/commondir");
        assert_eq!(beside.as_deref(), Some("git_internals"));
    }

    #[test]
    fn the_person_can_lift_it_by_category_or_for_one_file() {
        let of = |unguarded: &[&str], name: &str| {
            category("/w/app", unguarded, &format!("/w/app/{name}")).is_some()
        };
        assert!(of(&[], ".git/info/exclude"));
        assert!(!of(&["git_internals"], ".git/info/exclude"));
        assert!(!of(&["git_internals"], ".git/config"));
        assert!(!of(&["**/.git/info/exclude"], ".git/info/exclude"));
        assert!(of(&["**/.git/info/exclude"], ".git/commondir"));
    }
}
