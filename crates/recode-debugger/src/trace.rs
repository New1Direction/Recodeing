//! What a conversation does, written down while it happens: the `recode-trace@v1` file.
//!
//! The journal in `recode-store` has what was said and done. This file has what the journal has no place for: when the
//! first word of a reply came, how long a question waited for its answer, what each helper did, which messages a request
//! carried, and which files differed after each call. `spec/recode-trace-v1.md` describes it.
//!
//! One line is one event, `[time, actor, what]`, written with one system call the moment it happens. There is no thread
//! and no queue, so nothing is lost when much happens at once, and what a killed process had written is there.
//!
//! The first line names the version. A file of another version is neither read nor written.
//!
//! A process holds the file while a turn runs, so a file that is held is one where something goes on. Between two turns
//! another process can record a turn of the same conversation.
//!
//! # Limits
//!
//! - Nothing is forced to the disk. A power cut can take the last lines. The journal still has the calls.
//! - A line that cannot be written, as on a full disk, is gone. How many were is written as soon as there is room.
//! - A file ends at [`MOST_BYTES`]. Its last line then says so.
//! - Times come from the clock at the start and count on evenly from there, so a clock that is set meanwhile moves
//!   nothing. Two processes that record one after the other can be apart by as much as the clock was moved.

mod what;

pub use what::{Added, At, Cause, Change, End, Held, Kept, Rest, Text, What, Why};

use crate::bodies::{self, Bodies};
use crate::contents;
use recode_core::{Coded, TakeId};
use serde::Deserialize;
use std::fs::{self, File, TryLockError};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The version in the first line.
pub const VERSION: &str = "recode-trace@v1";
/// The name of the file in the folder of its conversation.
pub const FILE: &str = "trace.jsonl";
/// Where a file ends, whatever still happens.
pub const MOST_BYTES: u64 = 512 * 1024 * 1024;
/// The longest line that is read. What is written stays far below it.
const LONGEST_LINE: u64 = 16 * 1024 * 1024;
/// How long a recording that is held may stay so before somebody else counts as recording. Who only looks whether it is
/// being written holds it for an instant, and so does a program that is just being started, which has a copy of
/// everything that is open.
const PATIENCE: Duration = Duration::from_millis(250);

/// Why there is no recording, or none that can be read.
#[derive(Debug, thiserror::Error)]
pub enum TraceError {
    #[error("the recording of this conversation cannot be opened: {0}")]
    Files(#[from] io::Error),
    #[error("another process records this conversation")]
    Busy,
    #[error("the recording of this conversation is of another version (`{0}`)")]
    Version(String),
}

impl Coded for TraceError {
    fn code(&self) -> &'static str {
        match self {
            Self::Files(_) => "trace_files",
            Self::Busy => "trace_busy",
            Self::Version(_) => "trace_version",
        }
    }
}

/// The first line.
#[derive(Deserialize)]
struct Head {
    v: String,
    #[serde(default)]
    take: Option<String>,
    #[serde(default)]
    made: Option<u64>,
}

/// One event as it is read.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Line(
    /// Microseconds since the Unix epoch.
    pub u64,
    /// Who did it: 0 is the main agent, and each helper has a number of its own.
    pub u32,
    pub What<'static>,
);

/// Records one conversation. A copy records into the same file, and so does a helper's.
#[derive(Clone)]
pub struct Trace {
    file: Arc<Recording>,
    by: u32,
}

struct Recording {
    bodies: Mutex<Bodies>,
    /// The clock at the start, in microseconds since the Unix epoch.
    started_us: u64,
    started: Instant,
    helpers: AtomicU32,
    out: Mutex<Out<File>>,
}

impl Recording {
    fn now(&self) -> u64 {
        let since = u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.started_us.saturating_add(since)
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        // To close it is not enough: a program that is just being started has a copy of it.
        let out = self.out.get_mut().unwrap_or_else(PoisonError::into_inner);
        let _ = out.file.unlock();
    }
}

