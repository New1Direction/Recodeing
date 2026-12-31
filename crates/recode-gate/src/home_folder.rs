//! What stays as it is in the home folder, when the project is the home folder or holds it.
//!
//! From a project below the home folder, nothing the agent does reaches the settings of the person's programs, or what
//! runs when a shell or the computer starts. Opening the home folder itself does not change that:
//!
//! - the gate takes these places for a place outside the project, so it asks before a tool writes there;
//! - no file tool reads or writes what is on the guarded list, which is longer for such a project ([`IN_HOME`]);
//! - the booth keeps these places read-only for commands ([`for_booth`]).
//!
//! They are the entries whose names start with a dot, those of [`KEPT`](recode_core::home_folder::KEPT), Recodeing's own
//! folders, and what links at such a place lead to: `~/.zshrc` is often a link to `~/dotfiles/zshrc`.
//!
//! # Limits
//!
//! - Links are looked for directly in the home folder and in the folders of [`LINKED_FROM`], among the first
//!   [`MAX_LOOKED`] entries of each. One that lies deeper is not known, and what it leads to can be written.
//! - With more than [`MAX_PLACES`] places behind links, the booth keeps the folders whole that they lie in.
//! - Reading is not limited here: see the guarded list for what a file tool may not read.

use crate::error::GateError;
use crate::guarded::{BuiltIn, GuardDirs, GuardedSet};
use crate::paths::{is_within, normalize};
use recode_core::config::GateSettings;
use recode_core::home_folder::{is_kept, kept_paths};
use recode_core::paths::Dirs;
use std::path::{Component, Path, PathBuf};

/// Most entries of one folder that are looked at.
const MAX_LOOKED: usize = 2048;
/// Most places behind links that the booth is told one by one.
const MAX_PLACES: usize = 64;
/// The folders of the home folder where programs, or whoever manages the settings, put links.
const LINKED_FROM: [&str; 5] = ["", ".config", ".ssh", ".local/bin", ".local/share"];

/// `path` as it is written, and with links followed.
pub fn forms(path: &Path) -> Vec<PathBuf> {
    let mut forms = vec![path.to_path_buf()];
    let real = std::fs::canonicalize(path).ok();
    forms.extend(real.filter(|real| real != path));
    forms
}

/// The files that no file tool opens in `project`, which is the home folder `home` or holds it. For what reads files
/// besides those tools, such as the page of the dashboard. `own` are Recodeing's folders.
pub fn closed_files(
    project: &Path,
    home: &Path,
    own: Option<&Dirs>,
) -> Result<GuardedSet, GateError> {
    let own =
        |folder: fn(&Dirs) -> &PathBuf| own.map(|dirs| forms(folder(dirs))).unwrap_or_default();
    let dirs = GuardDirs {
        home: forms(home),
        roots: vec![project.to_path_buf()],
        config: own(|dirs| &dirs.config),
        data: own(|dirs| &dirs.data),
    };
    GuardedSet::new(&GateSettings::default(), &dirs, true)
}

/// Guarded files besides the usual list, for a project that holds the home folder. From any other project no file tool
/// gets to them, and a command that names one is asked about, as it is there.
pub(crate) const IN_HOME: &[BuiltIn] = &[
    BuiltIn {
        id: "autostart",
        what: "what the system starts by itself, without anyone asking",
        patterns: &[
            "~/Library/LaunchAgents",
            "~/Library/LaunchAgents/**",
            "~/.config/{autostart,systemd,environment.d}",
            "~/.config/{autostart,systemd,environment.d}/**",
            "~/.local/share/systemd",
            "~/.local/share/systemd/**",
            "~/{.xprofile,.xsession,.xsessionrc,.xinitrc}",
        ],
        except: &[],
    },
    BuiltIn {
        id: "browser_profiles",
        what: "a browser's profile, with its sign-ins and saved passwords",
        patterns: &[
            "~/Library/Application Support/{Google,Chromium,BraveSoftware,Microsoft Edge,Firefox,Arc,Vivaldi,Orion}",
            "~/Library/Application Support/{Google,Chromium,BraveSoftware,Microsoft Edge,Firefox,Arc,Vivaldi,Orion}/**",
            "~/Library/Application Support/com.operasoftware.*",
            "~/Library/Application Support/com.operasoftware.*/**",
            "~/Library/{Safari,Cookies,HTTPStorages,WebKit}",
            "~/Library/{Safari,Cookies,HTTPStorages,WebKit}/**",
            "~/Library/Containers/com.apple.Safari*",
            "~/Library/Containers/com.apple.Safari*/**",
            "~/{.mozilla,.librewolf,.zen}",
            "~/{.mozilla,.librewolf,.zen}/**",
            "~/.config/{google-chrome*,chromium,BraveSoftware,microsoft-edge*,vivaldi*,opera*}",
            "~/.config/{google-chrome*,chromium,BraveSoftware,microsoft-edge*,vivaldi*,opera*}/**",
            "~/snap/{firefox,chromium,brave,opera,vivaldi}",
            "~/snap/{firefox,chromium,brave,opera,vivaldi}/**",
            "~/.var/app/{org.mozilla.*,com.google.*,org.chromium.*,com.brave.*,com.microsoft.*,com.vivaldi.*,com.opera.*}",
            "~/.var/app/{org.mozilla.*,com.google.*,org.chromium.*,com.brave.*,com.microsoft.*,com.vivaldi.*,com.opera.*}/**",
        ],
        except: &[],
    },
    BuiltIn {
        id: "password_stores",
        what: "a store of passwords",
        patterns: &[
            "~/Library/Keychains",
            "~/Library/Keychains/**",
            "~/Library/Application Support/{1Password,Bitwarden,KeePassXC}",
            "~/Library/Application Support/{1Password,Bitwarden,KeePassXC}/**",
            "~/Library/Group Containers/*.com.{1password,agilebits}*",
            "~/Library/Group Containers/*.com.{1password,agilebits}*/**",
            "~/{.password-store,.op,.pki}",
            "~/{.password-store,.op,.pki}/**",
            "~/.config/{op,1Password,Bitwarden,keepassxc}",
            "~/.config/{op,1Password,Bitwarden,keepassxc}/**",
            "~/.local/share/{keyrings,kwalletd}",
            "~/.local/share/{keyrings,kwalletd}/**",
        ],
        except: &[],
    },
];

