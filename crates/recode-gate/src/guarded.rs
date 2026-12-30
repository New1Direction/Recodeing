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
/// task worktrees and swarms' role worktrees.
const WORKING_COPY_DIRS: &[&str] = &["bots", "swarms"];

/// Globs for the project roots that lie strictly inside one of the [`WORKING_COPY_DIRS`] of
/// Recodeing's data folder, and for everything in them. Such a root is a bot's or a swarm's
/// working copy: its files are the project's, not Recodeing's records, so the patterns anchored to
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
    /// settings or data folder, such as a bot's or a swarm's working copy, may change its own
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
mod tests {
    use super::*;

    fn dirs() -> GuardDirs {
        GuardDirs {
            home: vec![PathBuf::from("/home/ada")],
            roots: vec![PathBuf::from("/w/app")],
            config: vec![PathBuf::from("/home/ada/.config/recode")],
            data: vec![PathBuf::from("/home/ada/.local/share/recode")],
        }
    }

    fn set(settings: &GateSettings) -> GuardedSet {
        GuardedSet::new(settings, &dirs(), false).unwrap()
    }

    #[test]
    fn a_project_inside_the_data_folder_may_change_its_own_files_and_nothing_else_there() {
        // A bot's or a swarm's working copy lives in Recodeing's data folder.
        let worktree = "/home/ada/.local/share/recode/bots/b1/tasks/t1/worktree";
        let inside = GuardDirs {
            roots: vec![PathBuf::from(worktree)],
            ..dirs()
        };
        let plain = GuardedSet::new(&GateSettings::default(), &inside, false).unwrap();
        let in_copy = at(&format!("{worktree}/src/main.rs"));
        assert!(plain.check(&in_copy).is_some(), "helpers keep refusing it");
        let guarded = plain
            .letting_project_copies_change_their_files(&inside, false)
            .unwrap();
        assert!(guarded.check(&in_copy).is_none());
        assert!(guarded.check(&at(worktree)).is_none());
        // The rest of the data folder, and the working copy's own settings, stay guarded.
        for path in [
            "/home/ada/.local/share/recode/secrets.json".to_string(),
            "/home/ada/.local/share/recode/bots/b1/bot.json".to_string(),
            "/home/ada/.local/share/recode/bots/b1/tasks/t1/worktree-other/x".to_string(),
            format!("{worktree}/.recode/settings.json"),
            format!("{worktree}/.env"),
        ] {
            assert!(guarded.check(&at(&path)).is_some(), "{path}");
        }
        // Only Recodeing's own working copies are lifted: a project started anywhere else in
        // those folders, such as among the pedals (programs that run) or the sign-in tokens,
        // stays guarded.
        for (root, inside) in [
            (
                "/home/ada/.config/recode/pedals/p",
                "/home/ada/.config/recode/pedals/p/run.sh",
            ),
            (
                "/home/ada/.local/share/recode/mcp-logins",
                "/home/ada/.local/share/recode/mcp-logins/s.json",
            ),
            (
                "/home/ada/.local/share/recode/pressings",
                "/home/ada/.local/share/recode/pressings/x",
            ),
            (
                "/home/ada/.local/share/recode/bots",
                "/home/ada/.local/share/recode/bots/b1/bot.json",
            ),
        ] {
            let elsewhere = GuardDirs {
                roots: vec![PathBuf::from(root)],
                ..dirs()
            };
            let guarded = GuardedSet::new(&GateSettings::default(), &elsewhere, false)
                .unwrap()
                .letting_project_copies_change_their_files(&elsewhere, false)
                .unwrap();
            assert!(guarded.check(&at(inside)).is_some(), "{inside}");
        }
        let swarm_copy = "/home/ada/.local/share/recode/swarms/s1/wt-builder";
        let in_swarm = GuardDirs {
            roots: vec![PathBuf::from(swarm_copy)],
            ..dirs()
        };
        let guarded = GuardedSet::new(&GateSettings::default(), &in_swarm, false)
            .unwrap()
            .letting_project_copies_change_their_files(&in_swarm, false)
            .unwrap();
        assert!(
            guarded
                .check(&at(&format!("{swarm_copy}/lib.rs")))
                .is_none()
        );

        // A project that holds the data folder does not lift its guard.
        let around = GuardDirs {
            roots: vec![PathBuf::from("/home/ada")],
            ..dirs()
        };
        let guarded = GuardedSet::new(&GateSettings::default(), &around, false)
            .unwrap()
            .letting_project_copies_change_their_files(&around, false)
            .unwrap();
        let secrets = at("/home/ada/.local/share/recode/secrets.json");
        assert!(guarded.check(&secrets).is_some());
    }