impl Trace {
    /// Go on with the recording of `take` in `folder`, or begin it. `root` is the project it works in.
    pub fn open(folder: &Path, take: &TakeId, root: &Path) -> Result<Self, TraceError> {
        private_folder(folder)?;
        let path = folder.join(FILE);
        let mut file = alone(&path, PATIENCE, || ())?;
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        let started_us = u64::try_from(since.map_or(0, |since| since.as_micros())).unwrap_or(0);
        let before = file.metadata()?.len();
        let mut written = before;
        // What a crash cut off must not run into the next line.
        let mut is_torn = false;
        if written == 0 {
            let first =
                serde_json::json!({"v": VERSION, "take": take.as_str(), "made": started_us});
            let first = format!("{first}\n");
            file.write_all(first.as_bytes())?;
            written = first.len() as u64;
        } else {
            head(&path)?;
            is_torn = !ends_whole(&path)?;
        }
        let mut out = Out::new(file, written);
        out.is_torn = is_torn;
        let recording = Recording {
            bodies: Mutex::new(Bodies::of(folder)),
            started_us,
            started: Instant::now(),
            // Every helper has a line of far more than one byte, so no helper of an earlier process has a number as
            // high as the length of the file.
            helpers: AtomicU32::new(u32::try_from(before).unwrap_or(u32::MAX / 2)),
            out: Mutex::new(out),
        };
        let trace = Self {
            file: Arc::new(recording),
            by: 0,
        };
        trace.note(What::Open {
            pid: std::process::id(),
            app: env!("CARGO_PKG_VERSION").into(),
            root: root.to_string_lossy(),
        });
        Ok(trace)
    }

    /// Write down that this happened now. It never fails the work that it is about.
    pub fn note(&self, what: What<'_>) {
        let mut out = self.out();
        // Read under the lock, so that the lines are in the order of their times.
        let at = self.file.now();
        out.put(at, self.by, &what);
    }

    /// Let another process record. Nothing that is noted from now on is written before [`Self::take_back`].
    pub fn let_go(&self) {
        let mut out = self.out();
        out.is_held = false;
        // It is let go at the latest when the file is closed.
        let _ = out.file.unlock();
    }

    /// Go on after [`Self::let_go`]. `false` when somebody else records now or has done so, or the file is gone. Then
    /// it has to be opened again.
    pub fn take_back(&self) -> bool {
        let mut out = self.out();
        if out.is_held {
            return true;
        }
        if hold(&out.file, PATIENCE).is_err() {
            return false;
        }
        let is_as_it_was = |about: fs::Metadata| is_there(&about) && about.len() == out.written;
        out.is_held = out.file.metadata().is_ok_and(is_as_it_was);
        if !out.is_held {
            let _ = out.file.unlock();
        }
        out.is_held
    }

    fn out(&self) -> MutexGuard<'_, Out<File>> {
        self.file.out.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The time now, as the lines have it.
    pub fn now(&self) -> u64 {
        self.file.now()
    }

    /// Keep a text that is saved nowhere else, whose digest is `digest`. Where it begins among the
    /// [`crate::bodies`], or `None` when it could not be kept.
    pub fn keep(&self, digest: &str, text: &[u8]) -> Option<u64> {
        let bodies = self.file.bodies.lock();
        let mut bodies = bodies.unwrap_or_else(PoisonError::into_inner);
        bodies.keep(digest, text)
    }

    /// The recording of a helper that begins now, with a number of its own. `call` is the id of the call that asked
    /// for it.
    #[must_use]
    pub fn helper(&self, call: &str, kind: &str, model: &str, label: &str) -> Self {
        let helper = Self {
            file: Arc::clone(&self.file),
            by: self.file.helpers.fetch_add(1, Ordering::Relaxed) + 1,
        };
        helper.note(What::Helper {
            call: call.into(),
            kind: kind.into(),
            model: model.into(),
            label: label.into(),
        });
        helper
    }

    /// The number of who records here.
    pub fn by(&self) -> u32 {
        self.by
    }
}

