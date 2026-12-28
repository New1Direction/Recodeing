//! Questions to Git that end in time.

use super::sent::Sent;
use super::{MAX_ERROR_CHARS, MAX_SCANNED_BYTES, OutgoingError, shown};
use crate::checkout::{Checkout, git_command};
use recode_ffi::groups::{self, Group, Signal};
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// A `git` that has written everything ends at once. This is how often that is looked at.
const POLL: Duration = Duration::from_millis(2);
/// How long the last words of a `git` that has ended may take to arrive.
const LAST_WORDS: Duration = Duration::from_secs(1);
/// What a `git` says on its way, such as the words of a hook, is kept up to here.
const MAX_SAID_BYTES: u64 = 64 * 1024;
/// The answer to one question is held as a whole. A repository with 100,000 branches gives 7 MB.
const MAX_OUTPUT_BYTES: u64 = 64 * 1024 * 1024;

/// The repository that something is pushed from, and how long there is to look at it.
pub(super) struct Git<'a> {
    pub(super) folder: &'a Path,
    pub(super) real_folder: Option<&'a Path>,
    pub(super) git_dir: Option<&'a Path>,
    pub(super) work_tree_arg: Option<&'a Path>,
    started: Instant,
    limit: Duration,
    /// Only what is on this computer is looked at. To fetch or ask, Git would run programs that the
    /// project can name (`core.sshCommand`).
    is_local: bool,
}

/// The kind of an [`Object`] that is not on this computer.
pub(super) const MISSING: &str = "missing";

/// Something that Git stores. The content is `None` if it is too large to be looked at.
pub(super) struct Object {
    pub(super) id: String,
    pub(super) kind: String,
    pub(super) path: String,
    pub(super) content: Option<Vec<u8>>,
}

pub(super) fn not_checked(error: &str) -> OutgoingError {
    OutgoingError::NotChecked(shown(error.trim(), MAX_ERROR_CHARS))
}

impl<'a> Git<'a> {
    pub(super) fn new(folder: &'a Path, limit: Duration) -> Self {
        let started = Instant::now();
        Self {
            folder,
            real_folder: None,
            git_dir: None,
            work_tree_arg: None,
            started,
            limit,
            is_local: false,
        }
    }

    pub(super) fn for_checkout(checkout: &'a Checkout, limit: Duration) -> Self {
        let started = Instant::now();
        Self {
            folder: checkout.work_tree_cwd(),
            real_folder: Some(checkout.work_tree_pin().real_path()),
            git_dir: Some(checkout.git_dir_path()),
            work_tree_arg: Some(checkout.work_tree_arg()),
            started,
            limit,
            is_local: false,
        }
    }

    pub(super) fn with_git_dir(
        folder: &'a Path,
        git_dir: Option<&'a Path>,
        work_tree_arg: Option<&'a Path>,
        limit: Duration,
    ) -> Self {
        let started = Instant::now();
        Self {
            folder,
            real_folder: None,
            git_dir,
            work_tree_arg,
            started,
            limit,
            is_local: false,
        }
    }

    /// The same, for a look that must not reach the network. What is not here counts as missing.
    pub(super) fn local(&self) -> Self {
        Self {
            is_local: true,
            ..*self
        }
    }

    pub(super) fn command(&self, arguments: &[&str]) -> Command {
        let mut command = git_command();
        // A push sends an object itself, not the one that stands in for it (`git replace`).
        command.current_dir(self.folder);
        if let Some(git_dir) = self.git_dir {
            command
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_COMMON_DIR")
                .arg("--git-dir")
                .arg(git_dir)
                .arg("--work-tree")
                .arg(self.work_tree_arg.unwrap_or_else(|| Path::new(".")));
        }
        command.args(["--no-replace-objects", "--literal-pathspecs"]);
        command.args(arguments).env("GIT_TERMINAL_PROMPT", "0");
        if self.is_local {
            // The first is for Git 2.45 and later. The second makes the fetch of an older one fail.
            command.env("GIT_NO_LAZY_FETCH", "1");
            command.env("GIT_ALLOW_PROTOCOL", "");
        }
        command
    }