    fn at(path: &str) -> NormalPath {
        NormalPath {
            lexical: PathBuf::from(path),
            resolved: PathBuf::from(path),
        }
    }

    #[test]
    fn every_built_in_category_guards_its_files() {
        let guarded = set(&GateSettings::default());
        let cases: &[(&str, Option<&str>)] = &[
            // env_files
            ("/w/app/.env", Some("env_files")),
            ("/w/app/.env.local", Some("env_files")),
            ("/w/app/services/api/.env.production", Some("env_files")),
            ("/w/app/.envrc", Some("env_files")),
            ("/w/app/.env.example", None),
            ("/w/app/.env.sample", None),
            ("/w/app/.env.template", None),
            ("/w/app/.env.dist", None),
            ("/w/app/src/env.rs", None),
            ("/w/app/.environment", None),
            ("/w/app/dotenv/.envoy.yaml", None),
            // private_keys
            ("/w/app/certs/server.pem", Some("private_keys")),
            ("/w/app/certs/server.key", Some("private_keys")),
            ("/w/app/deploy/cert.crt", Some("private_keys")),
            ("/w/app/android/release.keystore", Some("private_keys")),
            ("/w/app/store.p12", Some("private_keys")),
            ("/w/app/keys/id_ed25519", Some("private_keys")),
            ("/w/app/keys/id_rsa", Some("private_keys")),
            ("/w/app/keys/id_rsa.pub", None),
            ("/w/app/src/key.rs", None),
            ("/w/app/src/keys.json", None),
            // ssh
            ("/home/ada/.ssh/authorized_keys", Some("ssh")),
            ("/home/ada/.ssh/config", Some("ssh")),
            ("/home/ada/.ssh", Some("ssh")),
            ("/srv/backup/.ssh/known_hosts", Some("ssh")),
            // gnupg
            ("/home/ada/.gnupg/trustdb.gpg", Some("gnupg")),
            // cloud_credentials
            ("/home/ada/.aws/credentials", Some("cloud_credentials")),
            ("/home/ada/.aws/config", Some("cloud_credentials")),
            ("/home/ada/.kube/config", Some("cloud_credentials")),
            (
                "/home/ada/.config/gcloud/credentials.db",
                Some("cloud_credentials"),
            ),
            ("/home/ada/.docker/config.json", Some("cloud_credentials")),
            ("/w/app/.aws/notes.md", None),
            // git_hosting
            ("/home/ada/.config/gh/hosts.yml", Some("git_hosting")),
            ("/home/ada/.gitconfig", Some("git_hosting")),
            ("/home/ada/.git-credentials", Some("git_hosting")),
            // net_credentials
            ("/home/ada/.netrc", Some("net_credentials")),
            ("/home/ada/.npmrc", Some("net_credentials")),
            ("/home/ada/.pypirc", Some("net_credentials")),
            ("/home/ada/.cargo/credentials.toml", Some("net_credentials")),
            ("/w/app/.netrc", Some("net_credentials")),
            ("/w/app/.npmrc", None),
            // git_internals
            ("/w/app/.git/config", Some("git_internals")),
            ("/w/app/.git/hooks/pre-commit", Some("git_internals")),
            ("/w/app/.git/modules/lib/config", Some("git_internals")),
            (
                "/w/app/.git/modules/lib/hooks/post-checkout",
                Some("git_internals"),
            ),
            ("/w/app/.git/HEAD", None),
            ("/w/app/.gitignore", None),
            ("/w/app/.github/workflows/ci.yml", None),
            // product_settings
            (
                "/home/ada/.config/recode/settings.json",
                Some("product_settings"),
            ),
            (
                "/home/ada/.config/recode/pedals/audit/run",
                Some("product_settings"),
            ),
            (
                "/home/ada/.config/recode/rack/tool",
                Some("product_settings"),
            ),
            (
                "/home/ada/.local/share/recode/secrets.json",
                Some("product_settings"),
            ),
            (
                "/home/ada/.local/share/recode/takes/tk_1/tape.jsonl",
                Some("product_settings"),
            ),
            ("/w/app/.recode/settings.json", Some("product_settings")),
            ("/home/ada/.config/recode/riffs/x/SKILL.md", None),
            ("/w/app/.recode/presets/review.md", None),
            // shell_startup
            ("/home/ada/.zshrc", Some("shell_startup")),
            ("/home/ada/.bashrc", Some("shell_startup")),
            ("/home/ada/.bash_profile", Some("shell_startup")),
            ("/home/ada/.profile", Some("shell_startup")),
            ("/home/ada/.config/fish/config.fish", Some("shell_startup")),
            ("/etc/profile", Some("shell_startup")),
            ("/etc/profile.d/x.sh", Some("shell_startup")),
            ("/w/app/.zshrc", None),
            // ordinary files
            ("/w/app/src/main.rs", None),
            ("/w/app/README.md", None),
            ("/tmp/scratch.txt", None),
        ];
        for (path, want) in cases {
            let got = guarded.check(&at(path));
            assert_eq!(
                got.as_ref().map(|hit| hit.category.as_str()),
                *want,
                "{path}"
            );
        }
        // Every category in the module table is exercised above, or below.
        let in_home = [
            ("/home/ada/Library/LaunchAgents/me.plist", "autostart"),
            ("/home/ada/.config/autostart/me.desktop", "autostart"),
            ("/home/ada/.config/systemd/user/me.service", "autostart"),
            (
                "/home/ada/.config/google-chrome/Default/Cookies",
                "browser_profiles",
            ),
            (
                "/home/ada/Library/Application Support/Microsoft Edge/Default/Cookies",
                "browser_profiles",
            ),
            ("/home/ada/Library/Safari/History.db", "browser_profiles"),
            (
                "/home/ada/snap/firefox/common/.mozilla/x",
                "browser_profiles",
            ),
            (
                "/home/ada/Library/Keychains/login.keychain-db",
                "password_stores",
            ),
            (
                "/home/ada/Library/Group Containers/2BUA8C4S2C.com.1password/x",
                "password_stores",
            ),
            (
                "/home/ada/.local/share/keyrings/login.keyring",
                "password_stores",
            ),
        ];
        for id in category_ids() {
            assert!(
                cases.iter().any(|(_, want)| *want == Some(id))
                    || in_home.iter().any(|(_, want)| *want == id),
                "no case for {id}"
            );
        }
        // These are for a project from which the file tools could get there.
        for root in ["/home/ada", "/home", "/"] {
            let around = GuardDirs {
                roots: vec![PathBuf::from(root)],
                ..dirs()
            };
            let guarded_there = GuardedSet::new(&GateSettings::default(), &around, false).unwrap();
            for (path, want) in in_home {
                let hit = guarded_there.check(&at(path));
                assert_eq!(hit.map(|hit| hit.category).as_deref(), Some(want), "{path}");
                assert!(guarded.check(&at(path)).is_none(), "{path} from {root}");
            }
            assert!(
                guarded_there
                    .check(&at("/home/ada/Documents/a.txt"))
                    .is_none()
            );
        }
    }

