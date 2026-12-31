//! The private Git repository that holds a project's checkpoints.
//!
//! It is `checkpoints/<hash of the project's path>.git` in Recodeing's data folder, and only the person
//! can open it. The project is its work tree, so the project's own repository is read and never written.
//! Files are kept byte for byte: `info/attributes` outranks every other attributes file and turns off
//! line endings, filters, `ident` and encodings, and neither the person's Git settings nor hooks apply.
//! What the project's last commit has is not stored again but read from the project's objects. A folder without a
//! repository has a store of the same kind, with all of its files ([`Store::open_plain`]).
//!
//! Its index lasts, so files that did not change are not read again. A few files, also those of another
//! folder, are saved with a second one ([`Store::aside`]). One process at a time works here, held by a lock
//! that ends with the process, so a lock file Git left behind belongs to nobody.

use super::SnapshotError;
use crate::project_git::{look, os_str};
use recode_tape::checkout::{Checkout, git_command, private};
use recode_tools::check_in_place;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::process::Command;

const GIT_TIMEOUT: Duration = Duration::from_secs(300);
const LOCK_WAIT: Duration = Duration::from_secs(30);
const LOCK_RETRY: Duration = Duration::from_millis(50);
const FOLDER: &str = "checkpoints";
/// Written last when a repository is made, so one without it is not finished.
const ATTRIBUTES: &str = "info/attributes";
const LAST_LOOK: &str = "last-look";
const INDEX: &str = "index";
const INDEX_ASIDE: &str = "index-aside";
const AS_IT_IS: &str = "* -text -filter -ident !eol !working-tree-encoding\n";
/// Git older than 2.32 reads the person's settings whatever it is told, so the ones that matter are
/// also set here. Older ones ignore those about flushing to disk.
const SETTINGS: [&str; 15] = [
    "core.bare=false",
    "core.autocrlf=false",
    "core.safecrlf=false",
    "core.fileMode=true",
    "core.symlinks=true",
    "core.ignoreCase=false",
    // Names are as their folders list them.
    "core.precomposeUnicode=false",
    "core.sparseCheckout=false",
    "core.hooksPath=/dev/null",
    "core.fsmonitor=",
    "core.fsync=all",
    "core.fsyncMethod=batch",
    "i18n.commitEncoding=UTF-8",
    "commit.gpgSign=false",
    "gc.auto=0",
];

/// Whether Git may use what the project's own repository has.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Objects {
    Own,
    AndTheProjects,
}

/// Who says which files belong to the project.
#[derive(Clone, Debug)]
pub(in crate::changes_api) enum Belonging {
    /// Its Git.
    Git,
    /// Their names, in a folder without a repository ([`recode_ext::folder_files`]).
    Names { home: Option<PathBuf> },
}

#[derive(Debug)]
pub(in crate::changes_api) struct Store {
    /// The work tree: the project, or another folder while its files are saved.
    project: PathBuf,
    /// The project itself, whose repository can be asked. Another folder can have one that nobody vouches for.
    owner: PathBuf,
    dir: PathBuf,
    belonging: Belonging,
    /// The project's objects, as Git takes them in its environment. Empty when it has none.
    borrowed: OsString,
    index: &'static str,
    /// Held for as long as this value or one made from it lives. `None` when it is only read.
    _lock: Option<Arc<File>>,
}

impl Store {
    /// The repository for `project`, made when it is not there yet, for this process alone.
    pub async fn open(data: &Path, project: &Path) -> Result<Self, SnapshotError> {
        Self::open_as(data, project, Belonging::Git).await
    }

    /// The same for a folder that has no repository. `home` is the person's home folder, of which no copy is made.
    pub async fn open_plain(
        data: &Path,
        project: &Path,
        home: Option<PathBuf>,
    ) -> Result<Self, SnapshotError> {
        if !recode_tape::checkout::is_git_there() {
            return Err(SnapshotError::NoProgram);
        }
        Self::open_as(data, project, Belonging::Names { home }).await
    }