    /// [`Self::command`], for a question that names files by their path in the repository. Git takes such a name
    /// from the folder that it runs in, and that can be a folder of the repository.
    fn command_at_top(&self, arguments: &[&str]) -> Result<Command, OutgoingError> {
        let up = self.line(&["rev-parse", "--show-cdup"])?;
        if up.is_empty() {
            return Ok(self.command(arguments));
        }
        Ok(self.command(&[&["-C", up.as_str()], arguments].concat()))
    }

    /// Where in its repository the folder is: `app/`, or nothing at the top.
    pub(super) fn within(&self) -> Result<String, OutgoingError> {
        self.line(&["rev-parse", "--show-prefix"])
    }

    /// The only line of an answer. It can be empty.
    pub(super) fn line(&self, question: &[&str]) -> Result<String, OutgoingError> {
        let answer = self.run(self.command(question), String::new())?;
        let answer = answer.map_err(|end| not_checked(&end.said))?;
        let answer = String::from_utf8_lossy(&answer);
        Ok(answer.strip_suffix('\n').unwrap_or(&answer).to_owned())
    }

    /// What is left of the time.
    pub(super) fn left(&self) -> Result<Duration, OutgoingError> {
        let left = self.limit.saturating_sub(self.started.elapsed());
        if left.is_zero() {
            return Err(self.too_long());
        }
        Ok(left)
    }

    /// When the time is up.
    pub(super) fn ends(&self) -> Instant {
        self.started + self.limit
    }

    /// Do `work` on a thread of its own and wait for it as long as there is time. When that is up, `work` goes
    /// on to its end, for nobody.
    pub(super) fn aside<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, OutgoingError> {
        let (give, given) = mpsc::sync_channel(1);
        thread::spawn(move || {
            // Nobody waits for it any more when the time was up.
            let _ = give.send(work());
        });
        let done = self.next(&given)?;
        done.ok_or_else(|| not_checked("the look at it stopped"))
    }

    fn too_long(&self) -> OutgoingError {
        OutgoingError::TooLong(self.limit.as_secs())
    }

    fn next<T>(&self, from: &Receiver<T>) -> Result<Option<T>, OutgoingError> {
        match from.recv_timeout(self.left()?) {
            Ok(next) => Ok(Some(next)),
            Err(RecvTimeoutError::Disconnected) => Ok(None),
            Err(RecvTimeoutError::Timeout) => Err(self.too_long()),
        }
    }

    /// Everything that a command writes, or `None` if it fails.
    pub(super) fn output(&self, arguments: &[&str]) -> Result<Option<Vec<u8>>, OutgoingError> {
        let output = self.run(self.command(arguments), String::new())?;
        Ok(output.ok())
    }

    /// The lines that a command writes, or `None` if it fails.
    pub(super) fn lines(&self, arguments: &[&str]) -> Result<Option<Vec<String>>, OutgoingError> {
        Ok(self.output(arguments)?.map(|output| lines(&output)))
    }

    /// The lines that a question is answered with. Git ends with 1 when there is no answer.
    pub(super) fn answer(&self, question: &[&str]) -> Result<Vec<String>, OutgoingError> {
        match self.run(self.command(question), String::new())? {
            Ok(output) => Ok(lines(&output)),
            Err(end) if end.code == Some(1) => Ok(Vec::new()),
            Err(end) => Err(not_checked(&end.said)),
        }
    }

    /// Everything that a command writes after it was given `input`, or how it failed.
    pub(super) fn run(
        &self,
        command: Command,
        input: String,
    ) -> Result<Result<Vec<u8>, End>, OutgoingError> {
        self.read_all(Running::start(command, Input::Text(input))?)
    }

    /// [`Self::run`], for a command that starts others, such as `ssh`. They end with it.
    pub(super) fn run_with_others(
        &self,
        command: Command,
    ) -> Result<Result<Vec<u8>, End>, OutgoingError> {
        self.read_all(Running::start_group(command)?)
    }

