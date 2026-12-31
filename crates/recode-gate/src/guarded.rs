//! Guarded files: paths the agent never writes.
//!
//! Two kinds of file are guarded. **Secret-bearing** files hold credentials (`.env`, private
//! keys, `~/.ssh`, `~/.aws`, `~/.netrc`). **Self-modifying** files change what runs later
//! without anyone asking (shell startup files, `.git/hooks`, the product's own settings). A
//! write to either is blocked in every mode except `bypass`, and the message says how the person
//! can lift the guard.
//!
//! | Category | What it covers |
//! | --- | --- |
//! | `env_files` | `.env`, `.env.*`, `.envrc` (not `.env.example`, `.env.sample`, `.env.template`, `.env.dist`) |
//! | `private_keys` | `*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.jks`, `*.keystore`, `*.crt`, `*.cer`, `id_rsa`, `id_dsa`, `id_ecdsa`, `id_ed25519` |
//! | `ssh` | `~/.ssh` and any `.ssh` directory |
//! | `gnupg` | `~/.gnupg` and any `.gnupg` directory |
//! | `cloud_credentials` | `~/.aws`, `~/.kube`, `~/.azure`, `~/.config/gcloud`, `~/.docker/config.json` |
//! | `git_hosting` | `~/.config/gh`, `~/.config/glab-cli`, `~/.git-credentials`, `~/.gitconfig`, `~/.config/git` |
//! | `net_credentials` | `~/.netrc`, `~/.npmrc`, `~/.pypirc`, `~/.cargo/credentials*`, `~/.gem/credentials`, any `.netrc` or `.htpasswd` |
//! | `git_internals` | `.git/config` and `.git/hooks` (also under `.git/modules`); for file tools, everything named `.git` and all that is in it |
//! | `product_settings` | The user settings file, `cloud.env` next to it, user pedals and rack tools, the data directory (secrets, tapes, the database), and `.recode/settings.json` in any project |
//! | `shell_startup` | `~/.bashrc`, `~/.zshrc`, `~/.profile` and their relatives, fish config, `/etc/profile` and friends |
//!
//! A project that is the home folder, or holds it, has more: there the file tools could reach what they cannot from a
//! project below it. These are guarded from the file tools alone; a command that names one is asked about, as it is
//! from every project. So is a file that a link at a guarded place leads to (`~/dotfiles/zshrc` for `~/.zshrc`).
//!
//! | Category | What it covers |
//! | --- | --- |
//! | `autostart` | What the system starts by itself: `~/Library/LaunchAgents`, `~/.config/autostart`, the person's systemd units |
//! | `browser_profiles` | The profiles of the usual browsers, with their sign-ins and saved passwords |
//! | `password_stores` | Keychains and keyrings, and the folders of the usual password managers |
//!
//! Settings can add globs (`gate.guarded_files`) and take built-in ones away
//! (`gate.unguarded_files`). An unguard entry is either a category name from the table, which
//! switches the whole category off, or a glob, which exempts the paths it matches. Unguarding
//! never touches globs the person added themselves.
//!
//! Glob syntax is the usual one: `*` stays inside one path component, `**` crosses them. A
//! pattern starting with `~/` is under the home directory, one starting with `/` is absolute,
//! one without any `/` matches that name anywhere, and anything else is taken relative to each
//! project root.
//!
//! Reads: the agent's file tools read nothing on this list, in any mode (`recode-agent` asks
//! before each of them runs). A command may name most of it, because git, npm and tests read such
//! files. With `gate.deny_secret_reads` a command line that names a file in a secret category or
//! in [`SAVED_KEYS`] is refused, and a confined command cannot read the credential stores in
//! [`COMMAND_UNREADABLE_IN_HOME`] and [`SAVED_KEYS`] where the booth can hide a path (macOS).
//!
//! Limits: a path is checked as written and with symlinks followed, so a link into `~/.ssh` and a
//! link named `~/.zshrc` are both caught, but a hard link is not. Writes made by a program once it
//! is running are invisible here. Only the guarded path itself is protected: deleting or moving a
//! directory above it is a matter for the command guard. A command that names files by pattern
//! (`rm ~/.ssh/*`) is checked by the directory the pattern is in, so a pattern in an unguarded
//! directory (`rm .env*`) is not caught.

mod git_folders;
mod saved_keys;

use crate::error::GateError;
use crate::home_folder::{HomeFolder, IN_HOME};
use crate::paths::NormalPath;
use globset::{Candidate, GlobSet, GlobSetBuilder};
use recode_core::config::GateSettings;
use saved_keys::SAVED_KEYS;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