    async fn open_as(
        data: &Path,
        project: &Path,
        belonging: Belonging,
    ) -> Result<Self, SnapshotError> {
        let project = in_place(project)?;
        let dir = folder_of(data, &project)?;
        private_folder(&dir).map_err(files)?;
        // Without links, to tell what is below it.
        let dir = dir.canonicalize().map_err(files)?;
        let lock = lock(&dir).await?;
        let store = Self {
            borrowed: match belonging {
                Belonging::Git => quoted(&git_path(&project, "objects").await?),
                // What an agent did in a copy of the folder is in the repository of the copies.
                Belonging::Names { .. } => private::objects(&project)
                    .map_or_else(OsString::new, |objects| quoted(&objects)),
            },
            owner: project.clone(),
            project,
            dir,
            belonging,
            index: INDEX,
            _lock: Some(Arc::new(lock)),
        };
        store.unlock()?;
        if !store.dir.join(ATTRIBUTES).exists() {
            store.make().await?;
        }
        Ok(store)
    }

    /// Remove the lock files of a Git that did not end by itself. No other one runs here.
    fn unlock(&self) -> Result<(), SnapshotError> {
        let locks = ["index.lock", "index-aside.lock", "HEAD.lock", "config.lock"];
        locks
            .iter()
            .try_for_each(|lock| remove(&self.dir.join(lock)))
    }

    /// The repository for `project` to look at, or `None` when nothing was ever saved.
    pub fn look_at(data: &Path, project: &Path) -> Result<Option<Self>, SnapshotError> {
        let project = in_place(project)?;
        let dir = folder_of(data, &project)?;
        Ok(dir.join(ATTRIBUTES).exists().then(|| Self {
            owner: project.clone(),
            project,
            dir,
            belonging: Belonging::Git,
            borrowed: OsString::new(),
            index: INDEX,
            _lock: None,
        }))
    }

    /// The same repository for the files of `folder`, which can be the project, with an index that has
    /// nothing in it yet. The one of the project stays as it is.
    pub fn aside(&self, folder: &Path) -> Result<Self, SnapshotError> {
        let aside = Self {
            project: in_place(folder)?,
            owner: self.owner.clone(),
            dir: self.dir.clone(),
            belonging: self.belonging.clone(),
            borrowed: self.borrowed.clone(),
            index: INDEX_ASIDE,
            _lock: self._lock.clone(),
        };
        aside.forget_index()?;
        Ok(aside)
    }

    async fn make(&self) -> Result<(), SnapshotError> {
        // The project's objects can only be used in the same format. Older Git knows one format.
        let format = match self.belonging {
            Belonging::Git => {
                let asked = ["rev-parse", "--show-object-format"];
                let said = in_project(&self.project, &asked).await.ok();
                said.map(|out| first_line(&out.stdout))
            }
            Belonging::Names { .. } => None,
        };
        let format = format.unwrap_or_else(|| "sha1".to_owned());
        let mut command = alone(Command::from(git_command()));
        command.args(["init", "--quiet", "--bare", "--template="]);
        if format != "sha1" {
            command.arg(format!("--object-format={format}"));
        }
        command.arg(&self.dir).current_dir(&self.project);
        run(command, Vec::new()).await?;
        std::fs::create_dir_all(self.dir.join("info")).map_err(files)?;
        let attributes = self.dir.join(ATTRIBUTES);
        crate::atomic_file::create(&attributes, AS_IT_IS.as_bytes()).map_err(files)
    }

    pub fn project(&self) -> &Path {
        &self.project
    }

    pub(super) fn belonging(&self) -> &Belonging {
        &self.belonging
    }

    /// The folder with the checkpoints of every project.
    pub fn all_checkpoints(&self) -> &Path {
        self.dir.parent().unwrap_or(&self.dir)
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Run Git in `checkout`, which is the project or a verified worktree of it, as the person would.
    /// Its index and what it stores go to the folder `beside`, so nothing changes in the repository.
    pub async fn git_beside(
        &self,
        beside: &Path,
        checkout: &Checkout,
        args: &[&str],
        input: Vec<u8>,
    ) -> Result<std::process::Output, SnapshotError> {
        let objects = beside.join("objects");
        std::fs::create_dir_all(&objects).map_err(files)?;
        let mut command = Command::from(checkout.git_command());
        command
            .args(args)
            .env("GIT_INDEX_FILE", beside.join("index"))
            .env("GIT_OBJECT_DIRECTORY", objects)
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &self.borrowed)
            .env("GIT_LITERAL_PATHSPECS", "1");
        run(command, input).await
    }