    pub(super) fn read_all(
        &self,
        mut running: Running,
    ) -> Result<Result<Vec<u8>, End>, OutgoingError> {
        let mut from = running.output()?;
        let (send, output) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut output = Vec::new();
            let mut start = (&mut from).take(MAX_OUTPUT_BYTES + 1);
            let read = start.read_to_end(&mut output).map(|_| output);
            // Nobody waits for it any more when the time was up.
            let _ = send.send(read);
        });
        let output = self.next(&output)?;
        let output = output.unwrap_or_else(|| Err(io::Error::other("git was not read")));
        let output = output.map_err(|error| not_checked(&error.to_string()))?;
        if output.len() as u64 > MAX_OUTPUT_BYTES {
            return Err(not_checked("the answer of git is longer than 64 MB"));
        }
        Ok(match running.end(self)? {
            Ok(_) => Ok(output),
            Err(end) => Err(End {
                wrote: output,
                ..end
            }),
        })
    }

    /// Wait for a `git` whose output means nothing, and give what it said. It is over when Git is, whatever Git
    /// or a hook left running.
    pub(super) fn wait_for(
        &self,
        mut running: Running,
    ) -> Result<Result<String, End>, OutgoingError> {
        let mut output = running.output()?;
        thread::spawn(move || io::copy(&mut output, &mut io::sink()));
        running.end(self)
    }

    /// Give `each` what a push of `sources` sends to a repository that has `sent`, one at a time.
    /// It adds to `found`, which is given back.
    pub(super) fn new_objects<T: Send + 'static>(
        &self,
        sources: &[String],
        sent: &Sent,
        found: T,
        each: impl FnMut(&mut T, Object) + Send + 'static,
    ) -> Result<T, OutgoingError> {
        let sources: Vec<_> = sources.iter().map(String::as_str).collect();
        let (left_out, input) = sent.left_out();
        let list = ["rev-list", "--objects"];
        let list = [&list, sources.as_slice(), &left_out, &["--"]].concat();
        let mut names = Running::start(self.command(&list), Input::Text(input))?;
        // One process reads what the other lists, so that the list is held nowhere.
        let listed = Input::From(names.output()?);
        self.read(Some(names), listed, found, each)
    }

    /// The versions of the files at `paths`, from the top of the repository, that are in `sent`: the ID of each, with
    /// the files that have it.
    pub(super) fn versions(
        &self,
        sent: &Sent,
        paths: &[&str],
    ) -> Result<HashMap<String, Vec<String>>, OutgoingError> {
        let whole = |end: Result<Vec<u8>, End>| end.map_err(|end| not_checked(&end.said));
        let (listed, input) = sent.listed();
        // Otherwise Git leaves out the branches whose change a merge did not take.
        let commits = ["rev-list", "--full-history"];
        let commits = [&commits, listed.as_slice(), &["--"], paths].concat();
        let commits = whole(self.run(self.command_at_top(&commits)?, input)?)?;
        let commits = String::from_utf8_lossy(&commits).into_owned();
        let changes = ["diff-tree", "--stdin", "--root", "-m", "-r", "-z", "--raw"];
        let changes = [
            &changes[..],
            &["--no-commit-id", "--no-renames", "--"],
            paths,
        ]
        .concat();
        let changes = whole(self.run(self.command_at_top(&changes)?, commits)?)?;

        let mut versions: HashMap<String, Vec<String>> = HashMap::new();
        let mut parts = changes
            .split(|byte| *byte == 0)
            .map(String::from_utf8_lossy);
        // `:MODE MODE ID ID LETTER`, before and after the commit, and then the path.
        while let (Some(change), Some(path)) = (parts.next(), parts.next()) {
            let after: Vec<_> = change.split(' ').collect();
            let [_, mode, _, id, _] = after.as_slice() else {
                return Err(not_checked(
                    "git diff-tree gave something else than changes",
                ));
            };
            // Not a repository inside this one, and not a file that is gone.
            if *mode == "160000" || id.bytes().all(|byte| byte == b'0') {
                continue;
            }
            let files = versions.entry((*id).to_owned()).or_default();
            if !files.contains(&path.clone().into_owned()) {
                files.push(path.into_owned());
            }
        }
        Ok(versions)
    }

    /// The IDs of what [`Self::versions`] names and this computer does not have. Some versions of
    /// Git (2.43 is one) end at the first of them when they are asked for its content.
    pub(super) fn missing(
        &self,
        sent: &Sent,
        paths: &[&str],
    ) -> Result<HashSet<String>, OutgoingError> {
        let (listed, input) = sent.listed();
        let objects = ["rev-list", "--full-history", "--objects", "--missing=print"];
        let objects = [&objects, listed.as_slice(), &["--"], paths].concat();
        let objects = self.run(self.command_at_top(&objects)?, input)?;
        let objects = objects.map_err(|end| not_checked(&end.said))?;
        let objects = String::from_utf8_lossy(&objects);
        let missing = objects.lines().filter_map(|line| line.strip_prefix('?'));
        Ok(missing.map(str::to_owned).collect())
    }

    /// Give `each` the objects `ids`, one at a time, to add to `found`. One that is not on this computer is
    /// given as [`MISSING`].
    pub(super) fn objects<T: Send + 'static>(
        &self,
        ids: String,
        found: T,
        each: impl FnMut(&mut T, Object) + Send + 'static,
    ) -> Result<T, OutgoingError> {
        self.read(None, Input::Text(ids), found, each)
    }

    /// Whether a commit in `sent` has something at `path`, from the top of the repository.
    pub(super) fn is_sent(&self, sent: &Sent, path: &str) -> Result<bool, OutgoingError> {
        let (listed, input) = sent.listed();
        let first = ["rev-list", "-1", "--full-history"];
        let question = [&first, listed.as_slice(), &["--", path]].concat();
        match self.run(self.command_at_top(&question)?, input)? {
            Ok(output) => Ok(!output.is_empty()),
            Err(end) => Err(not_checked(&end.said)),
        }
    }

    /// Whether some of what the repository has is only at a remote.
    pub(super) fn is_partial(&self) -> Result<bool, OutgoingError> {
        let promised = ["config", "--get-regexp", r"^remote\..*\.promisor$"];
        Ok(!self.answer(&promised)?.is_empty())
    }

    /// Give `each` what `git cat-file` writes for the names in `input`. If they come from another Git, that
    /// one is `names`, and something that is not there is an error.
    fn read<T: Send + 'static>(
        &self,
        mut names: Option<Running>,
        input: Input,
        mut found: T,
        mut each: impl FnMut(&mut T, Object) + Send + 'static,
    ) -> Result<T, OutgoingError> {
        let format = "--batch=%(objectname) %(objecttype) %(objectsize) %(rest)";
        let contents = self.command(&["cat-file", "--buffer", format]);
        let mut contents = Running::start(contents, input)?;
        let can_miss = names.is_none();
        let from = BufReader::new(contents.output()?);
        let (send, objects) = mpsc::sync_channel(0);
        let (ended, end) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let read = read_objects(from, can_miss, &send);
            drop(send);
            // Nobody waits for it any more when the time was up.
            let _ = ended.send(read);
        });
        // Aside too, so that one text that takes long does not take longer than there is time. When the time
        // is up, that text is still read to its end, for nobody.
        let (give, given) = mpsc::sync_channel(1);
        thread::spawn(move || {
            while let Ok(object) = objects.recv() {
                each(&mut found, object);
            }
            let _ = give.send(found);
        });
        let found = self.next(&given)?;
        let read = self.next(&end)?;
        let listed = names
            .as_mut()
            .map_or(Ok(Ok(String::new())), |names| names.end(self))?;
        let ends = [listed, contents.end(self)?];
        let problem = match (read, found) {
            (Some(Ok(())), Some(found)) if ends.iter().all(Result::is_ok) => return Ok(found),
            (Some(Err(error)), _) => error.to_string(),
            _ => "git stopped before the end".to_owned(),
        };
        let mut said = ends.into_iter().filter_map(Result::err).map(|end| end.said);
        let said = said.find(|said| !said.is_empty()).unwrap_or(problem);
        Err(not_checked(&said))
    }
}