    #[test]
    fn unguarding_by_glob_exempts_only_what_it_matches() {
        let settings = GateSettings {
            unguarded_files: vec![
                "**/.env.local".into(),
                "certs/*.pem".into(),
                "~/.zshrc".into(),
            ],
            ..GateSettings::default()
        };
        let guarded = set(&settings);
        assert!(guarded.check(&at("/w/app/.env.local")).is_none());
        assert!(guarded.check(&at("/w/app/sub/.env.local")).is_none());
        assert!(guarded.check(&at("/w/app/.env")).is_some());
        assert!(guarded.check(&at("/w/app/certs/dev.pem")).is_none());
        assert!(guarded.check(&at("/w/app/other/dev.pem")).is_some());
        assert!(guarded.check(&at("/elsewhere/certs/dev.pem")).is_some());
        assert!(guarded.check(&at("/home/ada/.zshrc")).is_none());
        assert!(guarded.check(&at("/home/ada/.bashrc")).is_some());
    }

    #[test]
    fn unguarding_a_built_in_pattern_or_a_category_by_name() {
        let settings = GateSettings {
            unguarded_files: vec!["**/.env".into(), "private_keys".into()],
            ..GateSettings::default()
        };
        let guarded = set(&settings);
        // The exact built-in pattern removes just that pattern's files.
        assert!(guarded.check(&at("/w/app/.env")).is_none());
        assert!(guarded.check(&at("/w/app/.env.production")).is_some());
        // A category name switches the whole category off.
        assert!(guarded.check(&at("/w/app/certs/server.pem")).is_none());
        assert!(guarded.check(&at("/w/app/keys/id_rsa")).is_none());
        // Other categories are untouched: this key file is still inside ~/.ssh.
        assert_eq!(
            guarded
                .check(&at("/home/ada/.ssh/id_rsa"))
                .unwrap()
                .category,
            "ssh"
        );
        assert!(
            guarded
                .describe()
                .iter()
                .any(|line| line.starts_with("private_keys") && line.contains("off"))
        );
    }