    /// A folder that is empty, only the person's, and gone with the value.
    pub fn scratch(&self) -> Result<tempfile::TempDir, SnapshotError> {
        tempfile::tempdir_in(&self.dir).map_err(files)
    }

    /// Run Git here with the project as the work tree and return what it prints.
    pub async fn git(&self, args: &[&str]) -> Result<Vec<u8>, SnapshotError> {
        self.git_with(args, Vec::new()).await
    }

    pub async fn git_with(&self, args: &[&str], input: Vec<u8>) -> Result<Vec<u8>, SnapshotError> {
        let command = self.command(args, Objects::AndTheProjects);
        run(command, input).await.map(|out| out.stdout)
    }

    /// As [`git_with`](Self::git_with), for an input that can be too long to be held in memory.
    pub async fn git_from(&self, args: &[&str], input: File) -> Result<Vec<u8>, SnapshotError> {
        let command = self.command(args, Objects::AndTheProjects);
        run_from(command, input).await.map(|out| out.stdout)
    }

    /// A file without a name, for such an input.
    pub fn unnamed(&self) -> Result<File, SnapshotError> {
        tempfile::tempfile_in(&self.dir).map_err(files)
    }

    /// The content of the files that Git names `ids`. One that is missing is an error.
    pub(super) async fn contents(
        &self,
        ids: impl Iterator<Item = &str>,
    ) -> Result<Contents, SnapshotError> {
        let ids: String = ids.flat_map(|id| [id, "\n"]).collect();
        let print = ["cat-file", "--batch", "--buffer"];
        let print = self.command(&print, Objects::AndTheProjects);
        let mut printed = tempfile::tempfile_in(&self.dir).map_err(files)?;
        run_into(print, input_file(ids.as_bytes())?, &printed).await?;
        printed.rewind().map_err(files)?;
        Contents::of(printed)
    }

    /// Check that everything in `tree` is there.
    pub async fn check(&self, tree: &str) -> Result<(), SnapshotError> {
        let everything = ["rev-list", "--objects", "--quiet", tree];
        self.git(&everything).await.map(|_| ())
    }

    /// Copy what `tree` borrows from the project into this repository, unless the project's last commit
    /// has it: Git deletes what was only staged or stashed there sooner or later.
    pub async fn keep(&self, tree: &str) -> Result<(), SnapshotError> {
        if self.borrowed.is_empty() {
            return Ok(());
        }
        let last = match self.belonging {
            Belonging::Git => {
                let last = ["rev-parse", "--verify", "--quiet", "HEAD^{tree}"];
                in_project(&self.owner, &last).await.ok()
            }
            // Its last commit is of Recodeing, and replaced by the next one.
            Belonging::Names { .. } => None,
        };
        let not_last = last.map(|out| format!("^{}", first_line(&out.stdout)));
        let mut newer = vec!["rev-list", "--objects", tree];
        // A project without a commit has nothing that lasts.
        newer.extend(not_last.as_deref());
        let newer = ids(&self.git(&newer).await?, |_| true);
        let own = self.command(&["cat-file", "--batch-check"], Objects::Own);
        let found = run(own, newer).await?.stdout;
        let borrowed = ids(&found, |line| line.ends_with(" missing"));
        if borrowed.is_empty() {
            return Ok(());
        }
        let pack = ["pack-objects", "--quiet", "--stdout"];
        let pack = self.command(&pack, Objects::AndTheProjects);
        let packed = tempfile::tempfile().map_err(files)?;
        run_into(pack, input_file(&borrowed)?, &packed).await?;
        let unpack = self.command(&["unpack-objects", "-q"], Objects::Own);
        run_from(unpack, packed).await.map(|_| ())
    }