/// A place in the home folder that a link at a kept place leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Behind {
    place: PathBuf,
    link: PathBuf,
}

/// The home folder of a project that is it, or holds it.
#[derive(Clone, Debug)]
pub(crate) struct HomeFolder {
    /// As given and with links followed.
    homes: Vec<PathBuf>,
    behind: Vec<Behind>,
    ignore_case: bool,
}

impl HomeFolder {
    /// `None` when none of `roots` is the home folder or holds it. `homes` are the forms of its path. Blocking: lists a
    /// few folders of the home folder otherwise.
    pub(crate) fn in_project(
        homes: &[PathBuf],
        roots: &[PathBuf],
        ignore_case: bool,
    ) -> Option<HomeFolder> {
        let holds = |root: &PathBuf| homes.iter().any(|home| is_within(home, root, ignore_case));
        roots.iter().any(holds).then(|| {
            let real = homes
                .iter()
                .find_map(|home| std::fs::canonicalize(home).ok());
            HomeFolder {
                homes: homes.to_vec(),
                behind: real.map(|home| behind_links(&home)).unwrap_or_default(),
                ignore_case,
            }
        })
    }

    /// Whether the folder `dir` is the home folder or holds it.
    pub(crate) fn is_in(&self, dir: &Path) -> bool {
        let mut homes = self.homes.iter();
        homes.any(|home| is_within(home, dir, self.ignore_case))
    }

    /// Whether `path` is no part of the project.
    pub(crate) fn keeps(&self, path: &Path) -> bool {
        let mut homes = self.homes.iter();
        homes.any(|home| is_kept(path, home, self.ignore_case))
            || self.behind_of(path).next().is_some()
    }

    /// The names by which the person's programs know `path`, when links at kept places lead to it.
    pub(crate) fn other_names(&self, path: &Path) -> Vec<PathBuf> {
        let named = |behind: &Behind| {
            let below: PathBuf = path
                .components()
                .skip(behind.place.components().count())
                .collect();
            match below.as_os_str().is_empty() {
                true => behind.link.clone(),
                false => behind.link.join(below),
            }
        };
        self.behind_of(path).map(named).collect()
    }

    fn behind_of(&self, path: &Path) -> impl Iterator<Item = &Behind> {
        self.behind
            .iter()
            .filter(move |behind| is_within(path, &behind.place, self.ignore_case))
    }
}

/// The places in `home`, a folder with links followed, that links at kept places lead to.
fn behind_links(home: &Path) -> Vec<Behind> {
    let mut found: Vec<Behind> = Vec::new();
    for folder in LINKED_FROM {
        let Ok(entries) = std::fs::read_dir(home.join(folder)) else {
            continue;
        };
        for entry in entries.flatten().take(MAX_LOOKED) {
            let link = match folder {
                "" => home.join(entry.file_name()),
                folder => home.join(folder).join(entry.file_name()),
            };
            let is_link = entry.file_type().is_ok_and(|kind| kind.is_symlink());
            if !is_link || !is_kept(&link, home, false) {
                continue;
            }
            let Ok(place) = std::fs::canonicalize(&link) else {
                continue;
            };
            let is_elsewhere = place != *home && place.starts_with(home);
            if is_elsewhere && !is_kept(&place, home, false) {
                found.push(Behind { place, link });
            }
        }
    }
    found
}