fn lines(output: &[u8]) -> Vec<String> {
    let output = String::from_utf8_lossy(output);
    let lines = output.lines().filter(|line| !line.is_empty());
    lines.map(str::to_owned).collect()
}

/// Read what `git cat-file --batch` writes: for each object a line with its ID, kind, size and path, then
/// its content and a line feed.
fn read_objects(
    mut from: impl BufRead,
    can_miss: bool,
    send: &SyncSender<Object>,
) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        if from.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let line = String::from_utf8_lossy(&line);
        let line = line.trim_end_matches('\n');
        let missing = line.strip_suffix(" missing");
        if let Some(id) = missing.filter(|_| can_miss) {
            let object = Object {
                id: id.to_owned(),
                kind: MISSING.to_owned(),
                path: String::new(),
                content: None,
            };
            if send.send(object).is_err() {
                return Ok(());
            }
            continue;
        }
        let mut parts = line.splitn(4, ' ');
        let size = |part: &str| part.parse::<u64>().ok();
        let (Some(id), Some(kind), Some(size)) =
            (parts.next(), parts.next(), parts.next().and_then(size))
        else {
            // An object that is not there: `ID missing`.
            return Err(io::Error::other(format!("git cat-file: {line}")));
        };

        let mut body = (&mut from).take(size);
        let content = if size <= MAX_SCANNED_BYTES {
            let mut content = Vec::new();
            body.read_to_end(&mut content)?;
            Some(content)
        } else {
            io::copy(&mut body, &mut io::sink())?;
            None
        };
        // Fails if the content was shorter than its size.
        from.read_exact(&mut [0])?;
        let object = Object {
            id: id.to_owned(),
            kind: kind.to_owned(),
            path: parts.next().unwrap_or_default().to_owned(),
            content,
        };
        if send.send(object).is_err() {
            return Ok(());
        }
    }
}