    #[test]
    fn added_globs_guard_and_cannot_be_unguarded() {
        let settings = GateSettings {
            guarded_files: vec![
                "migrations/**".into(),
                "*.lock".into(),
                "~/notes/private.md".into(),
                "/etc/hosts".into(),
            ],
            unguarded_files: vec!["*.lock".into()],
            ..GateSettings::default()
        };
        let guarded = set(&settings);
        let hit = guarded.check(&at("/w/app/migrations/001.sql")).unwrap();
        assert_eq!(hit.category, "settings");
        assert_eq!(hit.pattern, "migrations/**");
        assert!(guarded.check(&at("/other/migrations/001.sql")).is_none());
        assert!(guarded.check(&at("/w/app/Cargo.lock")).is_some());
        assert!(guarded.check(&at("/anywhere/yarn.lock")).is_some());
        assert!(guarded.check(&at("/home/ada/notes/private.md")).is_some());
        assert!(guarded.check(&at("/etc/hosts")).is_some());
        assert!(guarded.check(&at("/w/app/src/lib.rs")).is_none());
    }

    #[test]
    fn both_forms_of_a_path_are_checked() {
        let guarded = set(&GateSettings::default());
        // A harmless-looking name that is a link into ~/.ssh.
        let hit = guarded
            .check(&NormalPath {
                lexical: PathBuf::from("/w/app/notes.txt"),
                resolved: PathBuf::from("/home/ada/.ssh/authorized_keys"),
            })
            .unwrap();
        assert_eq!(hit.category, "ssh");
        assert_eq!(hit.path, PathBuf::from("/w/app/notes.txt"));
        // A startup file that is a link into a dotfiles checkout.
        let hit = guarded
            .check(&NormalPath {
                lexical: PathBuf::from("/home/ada/.zshrc"),
                resolved: PathBuf::from("/home/ada/dotfiles/zshrc"),
            })
            .unwrap();
        assert_eq!(hit.category, "shell_startup");

        // Unguarding the name does not unguard what it points at.
        let settings = GateSettings {
            unguarded_files: vec!["notes.txt".into()],
            ..GateSettings::default()
        };
        let guarded = set(&settings);
        assert!(
            guarded
                .check(&NormalPath {
                    lexical: PathBuf::from("/w/app/notes.txt"),
                    resolved: PathBuf::from("/home/ada/.ssh/authorized_keys"),
                })
                .is_some()
        );
    }

    #[test]
    fn case_folding_follows_the_filesystem() {
        let folded = GuardedSet::new(&GateSettings::default(), &dirs(), true).unwrap();
        assert!(folded.check(&at("/w/app/.ENV")).is_some());
        assert!(folded.check(&at("/HOME/ADA/.SSH/config")).is_some());
        assert!(folded.check(&at("/w/app/.Env.Example")).is_none());
        let exact = set(&GateSettings::default());
        assert!(exact.check(&at("/w/app/.ENV")).is_none());
    }