    /// Have the next snapshot read every file again.
    pub fn forget_index(&self) -> Result<(), SnapshotError> {
        remove(&self.dir.join(self.index))
    }

    /// The second, counted from 1970, in which the look began that the index is from. 0 when that is not
    /// known.
    pub fn last_look(&self) -> u64 {
        let noted = std::fs::read_to_string(self.dir.join(LAST_LOOK));
        noted.ok().and_then(|noted| noted.parse().ok()).unwrap_or(0)
    }

    pub fn note_look(&self, second: u64) -> Result<(), SnapshotError> {
        // Without it, every file is read again.
        remove(&self.dir.join(LAST_LOOK))?;
        crate::atomic_file::create(&self.dir.join(LAST_LOOK), second.to_string().as_bytes())
            .map_err(files)
    }

    fn command(&self, args: &[&str], objects: Objects) -> Command {
        let mut command = alone(Command::from(git_command()));
        for setting in SETTINGS {
            command.args(["-c", setting]);
        }
        command
            .args(args)
            .current_dir(&self.project)
            .env("GIT_DIR", &self.dir)
            .env("GIT_WORK_TREE", &self.project)
            .env("GIT_INDEX_FILE", self.dir.join(self.index))
            .env("GIT_LITERAL_PATHSPECS", "1");
        signed(&mut command);
        if objects == Objects::AndTheProjects {
            command.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &self.borrowed);
        }
        command
    }
}

/// What Git printed of some files, and where each of them is in that.
pub(super) struct Contents {
    printed: File,
    /// Where it begins, and how long it is.
    at: HashMap<String, (u64, u64)>,
}

impl Contents {
    /// `<id> <type> <size>` on a line, then that many bytes and a line end, for each file.
    fn of(printed: File) -> Result<Self, SnapshotError> {
        let mut at = HashMap::new();
        let mut from = BufReader::new(printed);
        let mut here = 0;
        let mut line = String::new();
        while from.read_line(&mut line).map_err(files)? > 0 {
            here += line.len() as u64;
            let what: Vec<&str> = line.trim_end().split(' ').collect();
            let size = what.get(2).and_then(|size| size.parse::<u64>().ok());
            let (&[id, "blob", _], Some(size)) = (&what[..], size) else {
                return Err(SnapshotError::Failed(line.trim_end().to_owned()));
            };
            at.insert(id.to_owned(), (here, size));
            here += size + 1;
            from.seek(SeekFrom::Start(here)).map_err(files)?;
            line.clear();
        }
        let printed = from.into_inner();
        Ok(Self { printed, at })
    }

    /// Write the content of the file `id` to `to`.
    pub fn copy(&mut self, id: &str, to: &mut impl Write) -> std::io::Result<()> {
        let missing = || std::io::Error::from(std::io::ErrorKind::NotFound);
        let (begin, size) = *self.at.get(id).ok_or_else(missing)?;
        self.printed.seek(SeekFrom::Start(begin))?;
        let copied = std::io::copy(&mut (&self.printed).take(size), to)?;
        match copied == size {
            true => Ok(()),
            false => Err(std::io::ErrorKind::UnexpectedEof.into()),
        }
    }
}

/// Where the repository of `folder` has what is called `name`.
pub(in crate::changes_api) async fn git_path(
    folder: &Path,
    name: &str,
) -> Result<PathBuf, SnapshotError> {
    let path = in_project(folder, &["rev-parse", "--git-path", name]).await?;
    Ok(folder.join(first_line(&path.stdout)))
}

/// Run Git in the project's own repository, only to look, with the person's settings: they say which
/// files are new and which are ignored.
pub(super) async fn in_project(
    project: &Path,
    args: &[&str],
) -> Result<std::process::Output, SnapshotError> {
    run(look(project, args).await, Vec::new()).await
}

/// As [`in_project`], for a command that reads `input` and takes the name of a file as that of one file.
pub(in crate::changes_api) async fn ask_project(
    project: &Path,
    args: &[&str],
    input: Vec<u8>,
) -> Result<Vec<u8>, SnapshotError> {
    let mut command = look(project, args).await;
    command.env("GIT_LITERAL_PATHSPECS", "1");
    run(command, input).await.map(|out| out.stdout)
}

