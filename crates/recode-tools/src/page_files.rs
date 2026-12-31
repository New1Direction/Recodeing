//! The files of a project that a page may have, in the browser of `verify_ui` and `check_page` and
//! in the previews of the dashboard.
//!
//! Both read files outside the command sandbox, for a page that a command may have written. So a
//! page gets what is in the project, and of that nothing whose name says that it holds a secret. A
//! link is followed when it leads to another place in the project, as those of `npm link` and pnpm
//! do.
//!
//! # Limits
//!
//! - Secrets are known by their names only ([`sensitive_project_path`]). In the person's home folder, or a folder that
//!   holds it, the files that the agents' tools never open are closed as well
//!   ([`closed_files`](recode_gate::home_folder::closed_files)).
//! - A second name of a file from elsewhere (a hard link) looks like a file of the project, and is
//!   one here. The sandbox lets no command make it.
//! - Outside Unix, a file that is changed for a link after it was looked at is followed.

use crate::files::project_path::{check_in_place, with_real_top};
use recode_core::Coded;
use recode_core::paths::{Dirs, sensitive_project_path};
use recode_ext::home_folder::wide;
use recode_gate::GuardedSet;
use recode_gate::home_folder::closed_files;
#[cfg(unix)]
use rustix::fs::{Mode, OFlags};
use std::fs::File;
use std::io::{ErrorKind, Read};
#[cfg(unix)]
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Why a page does not get a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NoFile {
    #[error("the project folder cannot be found")]
    NoFolder,
    #[error("it is outside the project")]
    Outside,
    #[error("its name says that it holds a secret")]
    Secret,
    #[error("there is no such file")]
    Missing,
    #[error("it is not a regular file")]
    NotAFile,
    #[error("it is larger than {} MiB", .most >> 20)]
    TooLarge { most: usize },
    #[error("it cannot be read")]
    Unreadable,
}

impl Coded for NoFile {
    fn code(&self) -> &'static str {
        match self {
            Self::NoFolder => "page_folder_missing",
            Self::Outside => "page_file_outside",
            Self::Secret => "page_file_secret",
            Self::Missing => "page_file_missing",
            Self::NotAFile => "page_file_not_regular",
            Self::TooLarge { .. } => "page_file_too_large",
            Self::Unreadable => "page_file_unreadable",
        }
    }
}

/// The files of one project.
#[derive(Clone)]
pub struct PageFiles {
    /// Its real path, which is what a real path can be compared with.
    folder: PathBuf,
    /// What stays closed as well when the project is the person's home folder, or holds it.
    closed: Option<Arc<GuardedSet>>,
}