    #[test]
    fn commands_may_not_read_credential_stores_that_exist_and_whose_category_is_on() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let data = temp.path().join("data");
        for dir in [".ssh", ".aws", ".config/gh", ".kube"] {
            fs::create_dir_all(home.join(dir)).unwrap();
        }
        fs::create_dir_all(&data).unwrap();
        for file in [
            ".ssh/id_ed25519",
            ".aws/credentials",
            ".gitconfig",
            ".npmrc",
        ] {
            fs::write(home.join(file), "x").unwrap();
        }
        fs::write(data.join(recode_core::names::SECRETS_FILE), "{}").unwrap();
        fs::write(data.join("recode.db"), "").unwrap();
        // A dangling link holds no secret, and the booth could not pin it.
        std::os::unix::fs::symlink(temp.path().join("nowhere"), home.join(".netrc")).unwrap();
        let dirs = GuardDirs {
            home: vec![home.clone()],
            data: vec![data.clone()],
            ..GuardDirs::default()
        };
        let real = |path: PathBuf| fs::canonicalize(path).unwrap();

        let all = GuardedSet::new(&GateSettings::default(), &dirs, false).unwrap();
        let hidden = all.command_unreadable();
        for store in [".ssh", ".aws", ".config/gh", ".kube"] {
            assert!(
                hidden.contains(&real(home.join(store))),
                "{store}: {hidden:?}"
            );
        }
        assert!(hidden.contains(&real(data.join(recode_core::names::SECRETS_FILE))));
        // Read by git, npm and builds, or not a credential store: commands still read these.
        for kept in [
            home.join(".gitconfig"),
            home.join(".npmrc"),
            home.join(".netrc"),
            data.join("recode.db"),
            home.join(".azure"),
        ] {
            assert!(
                !hidden
                    .iter()
                    .any(|path| path.ends_with(kept.file_name().unwrap())),
                "{kept:?}"
            );
        }