/// Hold `file`, so that nobody else writes into it. Somebody who already holds it can take as long as `patience`.
fn hold(file: &File, patience: Duration) -> Result<(), TryLockError> {
    let begun = Instant::now();
    loop {
        match file.try_lock() {
            Err(TryLockError::WouldBlock) if begun.elapsed() < patience => {
                std::thread::sleep(Duration::from_millis(1));
            }
            done => return done,
        }
    }
}

/// The recording at `path`, or an empty one, held for this process alone. `opened` is called before it is held.
fn alone(path: &Path, patience: Duration, opened: impl Fn()) -> Result<File, TraceError> {
    let mut options = File::options();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    loop {
        let file = options.open(path)?;
        opened();
        match hold(&file, patience) {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(TraceError::Busy),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        // Who held it before may have deleted it ([`forget`]).
        if is_there(&file.metadata()?) {
            return Ok(file);
        }
    }
}

/// Whether an open file still has a name.
fn is_there(about: &fs::Metadata) -> bool {
    #[cfg(unix)]
    let is_there = std::os::unix::fs::MetadataExt::nlink(about) > 0;
    #[cfg(not(unix))]
    let is_there = true;
    is_there
}

/// Delete the recording in `folder`, with its texts and copies, unless somebody writes into it.
pub fn forget(folder: &Path) -> Result<(), TraceError> {
    let path = folder.join(FILE);
    let held = alone(&path, Duration::ZERO, || ())?;
    // From here on nobody goes on with it, also when this process ends right now. The file itself goes last: as long as
    // it is there and held, nobody begins another one whose texts would be deleted too. What a link leads to is not a
    // part of the recording.
    if fs::symlink_metadata(&path)?.is_file() {
        held.set_len(0)?;
    }
    for path in [folder.join(bodies::FILE), folder.join(contents::FILE), path] {
        match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(())
}

/// Makes `folder` for its owner alone.
pub(crate) fn private_folder(folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn ends_whole(path: &Path) -> io::Result<bool> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0];
    file.read_exact(&mut last)?;
    Ok(last == *b"\n")
}

/// Whether a process has the file at `path` open to record into it.
pub fn is_being_written(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let is_held = matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock));
    // As when a recording ends: a copy of it can stay open a little longer.
    let _ = file.unlock();
    is_held
}

/// Where the lines go.
struct Out<W> {
    file: W,
    line: Vec<u8>,
    written: u64,
    /// Whether this process is the one that records now.
    is_held: bool,
    /// The file ends in the middle of a line.
    is_torn: bool,
    is_full: bool,
    /// How many events could not be written since the last one that could.
    lost: u64,
}

impl<W: Write> Out<W> {
    fn new(file: W, written: u64) -> Self {
        Self {
            file,
            line: Vec::with_capacity(512),
            written,
            is_held: true,
            is_torn: false,
            is_full: false,
            lost: 0,
        }
    }

    fn put(&mut self, at: u64, by: u32, what: &What<'_>) {
        if self.is_full || !self.is_held {
            return;
        }
        self.line.clear();
        if self.is_torn {
            self.line.push(b'\n');
        }
        if self.lost > 0 {
            self.add(at, 0, &What::Lost { count: self.lost });
        }
        self.add(at, by, what);
        if self.written + self.line.len() as u64 > MOST_BYTES {
            self.is_full = true;
            self.line.truncate(usize::from(self.is_torn));
            self.add(at, 0, &What::Full);
        }
        match self.file.write_all(&self.line) {
            Ok(()) => {
                self.written += self.line.len() as u64;
                (self.is_torn, self.lost) = (false, 0);
            }
            Err(_) => {
                self.is_torn = true;
                self.lost += 1;
            }
        }
    }

    fn add(&mut self, at: u64, by: u32, what: &What<'_>) {
        let begun = self.line.len();
        // Every kind of event is made of texts and numbers, which always have a JSON form.
        if serde_json::to_writer(&mut self.line, &(at, by, what)).is_ok() {
            self.line.push(b'\n');
        } else {
            self.line.truncate(begun);
        }
    }
}

