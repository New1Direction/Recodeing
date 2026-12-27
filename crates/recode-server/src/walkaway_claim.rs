//! Which dashboard is at work on a run.
//!
//! All dashboards of a person keep their runs in one `walkaway.db`, and each reads all of them. Whoever
//! is at work on a run holds its lock ([`recode_ext::watch_lock`]). So another dashboard does not take
//! the run for one that was cut off, remove its folder, or go on with it as well.
//!
//! # Limits
//!
//! - A dashboard learns what became of another's run when somebody asks it for the run or the list. It
//!   does not list runs that another started after it, and one that another went on with and ended shows
//!   as it was here until somebody wants to do something with it. That is refused once.
//! - A dashboard of version 1.31.0 or earlier holds no lock, so its runs look cut off here.

use super::handle::{WalkAwayRunHandle, hydrate_handle_from_stored, hydrate_run_of_another};
use super::persist::Seen;
use super::runtime::{WalkAwayManager, saved_runs_file};
use recode_ext::watch_lock::{Watch, Watched, look, watch};
use recode_store::{Store, StoredWalkAwayEvent, StoredWalkAwayRun};
use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How many saved events of a run are read back.
const MAX_EVENTS: usize = 1_000;
/// A lock that was let go can look held for a few milliseconds, while this program starts another one.
const PATIENCE: Duration = Duration::from_millis(500);
const LOOK_EVERY: Duration = Duration::from_millis(10);
const BUSY: &str = "another dashboard on this computer is at work on this run, or its agent is still \
    being stopped. Discard it there, or try again once it has ended";

/// The lock of a run, or nothing where runs are not saved, as nobody else can know them then.
pub(crate) struct Claim(Option<Watch>);

impl Claim {
    /// For a program that may outlive this one, and until then is at work on the run too.
    pub(crate) fn share(&self) -> io::Result<Option<File>> {
        self.0.as_ref().map(Watch::share).transpose()
    }
}

/// While this is there, no other dashboard touches the run.
pub(crate) struct Hold {
    handle: Arc<WalkAwayRunHandle>,
    /// False if something else in this dashboard had the run already, and keeps it.
    pub(crate) is_first: bool,
}

impl Hold {
    /// Of a run that was made with its claim.
    pub(crate) fn of_new(handle: &Arc<WalkAwayRunHandle>) -> Self {
        Self {
            handle: Arc::clone(handle),
            is_first: true,
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if self.is_first {
            let mut inner = self.handle.lock_inner();
            inner.is_working = false;
            inner.claim = None;
        }
    }
}

fn lock_file(data: &Path, run_id: &str) -> PathBuf {
    data.join("walkaway-watch").join(format!("{run_id}.lock"))
}

fn is_held(data: &Path, run_id: &str) -> bool {
    // Where nobody can tell, the run is left alone.
    matches!(look(&lock_file(data, run_id)), Ok(Watched::Yes) | Err(_))
}

type SavedRun = (StoredWalkAwayRun, Vec<StoredWalkAwayEvent>);

fn read_run(store: &Store, run_id: &str) -> Option<SavedRun> {
    let run = store.get_walkaway_run(run_id).ok().flatten()?;
    let ids = [run_id.to_string()];
    let events = store.list_walkaway_events_batch(&ids, MAX_EVENTS);
    let events = events.unwrap_or_default().remove(run_id);
    Some((run, events.unwrap_or_default()))
}

/// The saved runs, as they are now.
pub(super) fn read_runs(
    store: &Store,
    data: &Path,
    seen: &Seen,
) -> HashMap<String, Arc<WalkAwayRunHandle>> {
    let runs = store
        .list_walkaway_runs(None, false, 200)
        .unwrap_or_default();
    let ids: Vec<String> = runs.iter().map(|run| run.id.clone()).collect();
    if ids.is_empty() {
        return HashMap::new();
    }
    let events = store.list_walkaway_events_batch(&ids, MAX_EVENTS);
    let mut events = events.unwrap_or_default();
    let mut handles = HashMap::with_capacity(runs.len());
    for run in runs {
        let its_events = events.remove(&run.id).unwrap_or_default();
        let is_active = run.state.is_active();
        let handle = if is_active && is_held(data, &run.id) {
            seen.note(&run);
            hydrate_run_of_another(run, &its_events)
        } else {
            // One that was active may have ended after the list was read, and before its lock was free.
            let again = is_active.then(|| read_run(store, &run.id)).flatten();
            let (run, events) = again.unwrap_or((run, its_events));
            seen.note(&run);
            hydrate_handle_from_stored(run, &events)
        };
        handles.insert(handle.id.clone(), Arc::new(handle));
    }
    handles
}

impl WalkAwayManager {
    /// Where the locks are, if runs are saved.
    fn shared_data(&self) -> Option<&Path> {
        self.persister.as_ref()?;
        self.data_dir.as_deref()
    }

    fn saved_runs(&self) -> Option<Store> {
        Store::open(saved_runs_file(self.shared_data()?)).ok()
    }

