//! A cache for a tool that cannot work without one, in a place that commands in the booth can write.
//!
//! Some tools keep a cache in the person's home folder and stop when they cannot write it. The booth makes
//! that folder read-only, and what the tool prints then sends whoever reads it the wrong way: see
//! [`super::go_cache`] and [`super::npm_cache`].
//!
//! Commands do not get to write the person's cache: one could leave something there that the person later
//! runs outside the booth. The temp folder is no place for it either, as commands of every project may write
//! there. So each project gets a cache of its own in Recodeing's cache folder, and only that project's
//! commands may write it.
//!
//! # Limits
//!
//! - A project's first command with a tool fills its cache again.
//! - A project is a folder. A second worktree of the same repository has caches of its own.
//! - A command that starts a tool in another way, from a folder without one of its files, is not noticed.
//! - A cache that cannot be made leaves the tool as it was, and its own message says what is wrong.

use recode_core::paths::Dirs;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A cache nobody used for this long is removed when another project gets its first one.
const KEEP: Duration = Duration::from_secs(3 * 86_400);

/// Reads a variable of this process. An empty one counts as not set.
type Vars<'a> = &'a dyn Fn(&str) -> Option<OsString>;

/// A tool, and what shows that a command uses it.
pub(super) struct Tool {
    /// The folder in Recodeing's cache folder that holds this tool's caches.
    pub folder: &'static str,
    /// The variable that tells the tool where its cache is.
    pub variable: &'static str,
    pub programs: &'static [&'static str],
    /// The files a folder has when its commands use the tool.
    pub files: &'static [&'static str],
    /// Where the tool keeps its cache when nothing says otherwise.
    pub usual: fn(Vars<'_>) -> Option<PathBuf>,
}

/// Where a command runs, and what the booth lets it write besides that and the temp folder.
pub(super) struct Place<'a> {
    pub root: &'a Path,
    pub cwd: &'a Path,
    pub writable: &'a [PathBuf],
    /// The project is the person's home folder, or holds it: the booth keeps the settings and caches of
    /// programs there as they are.
    pub holds_home: bool,
}

impl Place<'_> {
    /// The folders in which a command may write the cache a tool usually has.
    fn open(&self) -> Vec<PathBuf> {
        let mut open = self.writable.to_vec();
        open.push(std::env::temp_dir());
        if !self.holds_home {
            open.push(self.root.to_path_buf());
        }
        open
    }
}

const TOOLS: [Tool; 2] = [super::go_cache::GO, super::npm_cache::NPM];

/// The caches for a confined `command`, made if they were not there, each with its tool's variable. A tool has none
/// when the command has no use for it, can write its usual cache, or has a cache named already: in its own text, or
/// in `env` by a person who lets commands have that variable.
pub(super) fn for_command(
    command: &str,
    place: &Place<'_>,
    env: &[(OsString, OsString)],
) -> Vec<(&'static str, PathBuf)> {
    let wanted = |tool: &&Tool| tool.is_used(command, place) && !tool.is_named(command, env);
    let mut wanted = TOOLS.iter().filter(wanted).peekable();
    if wanted.peek().is_none() {
        return Vec::new();
    }
    let open = place.open();
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let out_of_reach =
        |tool: &&Tool| !(tool.usual)(&var).is_some_and(|usual| is_inside(&usual, &open));
    let Ok(dirs) = Dirs::from_env() else {
        return Vec::new();
    };
    let made = |tool: &Tool| make(&dirs.cache.join(tool.folder), place.root, KEEP).ok();
    wanted
        .filter(out_of_reach)
        .filter_map(|tool| Some((tool.variable, made(tool)?)))
        .collect()
}

impl Tool {
    fn is_used(&self, command: &str, place: &Place<'_>) -> bool {
        let part_of_a_name = |c: char| c.is_alphanumeric() || "_-./".contains(c);
        let names_it = command
            .split(|c| !part_of_a_name(c))
            .filter_map(|word| word.rsplit('/').next())
            .any(|name| self.programs.contains(&name));
        let has_file = |folder: &Path| self.files.iter().any(|name| folder.join(name).is_file());
        names_it || has_file(place.root) || has_file(place.cwd)
    }