/// How a `git` ended that failed. What it said can be nothing.
pub(super) struct End {
    pub(super) code: Option<i32>,
    pub(super) said: String,
    /// What it had written until then.
    pub(super) wrote: Vec<u8>,
}

/// What a `git` reads.
enum Input {
    Text(String),
    From(ChildStdout),
}

/// A `git` that runs. It is stopped when this is dropped, and never left waiting for a reader.
pub(super) struct Running {
    child: Child,
    said: Arc<Mutex<Vec<u8>>>,
    /// Nobody can say anything more.
    is_quiet: Receiver<()>,
    /// What it starts is stopped with it, and all of it when this program ends.
    group: Option<Group>,
}

impl Running {
    /// Start `command` so that what it starts itself can be stopped with it.
    pub(super) fn start_group(mut command: Command) -> Result<Self, OutgoingError> {
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        Self::start_with(command, Input::Text(String::new()), |command| {
            let (child, group) = groups::start(|| command.spawn(), |child| Some(child.id()))?;
            Ok((child, Some(group)))
        })
    }

    fn start(command: Command, input: Input) -> Result<Self, OutgoingError> {
        Self::start_with(command, input, |command| Ok((command.spawn()?, None)))
    }

    fn start_with(
        mut command: Command,
        input: Input,
        spawn: impl FnOnce(&mut Command) -> io::Result<(Child, Option<Group>)>,
    ) -> Result<Self, OutgoingError> {
        let text = match input {
            Input::Text(text) if text.is_empty() => {
                command.stdin(Stdio::null());
                None
            }
            Input::Text(text) => {
                command.stdin(Stdio::piped());
                Some(text)
            }
            Input::From(output) => {
                command.stdin(output);
                None
            }
        };
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let (mut child, group) = spawn(&mut command)
            .map_err(|error| not_checked(&format!("git could not be started ({error})")))?;
        if let (Some(text), Some(mut to)) = (text, child.stdin.take()) {
            // Aside, since Git can write before it has read everything. If it stops, its end says why.
            thread::spawn(move || to.write_all(text.as_bytes()));
        }
        let (quiet, is_quiet) = mpsc::sync_channel(1);
        let said = Arc::default();
        if let Some(mut errors) = child.stderr.take() {
            let said = Arc::clone(&said);
            thread::spawn(move || {
                // What cannot be read is only the reason; whether Git failed is known without it.
                keep_start(&mut errors, &said);
                let _ = io::copy(&mut errors, &mut io::sink());
                let _ = quiet.send(());
            });
        }
        Ok(Self {
            child,
            said,
            is_quiet,
            group,
        })
    }

    fn output(&mut self) -> Result<ChildStdout, OutgoingError> {
        let output = self.child.stdout.take();
        output.ok_or_else(|| not_checked("git has no output to read"))
    }