        let settings = GateSettings {
            unguarded_files: vec!["ssh".into()],
            ..GateSettings::default()
        };
        let without_ssh = GuardedSet::new(&settings, &dirs, false).unwrap();
        let hidden = without_ssh.command_unreadable();
        assert!(
            !hidden.contains(&real(home.join(".ssh"))),
            "switched off: {hidden:?}"
        );
        assert!(hidden.contains(&real(home.join(".aws"))));
    }

    #[test]
    fn commands_may_not_read_mcp_logins_leftover_key_copies_or_what_a_store_links_to() {
        use recode_core::names::{CHATGPT_AUTH_FILE, MCP_LOGINS_DIR, SECRETS_FILE};
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let data = temp.path().join("data");
        for dir in [".aws", ".ssh", "dotfiles/keys"] {
            fs::create_dir_all(home.join(dir)).unwrap();
        }
        fs::create_dir_all(data.join(MCP_LOGINS_DIR)).unwrap();
        fs::create_dir_all(data.join("takes")).unwrap();
        fs::write(data.join(MCP_LOGINS_DIR).join("server.json"), "{}").unwrap();
        // Left behind by a save that did not finish.
        let leftovers = [
            format!("{SECRETS_FILE}.tmp"),
            format!(".{CHATGPT_AUTH_FILE}.4242.tmp"),
        ];
        for name in &leftovers {
            fs::write(data.join(name), "{}").unwrap();
        }
        fs::write(data.join("recode.db.tmp"), "").unwrap();
        // A dotfiles manager links the files of a store to where it keeps them.
        fs::write(home.join("dotfiles/aws-credentials"), "x").unwrap();
        std::os::unix::fs::symlink(
            home.join("dotfiles/aws-credentials"),
            home.join(".aws/credentials"),
        )
        .unwrap();
        std::os::unix::fs::symlink(home.join("dotfiles/keys"), home.join(".ssh/keys")).unwrap();
        // Links deeper inside a store belong to tools (gcloud keeps a Python environment in its
        // folder that links to the system's Python), and a link out of the home folder leads to
        // programs, not to a dotfiles folder: hiding either would break commands.
        fs::create_dir_all(home.join(".aws/virtenv/bin")).unwrap();
        fs::write(home.join("dotfiles/python3"), "").unwrap();
        std::os::unix::fs::symlink(
            home.join("dotfiles/python3"),
            home.join(".aws/virtenv/bin/python3"),
        )
        .unwrap();
        fs::write(temp.path().join("tool"), "").unwrap();
        std::os::unix::fs::symlink(temp.path().join("tool"), home.join(".ssh/tool")).unwrap();
        // A link to the home folder, or to a folder that holds it, would hide everything.
        std::os::unix::fs::symlink(&home, home.join(".ssh/home")).unwrap();
        std::os::unix::fs::symlink(temp.path(), home.join(".aws/up")).unwrap();
        // Nor may it hide Recodeing's own data folder, here a second one in the home folder.
        let home_data = home.join(".local/share/recode");
        fs::create_dir_all(&home_data).unwrap();
        std::os::unix::fs::symlink(home.join(".local"), home.join(".ssh/local")).unwrap();
        // A link inside a store to elsewhere inside it adds nothing.
        fs::write(home.join(".ssh/id_ed25519"), "x").unwrap();
        std::os::unix::fs::symlink(home.join(".ssh/id_ed25519"), home.join(".ssh/id")).unwrap();
        let dirs = GuardDirs {
            home: vec![home.clone()],
            data: vec![data.clone(), home_data],
            ..GuardDirs::default()
        };
        let real = |path: PathBuf| fs::canonicalize(path).unwrap();

        let hidden = GuardedSet::new(&GateSettings::default(), &dirs, false)
            .unwrap()
            .command_unreadable();
        let mut expected = vec![
            real(data.join(MCP_LOGINS_DIR)),
            real(home.join("dotfiles/aws-credentials")),
            real(home.join("dotfiles/keys")),
        ];
        expected.extend(leftovers.iter().map(|name| real(data.join(name))));
        for path in &expected {
            assert!(hidden.contains(path), "{path:?}: {hidden:?}");
        }
        for kept in [data.join("takes"), data.join("recode.db.tmp")] {
            assert!(
                !hidden.contains(&real(kept.clone())),
                "{kept:?}: {hidden:?}"
            );
        }
        assert!(
            !hidden.contains(&real(home.join(".ssh/id_ed25519"))),
            "{hidden:?}"
        );
        for kept in [
            home.clone(),
            temp.path().to_path_buf(),
            home.join("dotfiles/python3"),
            temp.path().join("tool"),
            home.join(".local"),
        ] {
            assert!(
                !hidden.contains(&real(kept.clone())),
                "{kept:?}: {hidden:?}"
            );
        }
    }

    #[test]
    fn a_home_with_glob_characters_is_matched_literally() {
        let dirs = GuardDirs {
            home: vec![PathBuf::from("/home/a[d]a*")],
            ..GuardDirs::default()
        };
        let guarded = GuardedSet::new(&GateSettings::default(), &dirs, false).unwrap();
        assert!(guarded.check(&at("/home/a[d]a*/.zshrc")).is_some());
        assert!(guarded.check(&at("/home/ada/.zshrc")).is_none());
    }

    #[test]
    fn bad_globs_are_reported_with_the_pattern_as_written() {
        let settings = GateSettings {
            guarded_files: vec!["src/[".into()],
            ..GateSettings::default()
        };
        let error = GuardedSet::new(&settings, &dirs(), false).err().unwrap();
        assert!(
            matches!(&error, GateError::BadGlob { pattern, .. } if pattern == "src/["),
            "{error}"
        );
    }

    #[test]
    fn secret_reads_match_credentials_and_env_but_skip_normal_files() {
        let guarded = set(&GateSettings::default());
        assert_eq!(
            guarded
                .check_secret_read(&at("/w/app/.env"))
                .unwrap()
                .category,
            "env_files"
        );
        assert_eq!(
            guarded
                .check_secret_read(&at("/home/ada/.ssh/id_ed25519"))
                .unwrap()
                .category,
            "private_keys"
        );
        assert_eq!(
            guarded
                .check_secret_read(&at("/home/ada/.ssh/config"))
                .unwrap()
                .category,
            "ssh"
        );
        assert_eq!(
            guarded
                .check_secret_read(&at("/home/ada/.aws/credentials"))
                .unwrap()
                .category,
            "cloud_credentials"
        );
        // Safe template files and non-secret shell/repo files remain readable.
        assert!(
            guarded
                .check_secret_read(&at("/w/app/.env.example"))
                .is_none()
        );
        assert!(
            guarded
                .check_secret_read(&at("/w/app/src/lib.rs"))
                .is_none()
        );
        assert!(guarded.check_secret_read(&at("/home/ada/.zshrc")).is_none());
        assert!(guarded.check_secret_read(&at("/w/app/.git/HEAD")).is_none());
    }
}