/// As [`ask_project`], with the answer in a file: it can be too long to be held in memory.
pub(in crate::changes_api) async fn ask_project_long(
    project: &Path,
    args: &[&str],
    input: Vec<u8>,
) -> Result<File, SnapshotError> {
    let answer = tempfile::tempfile().map_err(files)?;
    run_into(look(project, args).await, input_file(&input)?, &answer).await?;
    Ok(answer)
}

/// `command` without anything the person or this process set for Git.
fn alone(mut command: Command) -> Command {
    for (name, _) in std::env::vars_os() {
        let bytes = name.as_encoded_bytes();
        if bytes.starts_with(b"GIT_") && bytes != b"GIT_EXEC_PATH" {
            command.env_remove(name);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    command
}

/// Run Git in the repository `folder/.git`, which Recodeing itself makes just now and nobody else has written to: another
/// one could name programs that Git starts. `folder` is its work tree. Without a `.git` there, Git can make one.
pub(in crate::changes_api) async fn ask_new(
    folder: &Path,
    args: &[&str],
    input: Vec<u8>,
) -> Result<Vec<u8>, SnapshotError> {
    let mut command = alone(Command::from(git_command()));
    command.args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor="]);
    command.args(args).current_dir(folder);
    let dir = folder.join(".git");
    // Told of a work tree, `init` would write down where it is, and that is another folder for a copy.
    if dir.exists() {
        command.env("GIT_DIR", dir).env("GIT_WORK_TREE", folder);
    }
    signed(&mut command);
    run(command, input).await.map(|out| out.stdout)
}

/// Commits are Recodeing's, and not the person's.
fn signed(command: &mut Command) {
    command
        .env("GIT_AUTHOR_NAME", "Recodeing")
        .env("GIT_AUTHOR_EMAIL", "checkpoint@recodeing.local")
        .env("GIT_COMMITTER_NAME", "Recodeing")
        .env("GIT_COMMITTER_EMAIL", "checkpoint@recodeing.local");
}

async fn run(command: Command, input: Vec<u8>) -> Result<std::process::Output, SnapshotError> {
    run_from(command, input_file(&input)?).await
}

/// Input goes through a file, so a long list cannot fill a pipe while nobody reads the other end.
fn input_file(input: &[u8]) -> Result<File, SnapshotError> {
    let mut file = tempfile::tempfile().map_err(files)?;
    file.write_all(input).map_err(files)?;
    Ok(file)
}

async fn run_from(command: Command, input: File) -> Result<std::process::Output, SnapshotError> {
    finish(command, input, Stdio::piped()).await
}

async fn run_into(command: Command, input: File, output: &File) -> Result<(), SnapshotError> {
    let output = output.try_clone().map_err(files)?;
    finish(command, input, output.into()).await.map(|_| ())
}

async fn finish(
    mut command: Command,
    mut input: File,
    output: Stdio,
) -> Result<std::process::Output, SnapshotError> {
    input.rewind().map_err(files)?;
    let child = command
        .env("GIT_TERMINAL_PROMPT", "0")
        // The warnings and errors read below are in English.
        .env("LC_ALL", "C")
        .stdin(Stdio::from(input))
        .stdout(output)
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| SnapshotError::Io(error.to_string()))?;
    let out = tokio::time::timeout(GIT_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| SnapshotError::TimedOut)?
        .map_err(|error| SnapshotError::Io(error.to_string()))?;
    match out.status.success() {
        true => Ok(out),
        false => Err(SnapshotError::Failed(what_failed(&out.stderr))),
    }
}

/// What Git says went wrong, without its hints.
fn what_failed(stderr: &[u8]) -> String {
    const MOST: usize = 3;
    let said = String::from_utf8_lossy(stderr);
    let problem = |line: &str| {
        let text = line.strip_prefix("error: ");
        text.or_else(|| line.strip_prefix("fatal: "))
            .map(str::to_owned)
    };
    let problems: Vec<String> = said.lines().filter_map(problem).take(MOST).collect();
    if !problems.is_empty() {
        return problems.join("; ");
    }
    let last = said.lines().rfind(|line| !line.trim().is_empty());
    let last = last.unwrap_or("git failed").trim();
    last.trim_end_matches('.').to_owned()
}

fn folder_of(data: &Path, project: &Path) -> Result<PathBuf, SnapshotError> {
    let hash = Sha256::digest(project.as_os_str().as_encoded_bytes());
    let name = format!("{}.git", hex::encode(&hash[..16]));
    let data = std::path::absolute(data).map_err(files)?;
    Ok(data.join(FOLDER).join(name))
}

/// The folder with the checkpoints of every project, which may not be there yet.
pub(super) fn all_in(data: &Path) -> Result<PathBuf, SnapshotError> {
    let all = std::path::absolute(data).map_err(files)?.join(FOLDER);
    Ok(all.canonicalize().unwrap_or(all))
}

fn private_folder(dir: &Path) -> std::io::Result<()> {
    if let Some(data) = dir.parent().and_then(Path::parent) {
        std::fs::create_dir_all(data)?;
    }
    let mut folder = std::fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(dir)
}

async fn lock(dir: &Path) -> Result<File, SnapshotError> {
    let mut open = OpenOptions::new();
    open.create(true).truncate(false).write(true);
    let file = open.open(dir.join("recodeing.lock")).map_err(files)?;
    let give_up = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::Error(error)) => return Err(files(error)),
            Err(TryLockError::WouldBlock) if Instant::now() > give_up => {
                return Err(SnapshotError::Busy);
            }
            Err(TryLockError::WouldBlock) => tokio::time::sleep(LOCK_RETRY).await,
        }
    }
}