mod patterns;
use patterns::{Category, Pattern, compile_glob, expand, fold};

/// The directories guarded patterns are written against. Every list may hold the same place in
/// more than one form (as given, and with symlinks followed).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuardDirs {
    /// The home directory: what `~/` in a pattern stands for.
    pub home: Vec<PathBuf>,
    /// The project roots: what a relative pattern with a `/` in it is taken against.
    pub roots: Vec<PathBuf>,
    /// The product's per-user settings directory (`~/.config/recode`).
    pub config: Vec<PathBuf>,
    /// The product's per-user data directory (`~/.local/share/recode`).
    pub data: Vec<PathBuf>,
}

/// Which part of the list a path is compared with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    /// All of it, for a file tool.
    Everything,
    /// All but what is guarded in the home folder alone.
    ByCommand,
    /// The categories that hold secrets, for reading.
    Secrets,
}

/// Why a write was refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardHit {
    /// The path as the tool gave it, made absolute.
    pub path: PathBuf,
    /// A category from the module table, or `settings` for a glob the person added.
    pub category: String,
    /// What the category protects, in plain words.
    pub what: String,
    /// The glob that matched.
    pub pattern: String,
}

pub(crate) struct BuiltIn {
    pub(crate) id: &'static str,
    pub(crate) what: &'static str,
    /// `~` is the home directory, `{config}` and `{data}` the product's own directories.
    pub(crate) patterns: &'static [&'static str],
    /// Names that look guarded but are not.
    pub(crate) except: &'static [&'static str],
}

const BUILT_IN: &[BuiltIn] = &[
    BuiltIn {
        id: "env_files",
        what: "environment files, which usually hold secrets",
        patterns: &["**/.env", "**/.env.*", "**/.envrc"],
        except: &[
            "**/.env.example",
            "**/.env.sample",
            "**/.env.template",
            "**/.env.dist",
        ],
    },
    BuiltIn {
        id: "private_keys",
        what: "private keys and certificates",
        patterns: &[
            "**/*.pem",
            "**/*.key",
            "**/*.p12",
            "**/*.pfx",
            "**/*.jks",
            "**/*.keystore",
            "**/*.crt",
            "**/*.cer",
            "**/id_rsa",
            "**/id_dsa",
            "**/id_ecdsa",
            "**/id_ed25519",
        ],
        except: &[],
    },
    BuiltIn {
        id: "ssh",
        what: "SSH keys and configuration",
        patterns: &["~/.ssh", "~/.ssh/**", "**/.ssh/**"],
        except: &[],
    },
    BuiltIn {
        id: "gnupg",
        what: "GnuPG keys",
        patterns: &["~/.gnupg", "~/.gnupg/**", "**/.gnupg/**"],
        except: &[],
    },
    BuiltIn {
        id: "cloud_credentials",
        what: "cloud provider credentials",
        patterns: &[
            "~/.aws",
            "~/.aws/**",
            "~/.kube",
            "~/.kube/**",
            "~/.azure",
            "~/.azure/**",
            "~/.config/gcloud",
            "~/.config/gcloud/**",
            "~/.docker/config.json",
        ],
        except: &[],
    },
    BuiltIn {
        id: "git_hosting",
        what: "git and code-hosting credentials and configuration",
        patterns: &[
            "~/.config/gh",
            "~/.config/gh/**",
            "~/.config/glab-cli",
            "~/.config/glab-cli/**",
            "~/.git-credentials",
            "~/.gitconfig",
            "~/.config/git",
            "~/.config/git/**",
        ],
        except: &[],
    },
    BuiltIn {
        id: "net_credentials",
        what: "stored passwords and registry tokens",
        patterns: &[
            "~/.netrc",
            "**/.netrc",
            "~/.npmrc",
            "~/.pypirc",
            "~/.cargo/credentials",
            "~/.cargo/credentials.toml",
            "~/.gem/credentials",
            "~/.dockercfg",
            "**/.htpasswd",
        ],
        except: &[],
    },
    BuiltIn {
        id: "git_internals",
        what: "git configuration and hooks, which run code on later git commands",
        patterns: &[
            "**/.git/config",
            "**/.git/hooks",
            "**/.git/hooks/**",
            "**/.git/modules/**/config",
            "**/.git/modules/**/hooks/**",
        ],
        except: &[],
    },
    BuiltIn {
        id: "product_settings",
        what: "Recodeing's own settings, secrets and records",
        patterns: &[
            "{config}/settings.json",
            "{config}/cloud.env",
            "{config}/pedals",
            "{config}/pedals/**",
            "{config}/rack",
            "{config}/rack/**",
            "{data}",
            "{data}/**",
            "**/.recode/settings.json",
        ],
        except: &[],
    },
    BuiltIn {
        id: "shell_startup",
        what: "shell startup files, which run on every new shell",
        patterns: &[
            "~/.bashrc",
            "~/.bash_profile",
            "~/.bash_login",
            "~/.bash_logout",
            "~/.profile",
            "~/.zshrc",
            "~/.zshenv",
            "~/.zprofile",
            "~/.zlogin",
            "~/.zlogout",
            "~/.kshrc",
            "~/.cshrc",
            "~/.tcshrc",
            "~/.config/fish/config.fish",
            "~/.config/fish/conf.d/**",
            "/etc/profile",
            "/etc/profile.d/**",
            "/etc/bashrc",
            "/etc/bash.bashrc",
            "/etc/zshrc",
            "/etc/zshenv",
            "/etc/zprofile",
        ],
        except: &[],
    },
];

