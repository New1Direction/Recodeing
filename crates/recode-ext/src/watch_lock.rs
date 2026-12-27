//! Tells whether a program that looks after something is still there.
//!
//! The one that looks after it holds the lock of a small file. The system lets go of the lock when that
//! program ends, however it ends, so another dashboard, or the next one, can tell work that goes on from
//! work that was cut off. A process number would not do: another program can have got it since.
//!
//! # Limits
//!
//! - The file system needs working `flock`-style locks. Without them nothing can be looked after, and
//!   [`watch`] says so.
//! - A lock that was let go can look held for a few milliseconds more, if this program is just starting
//!   another one: the new process has a copy of every open file until it runs its own program.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::Path;

/// Held for as long as something is looked after.
#[derive(Debug)]
pub struct Watch {
    /// Dropping it lets go of the lock.
    lock: File,
}

impl Watch {
    /// The same lock, for a program that goes on looking after it when this one is gone. It is free once
    /// both have let go of it.
    pub fn share(&self) -> io::Result<File> {
        self.lock.try_clone()
    }
}

/// Whether something is looked after now.
#[derive(Debug)]
pub enum Watched {
    /// Another one holds it, in this program or another.
    Yes,
    /// Nobody does any more. The lock is ours now, so that only one clears up.
    NoLonger(Watch),
    /// There is no file: it was never looked after, or it is over and cleared up.
    Never,
}

/// Starts to look after what `file` stands for.
pub fn watch(file: &Path) -> io::Result<Watch> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(file)?;
    match lock.try_lock() {
        Ok(()) => Ok(Watch { lock }),
        Err(TryLockError::Error(error)) => Err(error),
        Err(TryLockError::WouldBlock) => Err(io::ErrorKind::WouldBlock.into()),
    }
}

/// Looks whether what `file` stands for is looked after.
pub fn look(file: &Path) -> io::Result<Watched> {
    let lock = match File::options().write(true).open(file) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Watched::Never),
        Err(error) => return Err(error),
    };
    match lock.try_lock() {
        Ok(()) => Ok(Watched::NoLonger(Watch { lock })),
        Err(TryLockError::WouldBlock) => Ok(Watched::Yes),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// It is over, and what came of it is saved: nobody has to look any more.
pub fn finish(file: &Path, watch: Watch) {
    // A file that stays is found by the next look, which clears up again.
    let _ = fs::remove_file(file);
    drop(watch);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Looks again while other tests start programs, which can keep a lock for a moment.
    fn look_when_let_go(file: &Path) -> Watched {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match look(file).unwrap() {
                Watched::Yes if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                found => return found,
            }
        }
    }

    #[test]
    fn what_is_looked_after_is_told_from_what_was_cut_off() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("watch/one.lock");
        assert!(matches!(look(&file).unwrap(), Watched::Never));
        let held = watch(&file).unwrap();
        assert!(matches!(look(&file).unwrap(), Watched::Yes));
        assert_eq!(watch(&file).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        // What the system does when the program ends.
        drop(held);
        let Watched::NoLonger(ours) = look_when_let_go(&file) else {
            panic!("nobody holds it");
        };
        assert!(
            matches!(look(&file).unwrap(), Watched::Yes),
            "only one clears up"
        );
        finish(&file, ours);
        assert!(matches!(look(&file).unwrap(), Watched::Never));
    }

    #[test]
    fn a_shared_lock_is_free_when_both_have_let_go() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("one.lock");
        let held = watch(&file).unwrap();
        let shared = held.share().unwrap();
        drop(held);
        assert!(matches!(look(&file).unwrap(), Watched::Yes));
        drop(shared);
        assert!(matches!(look_when_let_go(&file), Watched::NoLonger(_)));
    }
}