    /// A run as it is saved, and whether that is how this dashboard wrote or read it last.
    fn saved_run(&self, run_id: &str) -> Option<(SavedRun, bool)> {
        let persister = self.persister.as_ref()?;
        // Its own writes come first. One that failed is not there, and was not noted either.
        let _ = persister.flush_sync();
        let saved = read_run(&self.saved_runs()?, run_id)?;
        let is_same = persister.seen.is_same(&saved.0);
        Some((saved, is_same))
    }

    /// Whether a run is saved as one that was not discarded, if that can be known.
    pub(crate) fn is_saved_as_kept(&self, run_id: &str) -> Option<bool> {
        let saved = self.saved_runs()?.get_walkaway_run(run_id).ok()?;
        Some(saved.is_some_and(|run| !run.archived))
    }

    /// The lock of a run that nobody has.
    pub(crate) fn claim(&self, run_id: &str) -> io::Result<Claim> {
        let Some(data) = self.shared_data() else {
            return Ok(Claim(None));
        };
        watch(&lock_file(data, run_id)).map(|watch| Claim(Some(watch)))
    }

    /// Keep other dashboards from a run, or say why that cannot be. It is also refused when another one
    /// changed the run since it was read here, which is then read again.
    pub(crate) fn hold(&self, handle: &Arc<WalkAwayRunHandle>) -> Result<Hold, String> {
        let deadline = Instant::now() + PATIENCE;
        let hold = loop {
            if let Some(hold) = self.try_hold(handle, Instant::now() >= deadline)? {
                break hold;
            }
            std::thread::sleep(LOOK_EVERY);
        };
        if !hold.is_first {
            return Ok(hold);
        }
        let Some(((run, events), is_same)) = self.saved_run(&handle.id) else {
            return Ok(hold);
        };
        if run.archived {
            self.forget(&handle.id);
            return Err("another dashboard has discarded this run".to_string());
        }
        if !is_same {
            drop(hold);
            self.replace(handle, run, |run| hydrate_handle_from_stored(run, &events));
            return Err(
                "another dashboard went on with this run. Look at it again first".to_string(),
            );
        }
        Ok(hold)
    }

    /// `None` when another program has it, and may let go of it soon.
    fn try_hold(
        &self,
        handle: &Arc<WalkAwayRunHandle>,
        is_last: bool,
    ) -> Result<Option<Hold>, String> {
        // `current` looks at the claim under this lock too, and so never takes ours for another's.
        let _runs = self.runs.write().unwrap_or_else(|p| p.into_inner());
        let mut inner = handle.lock_inner();
        let is_first = inner.claim.is_none();
        if is_first {
            match self.claim(&handle.id) {
                Ok(claim) => inner.claim = Some(claim),
                Err(error) if error.kind() != io::ErrorKind::WouldBlock => {
                    return Err(format!("cannot tell whether this run is at work: {error}"));
                }
                Err(_) if is_last => return Err(BUSY.to_string()),
                Err(_) => return Ok(None),
            }
        }
        Ok(Some(Hold {
            handle: Arc::clone(handle),
            is_first,
        }))
    }

    /// The run as it is now, if another dashboard is or was at work on it.
    pub(crate) fn current(&self, handle: Arc<WalkAwayRunHandle>) -> Option<Arc<WalkAwayRunHandle>> {
        let Some(data) = self.shared_data().filter(|_| !handle.is_claimed()) else {
            return Some(handle);
        };
        // Before the run is read: who lets go of the lock has saved how the run ended.
        let is_held = is_held(data, &handle.id);
        if !is_held && !handle.is_of_another {
            return Some(handle);
        }
        let Some(((run, events), is_same)) = self.saved_run(&handle.id) else {
            return Some(handle);
        };
        if run.archived {
            self.forget(&handle.id);
            return None;
        }
        if !handle.is_of_another && is_same {
            return Some(handle);
        }
        Some(self.replace(&handle, run, |run| {
            if is_held {
                hydrate_run_of_another(run, &events)
            } else {
                hydrate_handle_from_stored(run, &events)
            }
        }))
    }

    /// Put the saved `run` in the place of `handle`, unless this dashboard has the run by now.
    fn replace(
        &self,
        handle: &Arc<WalkAwayRunHandle>,
        run: StoredWalkAwayRun,
        read: impl FnOnce(StoredWalkAwayRun) -> WalkAwayRunHandle,
    ) -> Arc<WalkAwayRunHandle> {
        let mut runs = self.runs.write().unwrap_or_else(|p| p.into_inner());
        match runs.get_mut(&handle.id) {
            Some(here) if Arc::ptr_eq(here, handle) && !handle.is_claimed() => {
                if let Some(persister) = self.persister.as_ref() {
                    persister.seen.note(&run);
                }
                *here = Arc::new(read(run));
                Arc::clone(here)
            }
            Some(here) => Arc::clone(here),
            None => Arc::clone(handle),
        }
    }

    pub(crate) fn forget(&self, run_id: &str) {
        let mut runs = self.runs.write().unwrap_or_else(|p| p.into_inner());
        runs.remove(run_id);
    }

    /// The run is archived, so nobody has to look at its lock any more.
    pub(crate) fn remove_lock(&self, run_id: &str) {
        if let Some(data) = self.shared_data() {
            // One that stays is empty and stands for nothing.
            let _ = std::fs::remove_file(lock_file(data, run_id));
        }
    }
}
