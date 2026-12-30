//! What is particular about a project that is the person's home folder, or a folder that holds it.
//!
//! Any folder can be a project. Two things are different in these two:
//!
//! - Everything the person has lies below them. So nothing may look through all of it unasked: that takes long, and
//!   macOS then asks for access to the photos, the contacts and the desktop. [`Wide`] tells such a folder.
//! - The settings of the person's programs lie there, with what runs when a shell or the computer starts. These are no
//!   part of the project ([`is_kept`]): from a project below the home folder nothing could change them either.
//!
//! Limits: this compares paths as they are given, and touches no file. Give both with links followed.

use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

/// A project folder that takes in all that the person has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wide {
    /// The home folder itself.
    Home,
    /// A folder that the home folder lies in, up to the whole disk.
    HoldsHome,
}

impl Wide {
    /// What `folder` is for a person whose home folder is `home`. `None` for every other folder, and for a home folder
    /// that is not known.
    pub fn of(folder: &Path, home: &Path) -> Option<Wide> {
        if !home.is_absolute() || !home.starts_with(folder) {
            return None;
        }
        let is_home = folder.components().count() == home.components().count();
        Some(if is_home { Wide::Home } else { Wide::HoldsHome })
    }

    /// The quiet line that tells the person what this folder means for them.
    pub fn told(self) -> &'static str {
        match self {
            Wide::Home => {
                "This is your home folder: agents can reach everything in it. A project folder is safer."
            }
            Wide::HoldsHome => {
                "This folder holds your home folder: agents can reach everything in it. A project folder is safer."
            }
        }
    }
}

/// What is kept in the home folder besides every name that starts with a dot: settings, sign-ins and what starts by
/// itself on macOS, programs that the person runs by name, and the same of Linux programs from the snap store.
pub const KEPT: [&str; 5] = ["Library", "Applications", "bin", "go/bin", "snap"];

/// Whether `path` is one of the places in `home` that are no part of a project which holds the home folder.
/// `ignore_case` is for a disk where `library` is `Library`.
pub fn is_kept(path: &Path, home: &Path, ignore_case: bool) -> bool {
    let Ok(below) = path.strip_prefix(home) else {
        return false;
    };
    let names: Vec<&str> = below
        .components()
        .map_while(|part| match part {
            Component::Normal(name) => Some(name.to_str().unwrap_or("?")),
            _ => None,
        })
        .take(2)
        .collect();
    if names.first().is_some_and(|name| name.starts_with('.')) {
        return true;
    }
    let same = |a: &str, b: &str| a == b || (ignore_case && a.eq_ignore_ascii_case(b));
    KEPT.iter().any(|kept| {
        let mut parts = kept.split('/').enumerate();
        parts.all(|(at, part)| names.get(at).is_some_and(|name| same(name, part)))
    })
}

/// The paths of [`KEPT`] in `home`.
pub fn kept_paths(home: &Path) -> Vec<PathBuf> {
    KEPT.iter().map(|name| home.join(name)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_home_folder_and_what_holds_it_are_wide() {
        let home = Path::new("/Users/ada");
        let of = |folder: &str| Wide::of(Path::new(folder), home);
        assert_eq!(of("/Users/ada"), Some(Wide::Home));
        assert_eq!(of("/Users/ada/"), Some(Wide::Home));
        assert_eq!(of("/Users"), Some(Wide::HoldsHome));
        assert_eq!(of("/"), Some(Wide::HoldsHome));
        for folder in ["/Users/ada/code", "/Users/ad", "/Users/adam", "/opt"] {
            assert_eq!(of(folder), None, "{folder}");
        }
        // Without a home folder that is known, no folder is one.
        assert_eq!(Wide::of(Path::new("/"), Path::new("")), None);
        assert_eq!(Wide::of(Path::new(""), Path::new("")), None);
        assert_eq!(Wide::of(Path::new("/"), Path::new("/")), Some(Wide::Home));
    }

    #[test]
    fn settings_and_programs_in_the_home_folder_are_kept_and_the_rest_is_not() {
        let kept = |path: &str| is_kept(Path::new(path), Path::new("/Users/ada"), true);
        for path in [
            "/Users/ada/.zshrc",
            "/Users/ada/.config/editor/init.lua",
            "/Users/ada/Library",
            "/Users/ada/library/LaunchAgents/me.plist",
            "/Users/ada/Applications/Tool.app",
            "/Users/ada/bin/tool",
            "/Users/ada/go/bin/gopls",
            "/Users/ada/snap/firefox/common",
        ] {
            assert!(kept(path), "{path}");
        }
        for path in [
            "/Users/ada",
            "/Users/ada/notes.txt",
            "/Users/ada/code/app/.env",
            "/Users/ada/code/bin/tool",
            "/Users/ada/go/src/main.go",
            "/Users/ada/binary",
            "/Users/ada/Libraryx",
            "/Users/ben/.zshrc",
            "/etc/hosts",
        ] {
            assert!(!kept(path), "{path}");
        }
        assert!(!is_kept(
            Path::new("/home/ada/library/x"),
            Path::new("/home/ada"),
            false
        ));
    }
}