    /// Wait for the end, and give what Git said until then.
    fn end(&mut self, git: &Git) -> Result<Result<String, End>, OutgoingError> {
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    // A program that Git or a hook left running can still have the other end.
                    let _ = self
                        .is_quiet
                        .recv_timeout(LAST_WORDS.min(git.left().unwrap_or_default()));
                    let said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
                    let said = String::from_utf8_lossy(&said).trim().to_owned();
                    let code = status.code();
                    let wrote = Vec::new();
                    return Ok(if status.success() {
                        Ok(said)
                    } else {
                        Err(End { code, said, wrote })
                    });
                }
                Ok(None) => thread::sleep(POLL.min(git.left()?)),
                Err(error) => return Err(not_checked(&error.to_string())),
            }
        }
    }
}

/// Add what comes `from` there to `said`, piece by piece, up to [`MAX_SAID_BYTES`].
fn keep_start(from: &mut impl Read, said: &Mutex<Vec<u8>>) {
    let mut from = from.take(MAX_SAID_BYTES);
    let mut piece = [0; 4096];
    loop {
        match from.read(&mut piece) {
            Ok(length @ 1..) => {
                let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
                said.extend_from_slice(&piece[..length]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Ok(_) | Err(_) => return,
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // After `end` there is nothing left to stop, and that is no error.
        if let Some(group) = &self.group
            && matches!(self.child.try_wait(), Ok(None))
        {
            group.signal(Signal::Kill);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use recode_core::Coded;

    #[test]
    fn a_git_that_does_not_end_is_stopped_when_the_time_is_up() {
        let folder = tempfile::tempdir().unwrap();
        let git = Git::new(folder.path(), Duration::from_millis(200));
        let mut stuck = Command::new("sleep");
        stuck.arg("30");
        let started = Instant::now();
        let Err(error) = git.run(stuck, String::new()) else {
            panic!("it cannot have ended");
        };
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(matches!(error, OutgoingError::TooLong(_)), "{error}");
        assert_eq!(error.code(), "outgoing_not_checked");
        assert!(error.retryable());
    }

    #[test]
    fn nothing_is_asked_once_the_time_is_up() {
        let folder = tempfile::tempdir().unwrap();
        let git = Git::new(folder.path(), Duration::ZERO);
        let sources = ["HEAD".to_owned()];
        let listed = git.new_objects(&sources, &Sent::Nothing(None), (), |_, _| {});
        assert!(matches!(listed, Err(OutgoingError::TooLong(0))));
    }

    #[test]
    fn one_text_does_not_take_longer_than_there_is_time() {
        let folder = tempfile::tempdir().unwrap();
        let git = Git::new(folder.path(), Duration::from_secs(5));
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        for command in [
            vec!["init", "-q"],
            [&who[..], &["commit", "-q", "--allow-empty", "-m", "one"]].concat(),
        ] {
            assert!(git.output(&command).unwrap().is_some(), "{command:?}");
        }
        let git = Git::new(folder.path(), Duration::from_secs(2));
        let sources = ["HEAD".to_owned()];
        let slow = |_: &mut (), _| thread::sleep(Duration::from_secs(30));
        let started = Instant::now();
        let looked = git.new_objects(&sources, &Sent::Nothing(None), (), slow);
        assert!(started.elapsed() < Duration::from_secs(15));
        assert!(matches!(looked, Err(OutgoingError::TooLong(2))));
    }

    #[test]
    fn what_a_stopped_git_started_is_stopped_too() {
        let folder = tempfile::tempdir().unwrap();
        let git = Git::new(folder.path(), Duration::from_millis(500));
        let left = folder.path().join("left");
        // The second shell is what `ssh` is to `git ls-remote`.
        let script = format!("sh -c 'sleep 3; touch \"{}\"'; :", left.display());
        let mut stuck = Command::new("sh");
        stuck.args(["-c", &script]);
        let ended = git.run_with_others(stuck);
        assert!(matches!(ended, Err(OutgoingError::TooLong(_))));
        thread::sleep(Duration::from_secs(5));
        assert!(!left.exists(), "it went on");
    }
}