/// What the booth is told about the home folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoothHome {
    /// The home folder, with links followed.
    pub home: PathBuf,
    /// Paths in it that commands may not change, besides every entry whose name starts with a dot.
    pub kept: Vec<PathBuf>,
}

/// What a command may not change when it may write `roots`. `None` when none of them is the home folder or holds it, and
/// when that folder is not there. `own` are Recodeing's folders, which count where they lie in the home folder.
/// Blocking: lists a few folders of the home folder.
pub fn for_booth(home: &Path, roots: &[&Path], own: &[PathBuf]) -> Option<BoothHome> {
    let slash = Path::new("/");
    let home = std::fs::canonicalize(home).ok()?;
    let holds = |root: &&Path| home.starts_with(normalize(root, slash).resolved);
    if !roots.iter().any(holds) {
        return None;
    }
    let mut behind: Vec<PathBuf> = behind_links(&home)
        .into_iter()
        .map(|found| found.place)
        .collect();
    if behind.len() > MAX_PLACES {
        for place in &mut behind {
            *place = top_folder(place, &home);
        }
    }
    let own = own.iter().map(|folder| normalize(folder, slash).resolved);
    let mut kept = kept_paths(&home);
    kept.extend(own.filter(|folder| *folder != home && folder.starts_with(&home)));
    kept.extend(behind);
    kept.sort_unstable();
    kept.dedup();
    Some(BoothHome { home, kept })
}

/// The entry directly in `home` that `place` is in.
fn top_folder(place: &Path, home: &Path) -> PathBuf {
    let below = place.strip_prefix(home).unwrap_or(place);
    match below.components().next() {
        Some(Component::Normal(name)) => home.join(name),
        _ => place.to_path_buf(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn home() -> (tempfile::TempDir, PathBuf) {
        let top = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(top.path()).unwrap().join("ada");
        for folder in [".config", "code/app", "dotfiles/fish"] {
            fs::create_dir_all(home.join(folder)).unwrap();
        }
        fs::write(home.join("dotfiles/zshrc"), "").unwrap();
        symlink("dotfiles/zshrc", home.join(".zshrc")).unwrap();
        symlink("../dotfiles/fish", home.join(".config/fish")).unwrap();
        (top, home)
    }

    #[test]
    fn a_project_below_the_home_folder_has_nothing_to_keep_in_it() {
        let (_top, home) = home();
        assert_eq!(for_booth(&home, &[&home.join("code/app")], &[]), None);
        assert_eq!(for_booth(&home.join("gone"), &[&home], &[]), None);
        for root in [home.as_path(), home.parent().unwrap(), Path::new("/")] {
            let kept = for_booth(&home, &[&home.join("code"), root], &[]).unwrap();
            assert_eq!(kept.home, home, "{}", root.display());
        }
    }

    #[test]
    fn what_links_at_kept_places_lead_to_is_kept_as_well() {
        let (_top, home) = home();
        // A link that a person made in their project leads nowhere special.
        symlink("../dotfiles", home.join("code/dotfiles")).unwrap();
        symlink("/usr/bin/env", home.join(".outside")).unwrap();
        symlink("nowhere", home.join(".dangling")).unwrap();
        let own = [home.join("recode-data"), PathBuf::from("/var/recode")];
        let kept = for_booth(&home, &[&home], &own).unwrap().kept;
        for name in [
            "Library",
            "bin",
            "dotfiles/fish",
            "dotfiles/zshrc",
            "recode-data",
        ] {
            assert!(kept.contains(&home.join(name)), "{name}: {kept:?}");
        }
        for path in [
            home.join("dotfiles"),
            home.join("code"),
            PathBuf::from("/var/recode"),
        ] {
            assert!(!kept.contains(&path), "{}", path.display());
        }
        assert!(kept.iter().all(|path| path.starts_with(&home)), "{kept:?}");
    }

    #[test]
    fn with_very_many_links_the_folders_they_lead_to_are_kept_whole() {
        let (_top, home) = home();
        for number in 0..=MAX_PLACES {
            let file = format!("dotfiles/n{number}");
            fs::write(home.join(&file), "").unwrap();
            symlink(&file, home.join(format!(".n{number}"))).unwrap();
        }
        let kept = for_booth(&home, &[&home], &[]).unwrap().kept;
        assert!(kept.contains(&home.join("dotfiles")), "{kept:?}");
        assert!(kept.len() < 10, "{kept:?}");
    }
}