/// The names of the built-in categories, in the order they are checked.
pub fn category_ids() -> Vec<&'static str> {
    let all = BUILT_IN.iter().chain(IN_HOME);
    all.map(|category| category.id).collect()
}

/// The compiled list of guarded paths for one gate.
pub struct GuardedSet {
    categories: Vec<Category>,
    saved_keys: Category,
    /// Whether letter case does not count, as on macOS and Windows.
    case_insensitive: bool,
    /// Built-in categories switched off by name in settings.
    disabled: Vec<&'static str>,
    extra: Vec<Pattern>,
    extra_set: GlobSet,
    unguarded_sources: Vec<String>,
    unguarded_set: GlobSet,
    /// Where the credential stores of [`COMMAND_UNREADABLE_IN_HOME`] would be, for the categories
    /// that are on.
    command_unreadable: Vec<PathBuf>,
    /// Project roots that lie inside Recodeing's own settings or data folder, and everything in
    /// them, once [`GuardedSet::letting_project_copies_change_their_files`] was called: see
    /// [`projects_in_product_dirs`]. Empty otherwise.
    projects_in_product_dirs: GlobSet,
    /// The directories that [`SAVED_KEYS`] are in.
    key_dirs: Vec<PathBuf>,
    /// The home directory, project roots and Recodeing's own folders. A link target found in a
    /// store must not hold one: hiding it would hide them.
    places: Vec<PathBuf>,
    /// The home directory, as given and resolved: where a store's links may lead to be followed.
    homes: Vec<PathBuf>,
    /// For a project that holds the home folder, with the categories that only such a project has.
    home_folder: Option<(HomeFolder, Vec<Category>)>,
}

/// The real paths that links directly inside `store` lead to, when that is elsewhere in the home
/// folder: where a dotfiles manager keeps the store's files (`~/.aws/credentials` linked to
/// `~/dotfiles/aws/credentials`). Links deeper down belong to tools (gcloud keeps a Python
/// environment in its folder that links to the system's Python), and links out of the home folder
/// lead to programs; hiding those would break commands. Looks at [`MAX_STORE_ENTRIES`] entries and
/// keeps [`MAX_STORE_LINKS`] targets at most.
fn links_leading_out(store: &Path, homes: &[PathBuf]) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(store) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten().take(MAX_STORE_ENTRIES) {
        if found.len() >= MAX_STORE_LINKS {
            break;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_symlink()) {
            continue;
        }
        if let Ok(target) = std::fs::canonicalize(entry.path())
            && !target.starts_with(store)
            && homes.iter().any(|home| target.starts_with(home))
            && !found.contains(&target)
        {
            found.push(target);
        }
    }
    found
}