/// What a part of a file held.
#[derive(Debug, Default)]
pub struct Reading {
    /// The conversation, when the reading began at the first line.
    pub take: Option<String>,
    /// When the file was begun, which tells it from another one of the same conversation.
    pub made: Option<u64>,
    pub lines: Vec<Line>,
    /// Lines that a crash or a damaged disk left without a meaning.
    pub damaged: u64,
    /// Events of a kind that this version does not know.
    pub unknown: u64,
    /// Where to read on.
    pub end: u64,
    /// A number made from the last line, by which the next reading knows it when it is there again.
    pub last_line: Option<u64>,
}

/// The whole lines of the file at `path` from `start` on, which is 0 or the end of an earlier reading.
pub fn read(path: &Path, start: u64) -> Result<Reading, TraceError> {
    let mut reading = Reading::default();
    read_each(path, start, &mut reading, |reading, line| {
        reading.lines.push(line);
        true
    })?;
    Ok(reading)
}

/// A number by which a line is known again.
fn mark(line: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    line.hash(&mut hash);
    hash.finish()
}

/// Like [`read`], with each event given to `each` instead of kept. Stops after one for which that is false. `reading`
/// can have the [`last_line`](Reading::last_line) of the reading before.
pub fn read_each(
    path: &Path,
    start: u64,
    reading: &mut Reading,
    mut each: impl FnMut(&mut Reading, Line) -> bool,
) -> Result<(), TraceError> {
    let mut file = BufReader::with_capacity(128 * 1024, File::open(path)?);
    file.seek(SeekFrom::Start(start))?;
    reading.end = start;
    let mut last_line = reading.last_line.take();
    let (mut line, mut before) = (Vec::new(), Vec::new());
    loop {
        std::mem::swap(&mut line, &mut before);
        line.clear();
        let length = (&mut file)
            .take(LONGEST_LINE)
            .read_until(b'\n', &mut line)?;
        let is_whole = line.last() == Some(&b'\n');
        if length == 0 || (!is_whole && (length as u64) < LONGEST_LINE) {
            reading.last_line = last_line.or_else(|| Some(mark(&before)));
            return Ok(());
        }
        let is_first = reading.end == 0;
        reading.end += length as u64;
        if is_first {
            let first = parsed_head(&line)?;
            (reading.take, reading.made) = (first.take, first.made);
            continue;
        }
        // Times are too fine for the same thing to happen twice at the same time.
        if line == before || last_line.take().is_some_and(|last| last == mark(&line)) {
            continue;
        }
        match serde_json::from_slice::<Line>(&line) {
            Ok(event) => {
                if !each(reading, event) {
                    reading.last_line = Some(mark(&line));
                    return Ok(());
                }
            }
            Err(_) if is_event(&line) => reading.unknown += 1,
            Err(_) => reading.damaged += 1,
        }
    }
}

/// When the file at `path` was begun.
pub fn made(path: &Path) -> Result<Option<u64>, TraceError> {
    Ok(head(path)?.made)
}

fn head(path: &Path) -> Result<Head, TraceError> {
    let mut first = Vec::new();
    let file = BufReader::with_capacity(256, File::open(path)?);
    file.take(LONGEST_LINE).read_until(b'\n', &mut first)?;
    parsed_head(&first)
}

fn parsed_head(line: &[u8]) -> Result<Head, TraceError> {
    let head: Option<Head> = serde_json::from_slice(line).ok();
    match head {
        Some(head) if head.v == VERSION => Ok(head),
        Some(head) => Err(TraceError::Version(head.v)),
        None => Err(TraceError::Version("unknown".into())),
    }
}

/// Whether a line that has no meaning here is an event all the same.
fn is_event(line: &[u8]) -> bool {
    serde_json::from_slice::<(u64, u32, serde_json::Value)>(line).is_ok()
}

#[cfg(test)]
mod tests;