    fn is_named(&self, command: &str, env: &[(OsString, OsString)]) -> bool {
        let variable = self.variable.to_ascii_lowercase();
        is_set(env, self.variable)
            || command
                .to_ascii_lowercase()
                .contains(&format!("{variable}="))
    }
}

/// Whether `env` has the variable `name`. npm reads its own in any case, and nobody has another tool's twice.
pub(super) fn is_set(env: &[(OsString, OsString)], name: &str) -> bool {
    env.iter().any(|(set, _)| set.eq_ignore_ascii_case(name))
}

fn is_inside(path: &Path, folders: &[PathBuf]) -> bool {
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let path = real(path);
    folders.iter().any(|folder| path.starts_with(real(folder)))
}

/// The cache of the project at `root` under `folder`. The note beside it says whose it is, and by its
/// time when it was last used. It is not in the cache: commands may write there, and could put a
/// link in its place that leads this write elsewhere.
fn make(folder: &Path, root: &Path, keep: Duration) -> std::io::Result<PathBuf> {
    let root = std::fs::canonicalize(root)?;
    let digest = recode_ffi::sha256(root.as_os_str().as_encoded_bytes());
    let name = hex::encode(&digest[..8]);
    let cache = folder.join(&name);
    if !cache.is_dir() {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&cache)?;
        remove_unused(folder, &name, keep);
    }
    let note = format!("{}\n", root.display());
    std::fs::write(folder.join(format!("{name}.project")), note)?;
    Ok(cache)
}