impl PageFiles {
    /// The files in `folder`, which has to be resolved: none when a link took its place since, or that of one above it.
    pub fn of(folder: &Path) -> Result<PageFiles, NoFile> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        Self::for_person(folder, home.as_deref(), Dirs::from_env().ok().as_ref())
    }

    /// [`PageFiles::of`] for a person with this home folder. `own` are Recodeing's folders.
    pub fn for_person(
        folder: &Path,
        home: Option<&Path>,
        own: Option<&Dirs>,
    ) -> Result<PageFiles, NoFile> {
        check_in_place(folder).map_err(|_| NoFile::NoFolder)?;
        match (with_real_top(folder), folder.canonicalize()) {
            // They differ when a link was put there after the look.
            (Ok(folder), Ok(found)) if folder == found => Ok(PageFiles {
                closed: closed(&folder, home, own)?,
                folder,
            }),
            _ => Err(NoFile::NoFolder),
        }
    }

    /// The real path of a file that a page may have. `asked` is a path in the project, or a whole one.
    pub fn find(&self, asked: &Path) -> Result<PathBuf, NoFile> {
        self.inside(asked).map(|inside| self.folder.join(inside))
    }

    /// What is in a file that a page may have, up to `most` bytes.
    pub fn read(&self, asked: &Path, most: usize) -> Result<Vec<u8>, NoFile> {
        let file = open_beneath(&self.folder, &self.inside(asked)?).map_err(why)?;
        let about = file.metadata().map_err(why)?;
        if !about.is_file() {
            return Err(NoFile::NotAFile);
        }
        let mut content = Vec::new();
        // It can grow while it is read.
        file.take(most as u64 + 1)
            .read_to_end(&mut content)
            .map_err(why)?;
        if content.len() > most {
            return Err(NoFile::TooLarge { most });
        }
        Ok(content)
    }

    /// Where in the project a file really is.
    fn inside(&self, asked: &Path) -> Result<PathBuf, NoFile> {
        let place = self.folder.join(asked);
        // Said of a file that is not there as well.
        let asked = place.strip_prefix(&self.folder);
        if asked.is_ok_and(|inside| self.is_private(inside)) {
            return Err(NoFile::Secret);
        }
        let real = place
            .canonicalize()
            .map_err(|error| self.not_found(&place, error))?;
        let inside = real
            .strip_prefix(&self.folder)
            .map_err(|_| NoFile::Outside)?;
        if self.is_private(inside) {
            return Err(NoFile::Secret);
        }
        Ok(inside.to_path_buf())
    }

    /// Whether a path in the project is one that no page has a use for.
    fn is_private(&self, inside: &Path) -> bool {
        let is_git = |part: Component<'_>| part.as_os_str().eq_ignore_ascii_case(".git");
        let closed = self.closed.as_ref();
        sensitive_project_path(inside)
            || inside.components().any(is_git)
            || closed.is_some_and(|closed| closed.is_guarded(&self.folder.join(inside)))
    }

    /// The answer for a file that is not there or cannot be reached. A path that leads outside gets
    /// the one it would get if there were a file: otherwise a page could find out what is there.
    fn not_found(&self, place: &Path, error: std::io::Error) -> NoFile {
        for above in place.ancestors() {
            match above.canonicalize() {
                Ok(real) if real.starts_with(&self.folder) => return why(error),
                Ok(_) => break,
                Err(_) if above.is_symlink() => break,
                Err(_) => {}
            }
        }
        NoFile::Outside
    }
}

/// What is closed in `folder` because of the person's home folder. Nothing is open when that cannot be told.
fn closed(
    folder: &Path,
    home: Option<&Path>,
    own: Option<&Dirs>,
) -> Result<Option<Arc<GuardedSet>>, NoFile> {
    let Some(home) = home.filter(|home| wide(folder, Some(home)).is_some()) else {
        return Ok(None);
    };
    let closed = closed_files(folder, home, own).map_err(|_| NoFile::Unreadable)?;
    Ok(Some(Arc::new(closed)))
}

fn why(error: std::io::Error) -> NoFile {
    match error.kind() {
        ErrorKind::NotFound => NoFile::Missing,
        _ => NoFile::Unreadable,
    }
}

/// Opens a file without following a link at any part of its path. The path was found to have none,
/// and a command that still runs can put one there since.
#[cfg(unix)]
fn open_beneath(folder: &Path, inside: &Path) -> std::io::Result<File> {
    let how = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY;
    open_inside(File::from(open_folder(folder, how)?), inside)
}

/// Opens what is at `inside`, a path without `..`, in an open folder. A link is not followed.
#[cfg(unix)]
pub(crate) fn open_inside(folder: File, inside: &Path) -> std::io::Result<File> {
    use rustix::fs::openat;
    // A pipe or a device is opened as well, and must not be waited for.
    let how = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let mut at = OwnedFd::from(folder);
    for part in inside.components() {
        at = openat(&at, part.as_os_str(), how | OFlags::NOFOLLOW, Mode::empty())?;
    }
    Ok(File::from(at))
}

/// Opens a folder without following a link on the way to it.
#[cfg(target_vendor = "apple")]
pub(crate) fn open_folder(folder: &Path, how: OFlags) -> rustix::io::Result<OwnedFd> {
    rustix::fs::open(folder, how | OFlags::NOFOLLOW_ANY, Mode::empty())
}

/// Opens a folder without following a link on the way to it. A system that cannot do that has no sandbox either, and so
/// no command that could put one there.
#[cfg(all(unix, not(target_vendor = "apple")))]
pub(crate) fn open_folder(folder: &Path, how: OFlags) -> rustix::io::Result<OwnedFd> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{CWD, ResolveFlags, openat2};
        use rustix::io::Errno;
        match openat2(CWD, folder, how, Mode::empty(), ResolveFlags::NO_SYMLINKS) {
            Err(Errno::NOSYS | Errno::PERM) => {}
            opened => return opened,
        }
    }
    rustix::fs::open(folder, how | OFlags::NOFOLLOW, Mode::empty())
}