/// Remove `file` if it is there.
pub(in crate::changes_api) fn remove(file: &Path) -> Result<(), SnapshotError> {
    match std::fs::remove_file(file) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(files(error)),
        _ => Ok(()),
    }
}

/// Where `folder` is, unless a link took its place: that leads to files which are not to be saved or written over.
pub(in crate::changes_api) fn in_place(folder: &Path) -> Result<PathBuf, SnapshotError> {
    check_in_place(folder).map_err(|why| SnapshotError::Files(why.to_string()))?;
    folder.canonicalize().map_err(files)
}

pub(in crate::changes_api) fn files(error: std::io::Error) -> SnapshotError {
    SnapshotError::Files(error.to_string())
}

/// `path` for `GIT_ALTERNATE_OBJECT_DIRECTORIES`, where a `:` would otherwise end it, and for the file that names such
/// folders.
pub(in crate::changes_api) fn quoted(path: &Path) -> OsString {
    let mut bytes = vec![b'"'];
    for byte in path.as_os_str().as_encoded_bytes() {
        if matches!(byte, b'"' | b'\\') {
            bytes.push(b'\\');
        }
        bytes.push(*byte);
    }
    bytes.push(b'"');
    os_str(&bytes).to_owned()
}

/// The object names that begin the chosen lines of `out`, one to a line.
fn ids(out: &[u8], chosen: impl Fn(&str) -> bool) -> Vec<u8> {
    let text = String::from_utf8_lossy(out);
    let names = text.lines().filter(|line| chosen(line));
    names
        .filter_map(|line| line.split(' ').next())
        .flat_map(|name| name.bytes().chain(std::iter::once(b'\n')))
        .collect()
}

pub(in crate::changes_api) fn first_line(out: &[u8]) -> String {
    let text = String::from_utf8_lossy(out);
    text.lines().next().unwrap_or_default().trim().to_owned()
}

/// The names in a list that ends each with a NUL.
pub(in crate::changes_api) fn paths(out: &[u8]) -> Vec<PathBuf> {
    out.split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| PathBuf::from(os_str(name)))
        .collect()
}

pub(in crate::changes_api) fn joined<P: AsRef<Path>>(paths: &[P]) -> Vec<u8> {
    let name = |path: &P| path.as_ref().as_os_str().as_encoded_bytes().to_vec();
    paths
        .iter()
        .flat_map(|path| name(path).into_iter().chain(std::iter::once(0)))
        .collect()
}