fn remove_unused(folder: &Path, mine: &str, keep: Duration) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for note in entries.flatten().map(|entry| entry.path()) {
        let is_note = note.extension().is_some_and(|kind| kind == "project");
        let used = std::fs::metadata(&note).and_then(|note| note.modified());
        let unused = used.is_ok_and(|used| used.elapsed().is_ok_and(|ago| ago > keep));
        if is_note && unused && note.file_stem().is_some_and(|name| name != mine) {
            // The note goes last, so that a cache that could not be removed is tried again.
            let cache = note.with_extension("");
            if !cache.exists() || std::fs::remove_dir_all(&cache).is_ok() {
                let _ = std::fs::remove_file(&note);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(root: &Path) -> Place<'_> {
        Place {
            root,
            cwd: root,
            writable: &[],
            holds_home: false,
        }
    }

    #[test]
    fn a_tool_is_known_by_its_name_or_by_a_file_where_the_command_runs() {
        let root = tempfile::tempdir().unwrap();
        let web = root.path().join("web");
        std::fs::create_dir(&web).unwrap();
        let used = |command: &str, cwd: &Path| -> Vec<&str> {
            let place = Place {
                cwd,
                ..place(root.path())
            };
            let used = TOOLS.iter().filter(|tool| tool.is_used(command, &place));
            used.map(|tool| tool.folder).collect()
        };
        for (command, tools) in [
            ("go test ./...", &["go"][..]),
            ("cd a && go vet", &["go"]),
            ("(/usr/local/go/bin/go run .)", &["go"]),
            ("gotestsum", &["go"]),
            ("npm ci", &["npm"]),
            ("CI=1 npx --yes cowsay hi | head -3", &["npm"]),
            ("go generate && npm test", &["go", "npm"]),
            ("cargo test", &[]),
            ("ls go.d npm-debug.log", &[]),
            ("echo let-go pnpm", &[]),
            ("make test", &[]),
        ] {
            assert_eq!(used(command, root.path()), tools, "{command}");
        }
        std::fs::write(web.join("package.json"), "{}").unwrap();
        assert!(used("make test", root.path()).is_empty());
        assert_eq!(used("make test", &web), ["npm"]);
        std::fs::write(root.path().join("go.mod"), "module x\n").unwrap();
        assert_eq!(used("make test", root.path()), ["go"]);
        assert_eq!(used("make test", &web), ["go", "npm"]);
    }

    #[test]
    fn a_command_that_names_its_own_cache_keeps_it() {
        let root = tempfile::tempdir().unwrap();
        let env = |name: &str| vec![(name.into(), "/x".into())];
        for (command, env) in [
            ("GOCACHE=/x go test", Vec::new()),
            ("npm_config_cache=/x npm ci", Vec::new()),
            ("NPM_CONFIG_CACHE=/x npm ci", Vec::new()),
            ("go test", env("GOCACHE")),
            ("npm ci", env("npm_config_cache")),
            ("npm ci", env("NPM_CONFIG_CACHE")),
        ] {
            let caches = for_command(command, &place(root.path()), &env);
            assert!(caches.is_empty(), "{command}: {caches:?}");
        }
    }

    #[test]
    fn a_usual_cache_that_commands_may_write_stays_in_use() {
        let top = tempfile::tempdir().unwrap();
        let home = top.path().join("home");
        let var = |name: &str| (name == "HOME").then(|| home.clone().into_os_string());
        for (tool, end) in TOOLS.iter().zip(["go-build", ".npm"]) {
            let usual = (tool.usual)(&var).unwrap();
            assert!(usual.starts_with(&home) && usual.ends_with(end));
            std::fs::create_dir_all(&usual).unwrap();
            let above = usual.parent().unwrap().to_path_buf();
            assert!(is_inside(&usual, &[above]));
            assert!(!is_inside(&usual, &[top.path().join("project")]));
        }
    }

    #[test]
    fn a_cache_in_the_home_folder_is_out_of_reach_when_that_folder_is_the_project() {
        let home = Path::new("/home/ada");
        let usual = home.join(".npm");
        let of_the_home_folder = Place {
            holds_home: true,
            ..place(home)
        };

        assert!(is_inside(&usual, &place(home).open()));
        assert!(!is_inside(&usual, &of_the_home_folder.open()));
    }

    #[test]
    fn a_project_keeps_its_cache_and_unused_ones_go() {
        let top = tempfile::tempdir().unwrap();
        let folder = top.path().join("go");
        let make = |name: &str, keep: Duration| {
            let root = top.path().join(name);
            std::fs::create_dir_all(&root).unwrap();
            make(&folder, &root, keep).unwrap()
        };
        let one = make("one", KEEP);
        std::fs::write(one.join("built"), "x").unwrap();
        let two = make("two", KEEP);
        assert_ne!(one, two);
        assert!(one.join("built").exists(), "used a moment ago");
        assert_eq!(make("two", Duration::ZERO), two);
        assert!(one.exists(), "only a first command looks for unused ones");
        std::thread::sleep(Duration::from_millis(20));
        let three = make("three", Duration::ZERO);
        assert!(three.is_dir() && !one.exists() && !two.exists());
        assert_eq!(
            std::fs::read_dir(&folder).unwrap().count(),
            2,
            "a cache and its note"
        );
        // Someone removed the cache and left its old note: the new one is not taken for unused.
        std::fs::remove_dir(&three).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert!(make("three", Duration::ZERO).is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&three).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    /// What is in the cache is the project's to change, so nothing is written through it.
    #[cfg(unix)]
    #[test]
    fn a_link_that_a_command_left_is_not_followed() {
        let top = tempfile::tempdir().unwrap();
        let mine = top.path().join("mine");
        std::fs::create_dir(&mine).unwrap();
        std::fs::write(mine.join("file"), "mine").unwrap();
        let cache = make(&top.path().join("go"), top.path(), KEEP).unwrap();
        for name in ["used", "project", "trim.txt"] {
            std::os::unix::fs::symlink(mine.join("file"), cache.join(name)).unwrap();
        }
        std::os::unix::fs::symlink(&mine, cache.join("folder")).unwrap();
        make(&top.path().join("go"), top.path(), KEEP).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let other = top.path().join("other");
        std::fs::create_dir(&other).unwrap();
        make(&top.path().join("go"), &other, Duration::ZERO).unwrap();
        assert!(!cache.exists());
        assert_eq!(std::fs::read_to_string(mine.join("file")).unwrap(), "mine");
    }
}