/// Whether a built-in pattern is anchored to Recodeing's own settings or data folder.
fn anchored_to_product_dir(source: &str) -> bool {
    source
        .strip_prefix("{data}")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The folders in the data directory where Recodeing keeps working copies of a project: bots'
/// task worktrees, swarms' role worktrees and the copies of a chat's branches.
const WORKING_COPY_DIRS: &[&str] = &["bots", "branches", "swarms"];

/// Globs for the project roots that lie strictly inside one of the [`WORKING_COPY_DIRS`] of
/// Recodeing's data folder, and for everything in them. Such a root is the working copy of a bot, a
/// swarm or a branch of a chat: its files are the project's, not Recodeing's records, so the patterns anchored to
/// the data folder do not guard them. The rest of the data folder stays guarded, the settings
/// folder is never lifted, and whatever another pattern guards inside the copy, such as its
/// `.recode/settings.json`, stays guarded. A project started anywhere else in those folders lifts
/// nothing.
fn projects_in_product_dirs(
    dirs: &GuardDirs,
    case_insensitive: bool,
) -> Result<GlobSet, GateError> {
    let mut builder = GlobSetBuilder::new();
    let copy_dirs: Vec<PathBuf> = dirs
        .data
        .iter()
        .flat_map(|data| WORKING_COPY_DIRS.iter().map(move |name| data.join(name)))
        .collect();
    for root in &dirs.roots {
        if !copy_dirs
            .iter()
            .any(|dir| root.starts_with(dir) && root != dir)
        {
            continue;
        }
        let base = globset::escape(&root.to_string_lossy());
        let base = base.trim_end_matches('/');
        for glob in [base.to_string(), format!("{base}/**")] {
            let (_, compiled) = compile_glob(&glob, &glob, case_insensitive)?;
            builder.add(compiled);
        }
    }
    builder.build().map_err(|error| GateError::BadGlob {
        pattern: "project roots".to_string(),
        reason: error.to_string(),
    })
}

/// Credential stores in the home folder that a confined command may not read when
/// `gate.deny_secret_reads` is set, with the category that guards each. Only stores that no build
/// or test reads are listed: git, npm and test suites read `~/.gitconfig`, `~/.npmrc`, and the
/// `.env` and key files of a project, so commands may still read those. The file tools do not, and
/// with the setting a command line that names one is refused.
const COMMAND_UNREADABLE_IN_HOME: &[(&str, &str)] = &[
    ("ssh", ".ssh"),
    ("gnupg", ".gnupg"),
    ("cloud_credentials", ".aws"),
    ("cloud_credentials", ".azure"),
    ("cloud_credentials", ".kube"),
    ("cloud_credentials", ".config/gcloud"),
    ("cloud_credentials", ".docker/config.json"),
    ("git_hosting", ".config/gh"),
    ("git_hosting", ".config/glab-cli"),
    ("git_hosting", ".git-credentials"),
    ("net_credentials", ".netrc"),
    ("net_credentials", ".pypirc"),
    ("net_credentials", ".cargo/credentials"),
    ("net_credentials", ".cargo/credentials.toml"),
    ("net_credentials", ".gem/credentials"),
    ("net_credentials", ".dockercfg"),
];

/// Most entries looked at inside one store, so a large store does not slow every command.
const MAX_STORE_ENTRIES: usize = 256;
/// Most link targets taken from one store, to stay well inside the sandbox profile's size limit.
const MAX_STORE_LINKS: usize = 32;

/// Built-in guarded categories that store credentials, private keys, or secrets and are
/// blocked from reads as well as writes when `gate.deny_secret_reads` is enabled.
const SECRET_READ_CATEGORIES: &[&str] = &[
    "env_files",
    "private_keys",
    "ssh",
    "gnupg",
    "cloud_credentials",
    "git_hosting",
    "net_credentials",
    "browser_profiles",
    "password_stores",
];

impl GuardedSet {
    /// The home folder, when the project is it or holds it.
    pub(crate) fn home_folder(&self) -> Option<&HomeFolder> {
        self.home_folder.as_ref().map(|(home, _)| home)
    }

    /// For the gate of an agent at work in the project: a project that lives in Recodeing's
    /// settings or data folder, such as the working copy of a bot, a swarm or a chat's branch, may change its own
    /// files. Helpers that copy or read a project for others do not call this, and keep
    /// refusing such a project.
    pub fn letting_project_copies_change_their_files(
        mut self,
        dirs: &GuardDirs,
        case_insensitive: bool,
    ) -> Result<GuardedSet, GateError> {
        self.projects_in_product_dirs = projects_in_product_dirs(dirs, case_insensitive)?;
        Ok(self)
    }

    /// Compile the built-in list together with the person's additions and removals.
    pub fn new(
        settings: &GateSettings,
        dirs: &GuardDirs,
        case_insensitive: bool,
    ) -> Result<GuardedSet, GateError> {
        let compiled = |list: &[BuiltIn]| {
            list.iter()
                .map(|built_in| Category::new(built_in, dirs, case_insensitive))
                .collect::<Result<Vec<_>, _>>()
        };
        let categories = compiled(BUILT_IN)?;
        let home_folder = HomeFolder::in_project(&dirs.home, &dirs.roots, case_insensitive)
            .map(|home| compiled(IN_HOME).map(|categories| (home, categories)))
            .transpose()?;

        let mut extra = Vec::new();
        let mut extra_builder = GlobSetBuilder::new();
        for source in &settings.guarded_files {
            for expanded in expand(source, dirs) {
                let (pattern, glob) = compile_glob(source, &expanded, case_insensitive)?;
                extra_builder.add(glob);
                // A pattern from settings has any shape and size, so it is compiled here.
                pattern.matcher();
                extra.push(pattern);
            }
        }
        let extra_set = extra_builder.build().map_err(|error| GateError::BadGlob {
            pattern: "gate.guarded_files".to_string(),
            reason: error.to_string(),
        })?;

        let mut disabled = Vec::new();
        let mut unguarded_sources = Vec::new();
        let mut unguarded_builder = GlobSetBuilder::new();
        for source in &settings.unguarded_files {
            let mut names = BUILT_IN.iter().chain(IN_HOME);
            if let Some(built_in) = names.find(|b| b.id == source.trim()) {
                disabled.push(built_in.id);
                continue;
            }
            unguarded_sources.push(source.clone());
            for expanded in expand(source, dirs) {
                let (_, glob) = compile_glob(source, &expanded, case_insensitive)?;
                unguarded_builder.add(glob);
            }
        }
        let unguarded_set = unguarded_builder
            .build()
            .map_err(|error| GateError::BadGlob {
                pattern: "gate.unguarded_files".to_string(),
                reason: error.to_string(),
            })?;
        let on = |category: &str| !disabled.contains(&category);
        let command_unreadable = COMMAND_UNREADABLE_IN_HOME
            .iter()
            .filter(|(category, _)| on(category))
            .flat_map(|(_, rel)| dirs.home.iter().map(move |home| home.join(rel)))
            .filter(|path| !unguarded_set.is_match(path))
            .collect();
        let both_forms = |dir: &PathBuf| {
            [
                dir.clone(),
                std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone()),
            ]
        };
        let places = dirs
            .home
            .iter()
            .chain(&dirs.roots)
            .chain(&dirs.config)
            .chain(&dirs.data)
            .flat_map(both_forms)
            .collect();
        let homes = dirs.home.iter().flat_map(both_forms).collect();

        Ok(GuardedSet {
            categories,
            saved_keys: Category::new(&SAVED_KEYS, dirs, case_insensitive)?,
            case_insensitive,
            disabled,
            extra,
            extra_set,
            unguarded_sources,
            unguarded_set,
            command_unreadable,
            projects_in_product_dirs: GlobSet::empty(),
            key_dirs: dirs.data.iter().chain(&dirs.config).cloned().collect(),
            places,
            homes,
            home_folder,
        })
    }

    /// The credential stores a confined command may not read when `gate.deny_secret_reads` is
    /// set, as real paths: those of [`COMMAND_UNREADABLE_IN_HOME`] and [`SAVED_KEYS`] that exist
    /// now, leaving out what `gate.unguarded_files` lifts. A missing path holds no secret, and a dangling link is left out because no rule
    /// written now could cover where it will point.
    ///
    /// Also hidden: where links inside a store lead when that is outside it (a key file a dotfiles manager
    /// keeps elsewhere), because the sandbox matches the path a link resolves to.
    pub fn command_unreadable(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = Vec::new();
        let mut add = |path: PathBuf| {
            if !paths.contains(&path) {
                paths.push(path);
            }
        };
        let candidates = self.command_unreadable.iter().cloned();
        for candidate in candidates.chain(self.saved_key_files()) {
            let Ok(real) = std::fs::canonicalize(&candidate) else {
                continue;
            };
            if real.is_dir() {
                links_leading_out(&real, &self.homes)
                    .into_iter()
                    .filter(|target| !self.places.iter().any(|place| place.starts_with(target)))
                    .for_each(&mut add);
            }
            add(real);
        }
        paths
    }

    /// The first reason `path` may not be written, if there is one. Both forms of the path are
    /// checked, and an unguard entry only excuses the form it matches: a file under an unguarded
    /// name that is really a link into `~/.ssh` stays guarded.
    pub fn check(&self, path: &NormalPath) -> Option<GuardHit> {
        self.check_with(path, Asked::Everything)
    }

    /// As [`GuardedSet::check`], for a path that a command line names. What is guarded in the home folder alone does not
    /// count: the gate asks about that.
    pub(crate) fn check_named_by_command(&self, path: &NormalPath) -> Option<GuardHit> {
        self.check_with(path, Asked::ByCommand)
    }

    /// The first secret-category reason `path` may not be read when `deny_secret_reads` is set.
    /// Covers credential, key, and `.env` categories, [`SAVED_KEYS`] and user-added
    /// `gate.guarded_files`.
    pub fn check_secret_read(&self, path: &NormalPath) -> Option<GuardHit> {
        self.check_with(path, Asked::Secrets)
    }

    fn check_with(&self, path: &NormalPath, asked: Asked) -> Option<GuardHit> {
        let forms: [&Path; 2] = [&path.lexical, &path.resolved];
        for (index, form) in forms.iter().enumerate() {
            if index == 1 && path.resolved == path.lexical {
                break;
            }
            if let Some((category, what, pattern)) = self.check_form_with(form, asked) {
                return Some(GuardHit {
                    path: path.lexical.clone(),
                    category,
                    what,
                    pattern,
                });
            }
        }
        None
    }

    /// Whether a single path, taken exactly as given, is guarded. No symlinks are followed.
    pub fn is_guarded(&self, path: &Path) -> bool {
        self.check_form_with(path, Asked::Everything).is_some()
    }

    /// `path` as the built-in patterns are compared with it, when that is not as it is written.
    fn folded(&self, path: &Path) -> Option<PathBuf> {
        self.case_insensitive.then(|| fold(path))
    }

    fn check_form_with(&self, path: &Path, asked: Asked) -> Option<(String, String, String)> {
        self.check_name(path, asked).or_else(|| {
            let home = self.home_folder().filter(|_| asked != Asked::ByCommand)?;
            let names = home.other_names(path);
            names.iter().find_map(|name| self.check_name(name, asked))
        })
    }

    fn check_name(&self, path: &Path, asked: Asked) -> Option<(String, String, String)> {
        let as_given = Candidate::new(path);
        if self.extra_set.is_match_candidate(&as_given)
            && let Some(pattern) = self
                .extra
                .iter()
                .find(|pattern| pattern.matcher().is_match_candidate(&as_given))
        {
            return Some((
                "settings".to_string(),
                "a file listed in `gate.guarded_files`".to_string(),
                pattern.source.clone(),
            ));
        }
        if self.unguarded_set.is_match_candidate(&as_given) {
            return None;
        }
        let in_project_copy = self.projects_in_product_dirs.is_match_candidate(&as_given);
        let lifted = |source: &str| in_project_copy && anchored_to_product_dir(source);
        let folded = self.folded(path);
        let candidate = folded.as_deref().map_or(as_given, Candidate::new);
        let is_secret_read = asked == Asked::Secrets;
        let counts =
            |category: &&Category| !is_secret_read || SECRET_READ_CATEGORIES.contains(&category.id);
        let saved_keys = is_secret_read.then_some(&self.saved_keys);
        let in_home = self.home_folder.iter().flat_map(|(_, list)| list);
        let in_home = in_home.filter(|_| asked != Asked::ByCommand);
        let all = self.categories.iter().chain(in_home);
        for category in all.filter(counts).chain(saved_keys) {
            if self.disabled.contains(&category.id) {
                continue;
            }
            if let Some(source) = category.guarding(&candidate, lifted) {
                return Some((
                    category.id.to_string(),
                    category.what.to_string(),
                    source.to_string(),
                ));
            }
        }
        None
    }

    /// One line per category, for the posture report.
    pub fn describe(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let in_home = self.home_folder.iter().flat_map(|(_, list)| list);
        for category in self.categories.iter().chain(in_home) {
            let state = if self.disabled.contains(&category.id) {
                "off (unguarded in settings)"
            } else {
                "on"
            };
            lines.push(format!("{}: {} [{state}]", category.id, category.what));
        }
        if !self.extra.is_empty() {
            let mut sources: Vec<&str> = self.extra.iter().map(|p| p.source.as_str()).collect();
            sources.dedup();
            lines.push(format!("added in settings: {}", sources.join(", ")));
        }
        if !self.unguarded_sources.is_empty() {
            let mut sources: Vec<&str> =
                self.unguarded_sources.iter().map(String::as_str).collect();
            sources.dedup();
            lines.push(format!("exempted in settings: {}", sources.join(", ")));
        }
        lines
    }
}

#[cfg(test)]
mod tests;