#[cfg(not(unix))]
fn open_beneath(folder: &Path, inside: &Path) -> std::io::Result<File> {
    File::open(folder.join(inside))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::{AtomicBool, Ordering};

    const MOST: usize = 1024;

    struct Place {
        _temp: tempfile::TempDir,
        project: PathBuf,
        outside: PathBuf,
        files: PageFiles,
    }

    /// A project, and a folder beside it with a file that no page may have.
    fn place() -> Place {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        let (project, outside) = (top.join("project"), top.join("outside"));
        for folder in [
            &project.join("src/deep"),
            &project.join(".recode"),
            &outside,
        ] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(project.join("src/deep/a.js"), "own").unwrap();
        fs::write(project.join(".recode/notes.txt"), "of the program").unwrap();
        fs::write(outside.join("key.txt"), "private").unwrap();
        Place {
            _temp: temp,
            files: PageFiles::of(&project).unwrap(),
            project,
            outside,
        }
    }

    impl Place {
        fn read(&self, asked: impl AsRef<Path>) -> Result<String, NoFile> {
            let content = self.files.read(asked.as_ref(), MOST)?;
            Ok(String::from_utf8(content).unwrap())
        }

        fn link(&self, name: &str, to: impl AsRef<Path>) {
            symlink(to, self.project.join(name)).unwrap();
        }
    }

    #[test]
    fn a_page_gets_the_files_of_the_project() {
        let place = place();
        // As `npm link` and pnpm have them.
        place.link("linked", place.project.join("src"));
        place.link("src/again.js", "deep/a.js");
        fs::hard_link(
            place.project.join("src/deep/a.js"),
            place.project.join("second.js"),
        )
        .unwrap();
        for asked in [
            "src/deep/a.js",
            "./src/deep/a.js",
            "linked/deep/a.js",
            "linked/again.js",
            "second.js",
        ] {
            assert_eq!(place.read(asked).as_deref(), Ok("own"), "{asked}");
        }
        let whole = place.project.join("linked/again.js");
        assert_eq!(place.read(&whole).as_deref(), Ok("own"));
        let real = place.project.join("src/deep/a.js");
        assert_eq!(place.files.find(&whole), Ok(real));
    }

    #[test]
    fn no_path_leads_out_of_the_project() {
        let place = place();
        place.link("direct.txt", place.outside.join("key.txt"));
        place.link("folder", &place.outside);
        place.link("up", "..");
        place.link("twice.txt", "folder/key.txt");
        for asked in [
            "direct.txt",
            "folder/key.txt",
            "up/outside/key.txt",
            "twice.txt",
        ] {
            assert_eq!(place.read(asked), Err(NoFile::Outside), "{asked}");
        }
        let whole = place.outside.join("key.txt");
        assert_eq!(place.read(whole), Err(NoFile::Outside));
        assert!(place.read("../outside/key.txt").is_err());
        assert!(place.read("src/../../outside/key.txt").is_err());
    }

    #[test]
    fn a_file_whose_name_says_that_it_holds_a_secret_is_kept() {
        let place = place();
        place.link("state", ".recode");
        place.link("open.txt", ".env.local");
        for name in [".env.local", "server.pem", ".git/HEAD", "src/.ssh/id"] {
            let path = place.project.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "private").unwrap();
            assert_eq!(place.read(name), Err(NoFile::Secret), "{name}");
        }
        for asked in ["state/notes.txt", "open.txt", "none/.env"] {
            assert_eq!(place.read(asked), Err(NoFile::Secret), "{asked}");
        }
    }

    /// The agent's tools do not open these, and a page that the agent wrote is no way around that.
    #[test]
    fn a_page_gets_no_more_of_a_home_folder_than_the_agents_tools() {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        let home = top.join("ada");
        let closed = [
            ".zshrc",
            ".local/share/recode/recode.db",
            ".config/google-chrome/Default/Cookies",
            "Library/Application Support/Google/Chrome/Default/Cookies",
            "Library/Keychains/login.keychain-db",
            "code/app/.env",
        ];
        let open = ["notes.txt", "code/app/index.html", ".vimrc"];
        for name in closed.iter().chain(&open) {
            fs::create_dir_all(home.join(name).parent().unwrap()).unwrap();
            fs::write(home.join(name), "own").unwrap();
        }
        symlink(".zshrc", home.join("look.txt")).unwrap();
        symlink("Library/Keychains", home.join("keys")).unwrap();
        let own = Dirs::resolve(|name| (name == "HOME").then(|| home.display().to_string()));
        let own = own.unwrap();

        for (folder, before) in [(&home, ""), (&top, "ada/")] {
            let files = PageFiles::for_person(folder, Some(&home), Some(&own)).unwrap();
            let read = |name: &str| files.read(Path::new(&format!("{before}{name}")), MOST);
            for name in closed.iter().chain(&["look.txt", "keys/login.keychain-db"]) {
                assert_eq!(read(name), Err(NoFile::Secret), "{before}{name}");
            }
            for name in open {
                assert_eq!(read(name).as_deref(), Ok(&b"own"[..]), "{before}{name}");
            }
        }
        // In a project below it, the name alone counts, as before.
        let app = home.join("code/app");
        let files = PageFiles::for_person(&app, Some(&home), Some(&own)).unwrap();
        assert!(files.read(Path::new("index.html"), MOST).is_ok());
        assert_eq!(files.read(Path::new(".env"), MOST), Err(NoFile::Secret));
    }

    /// Where `ID_RSA` is the name of `id_rsa` as well, so are others, such as one with a long s.
    #[test]
    fn a_secret_is_kept_under_every_spelling_of_its_name() {
        let place = place();
        fs::write(place.project.join("id_rsa"), "private").unwrap();
        fs::write(place.project.join(".env"), "private").unwrap();
        for asked in ["ID_RSA", "id_r\u{17f}a", ".ENV"] {
            let answer = place.read(asked);
            assert!(
                matches!(answer, Err(NoFile::Secret | NoFile::Missing)),
                "{asked}: {answer:?}"
            );
        }
    }

    #[test]
    fn only_a_regular_file_that_is_not_too_large_is_read() {
        let place = place();
        fs::write(place.project.join("full"), vec![b'x'; MOST]).unwrap();
        fs::write(place.project.join("over"), vec![b'x'; MOST + 1]).unwrap();
        let pipe = place.project.join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        assert_eq!(place.read("full").unwrap().len(), MOST);
        assert_eq!(place.read("over"), Err(NoFile::TooLarge { most: MOST }));
        for asked in ["src", "", "pipe"] {
            assert_eq!(place.read(asked), Err(NoFile::NotAFile), "{asked}");
        }
        assert_eq!(
            NoFile::TooLarge { most: 12 << 20 }.to_string(),
            "it is larger than 12 MiB"
        );
    }

    /// The sandbox does not tell a command which keys there are, so a page is not told either.
    #[test]
    fn a_page_does_not_learn_what_there_is_outside() {
        let place = place();
        place.link("folder", &place.outside);
        place.link("nowhere.txt", place.outside.join("none.txt"));
        place.link("lost", place.outside.join("none"));
        let closed = place.outside.join("closed");
        fs::create_dir(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        let too_long = format!("folder/{}", "x".repeat(300));
        for asked in [
            "folder/none.txt",
            "nowhere.txt",
            "lost/none.txt",
            // A file that is there is no folder, and a folder that is there can be closed.
            "folder/key.txt/none.txt",
            "folder/closed/none.txt",
            &too_long,
        ] {
            assert_eq!(place.read(asked), Err(NoFile::Outside), "{asked}");
        }
        for asked in ["none/none.txt", "key.txt/none.txt", "closed/none.txt"] {
            let whole = place.outside.join(asked);
            assert_eq!(place.read(whole), Err(NoFile::Outside), "{asked}");
        }
        for asked in ["none.txt", "none/none.txt"] {
            assert_eq!(place.read(asked), Err(NoFile::Missing), "{asked}");
        }
        let below_a_file = place.read("src/deep/a.js/none.txt");
        assert_eq!(below_a_file, Err(NoFile::Unreadable));
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// A project inside `above`, and one that looks the same inside `outside`. The project can be a worktree in
    /// another one, whose commands may change `above`.
    struct Nested {
        _temp: tempfile::TempDir,
        top: PathBuf,
        project: PathBuf,
    }

    fn nested() -> Nested {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        for (folder, content) in [("above/project", "own"), ("outside/project", "private")] {
            fs::create_dir_all(top.join(folder)).unwrap();
            fs::write(top.join(folder).join("a.txt"), content).unwrap();
        }
        symlink(top.join("outside"), top.join("link")).unwrap();
        Nested {
            _temp: temp,
            project: top.join("above/project"),
            top,
        }
    }

    impl Nested {
        /// Puts the link to `outside` in the place of `above`, or takes it away again, in one step.
        fn swap(&self) {
            use rustix::fs::{CWD, RenameFlags, renameat_with};
            let (above, link) = (self.top.join("above"), self.top.join("link"));
            renameat_with(CWD, &above, CWD, &link, RenameFlags::EXCHANGE).unwrap();
        }
    }

    #[test]
    fn a_folder_is_not_looked_for_through_a_link_that_took_the_place_of_one_above_it() {
        let nested = nested();
        let before = PageFiles::of(&nested.project).unwrap();

        nested.swap();

        assert_eq!(PageFiles::of(&nested.project).err(), Some(NoFile::NoFolder));
        let asked = Path::new("a.txt");
        assert_eq!(before.read(asked, MOST), Err(NoFile::Outside));
    }

    #[test]
    fn a_folder_above_that_changes_while_a_file_is_read_is_not_followed() {
        let nested = nested();
        let files = PageFiles::of(&nested.project).unwrap();
        let ended = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !ended.load(Ordering::Relaxed) {
                    nested.swap();
                }
            });
            let read = (0..40_000).filter_map(|_| files.read(Path::new("a.txt"), MOST).ok());
            let (own, others): (Vec<_>, Vec<_>) = read.partition(|content| content == b"own");
            ended.store(true, Ordering::Relaxed);
            assert!(!own.is_empty(), "nothing was read at all");
            assert_eq!(others.len(), 0, "read from outside");
        });
    }

    #[test]
    fn a_folder_that_changes_while_it_is_looked_for_is_not_another_one() {
        let nested = nested();
        let ended = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !ended.load(Ordering::Relaxed) {
                    nested.swap();
                }
            });
            let found = (0..40_000).filter_map(|_| PageFiles::of(&nested.project).ok());
            let (own, others): (Vec<_>, Vec<_>) =
                found.partition(|files| files.folder == nested.project);
            ended.store(true, Ordering::Relaxed);
            assert!(!own.is_empty(), "it was never found at all");
            assert_eq!(others.len(), 0, "another folder than the project");
        });
    }

    /// A command that still runs changes a file, and a folder, for a link and back all the time.
    #[test]
    fn a_link_that_comes_after_the_look_is_not_followed() {
        let place = place();
        let (file, folder) = (place.project.join("a.txt"), place.project.join("b"));
        let own = place.project.join("own");
        fs::create_dir(&own).unwrap();
        fs::write(own.join("key.txt"), "own").unwrap();
        fs::write(&file, "own").unwrap();
        fs::rename(&own, &folder).unwrap();
        let ended = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let next = place.project.join("next");
                while !ended.load(Ordering::Relaxed) {
                    symlink(place.outside.join("key.txt"), &next).unwrap();
                    fs::rename(&next, &file).unwrap();
                    fs::rename(&folder, &own).unwrap();
                    symlink(&place.outside, &folder).unwrap();
                    fs::remove_file(&folder).unwrap();
                    fs::rename(&own, &folder).unwrap();
                    fs::write(&next, "own").unwrap();
                    fs::rename(&next, &file).unwrap();
                }
            });
            let mut given = 0;
            for _ in 0..20_000 {
                for asked in ["a.txt", "b/key.txt"] {
                    match place.read(asked) {
                        Ok(content) => {
                            given += 1;
                            if content != "own" {
                                ended.store(true, Ordering::Relaxed);
                                panic!("{asked} is read from outside");
                            }
                        }
                        Err(_) => std::hint::spin_loop(),
                    }
                }
            }
            ended.store(true, Ordering::Relaxed);
            assert!(given > 0, "nothing was read at all");
        });
    }
}
