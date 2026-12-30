//! Somebody who is told what the looks at a project see while a turn runs, such as the recording of a conversation.
//! Undo takes the looks anyway, so nobody has to walk through the project a second time.
//!
//! A watcher works on the threads of the looks, not on the one of the turn. The next call that may change files waits
//! for it, as it waits for the look.

use super::look::{Ignored, Named, Scan};
use super::{TurnFileDelta, TurnUndoGuard};
use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;
use std::thread::{Builder, JoinHandle};
use std::time::SystemTime;

/// One file as a look found it.
#[derive(Clone, Copy, Debug)]
pub struct FileSeen<'a> {
    pub path: &'a str,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub mode: Option<u32>,
    /// What is in it. `None` when the look did not keep that, because of its limits.
    pub content: Option<&'a [u8]>,
}

/// What one look found.
pub struct View<'a> {
    root: &'a Path,
    scan: &'a Scan,
    named: Option<&'a Named>,
    ignored: RefCell<Ignored<'a>>,
}

impl<'a> View<'a> {
    fn new(root: &'a Path, scan: &'a Scan, named: Option<&'a Named>) -> Self {
        Self {
            root,
            scan,
            named,
            ignored: RefCell::new(Ignored::new(root)),
        }
    }

    /// The folder that was looked at.
    pub fn root(&self) -> &Path {
        self.root
    }

    /// The files and links that are there, by their names in order.
    pub fn files(&self) -> impl Iterator<Item = FileSeen<'_>> {
        self.scan.files()
    }

    /// The file `path`, when the look saw it.
    pub fn file(&self, path: &str) -> Option<FileSeen<'_>> {
        self.scan.file(path)
    }

    /// What is in the file `path`, when that was kept.
    pub fn content(&self, path: &str) -> Option<&[u8]> {
        let named = self.named.and_then(|named| named.content(path));
        named
            .or_else(|| self.scan.content(path))
            .map(|bytes| &**bytes)
    }

    /// Whether there certainly was no such file.
    pub fn lacks(&self, path: &str) -> bool {
        self.scan.lacks(path)
    }

    /// Folders of which the look does not know what is in them, each with a `/` at the end. The project is `./`.
    pub fn unseen(&self) -> Vec<String> {
        self.scan.in_doubt(self.scan)
    }

    /// Whether Git ignores the file `path`, by the rules from the folder `top` down, where the repository is.
    pub fn is_ignored(&self, top: &Path, path: &str) -> bool {
        let file = self.root.join(path);
        self.ignored.borrow_mut().is_file_ignored(top, &file)
    }
}

/// What a look found to be different from before the turn.
pub struct Changes<'a> {
    pub files: &'a [TurnFileDelta],
    /// Files that changed and of which one of the two looks kept nothing. A name with a `/` at its end is a folder of
    /// which that is not known.
    pub missed: &'a [String],
    pub before: View<'a>,
    pub now: View<'a>,
}

/// Is told what the looks of one turn see.
pub trait Watch: Send + Sync {
    /// How the project is as the turn begins. `false` to be asked again when the first call that may change files
    /// begins, about the same moment. `is_last` says that there is no other time.
    fn begins(&self, project: &View<'_>, is_last: bool) -> bool;

    /// What is different after the call `call`, or after something without a name, or at the end of the turn.
    fn looked(&self, call: Option<&str>, changes: &Changes<'_>);
}

/// Who watches a turn.
pub(super) struct Watching {
    pub(super) who: Arc<dyn Watch>,
    /// Is being told how the project was. Gives whether it wanted to hear that.
    pub(super) begins: Option<JoinHandle<bool>>,
}

impl Watching {
    fn new(who: Arc<dyn Watch>) -> Self {
        Self { who, begins: None }
    }

    /// Tells how the project was, on another thread. When there cannot be one, the watcher never hears it.
    fn begin(&mut self, root: &Path, before: &Arc<Scan>, is_last: bool) {
        let (who, root, before) = (
            Arc::clone(&self.who),
            root.to_path_buf(),
            Arc::clone(before),
        );
        let tell = move || who.begins(&View::new(&root, &before, None), is_last);
        self.begins = Builder::new().name("undo-begin".into()).spawn(tell).ok();
    }

    /// Waits until the watcher knows how the project was. Whether it wanted to.
    pub(super) fn settled(&mut self) -> bool {
        // One that panicked knows nothing, and asking it again would not help.
        self.begins
            .take()
            .is_none_or(|begins| begins.join().unwrap_or(true))
    }
}

/// Tells `who` what the look `now` found.
pub(super) fn tell(
    who: &dyn Watch,
    call: Option<&str>,
    (files, missed): (&[TurnFileDelta], &[String]),
    (root, before, named, now): (&Path, &Scan, &Named, &Scan),
) {
    let changes = Changes {
        files,
        missed,
        before: View::new(root, before, Some(named)),
        now: View::new(root, now, None),
    };
    who.looked(call, &changes);
}

impl TurnUndoGuard {
    /// From now on `who` is told what the looks of this turn see.
    #[must_use]
    pub fn watched_by(mut self, who: Arc<dyn Watch>) -> Self {
        let mut watching = Watching::new(who);
        watching.begin(&self.project_root, &self.before, false);
        self.watching = Some(watching);
        self
    }

    /// The first call that may change files is about to begin.
    pub(super) fn tell_before_the_first(&mut self) {
        if let Some(watching) = &mut self.watching
            && !watching.settled()
        {
            watching.begin(&self.project_root, &self.before, true);
        }
    }
}
