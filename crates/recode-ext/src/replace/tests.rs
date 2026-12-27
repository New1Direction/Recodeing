//! Something else writes at every moment, on a disk that can have two files change places and on one that
//! cannot. The second is only imitated.

use super::*;
use std::cell::RefCell;

/// What somebody saves meanwhile.
const MINE: &str = "mine\n";
const OLD: &str = "old\n";
const NEW: &str = "new\n";

#[derive(Clone, Copy, Debug)]
enum Disk {
    Swaps,
    CannotSwap,
}

const DISKS: [Disk; 2] = [Disk::Swaps, Disk::CannotSwap];

fn read(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap()
}

/// Knows a file by its text.
fn is(text: &'static str) -> impl Fn(&Path) -> Result<bool> {
    move |file| Ok(std::fs::read_to_string(file)? == text)
}

struct Folder(tempfile::TempDir);

impl Folder {
    fn with(text: &str) -> Self {
        let folder = Self(tempfile::tempdir().unwrap());
        std::fs::write(folder.file(), text).unwrap();
        folder
    }

    fn file(&self) -> PathBuf {
        self.0.path().join("file")
    }

    /// What is beside the place.
    fn beside(&self) -> Vec<PathBuf> {
        let all = std::fs::read_dir(self.0.path()).unwrap();
        let all = all.map(|entry| entry.unwrap().path());
        all.filter(|path| *path != self.file()).collect()
    }

    /// Give the place `text` when it has `old`. Meanwhile `act` is called at each moment, as `disk` has them.
    fn give(
        &self,
        old: Option<&'static str>,
        disk: Disk,
        act: impl FnMut(Moment, &Path) + 'static,
    ) -> Done {
        let file = self.file();
        let act = RefCell::new(act);
        let at = |moment| {
            act.borrow_mut()(moment, &file);
            match (moment, disk) {
                (Moment::Swapping, Disk::CannotSwap) => Err(ErrorKind::Unsupported.into()),
                _ => Ok(()),
            }
        };
        let place = Place::watched(&file, &at);
        let new = place
            .file_beside(
                |file| std::io::Write::write_all(file, NEW.as_bytes()),
                |_| Ok(()),
            )
            .unwrap();
        let is_old = old.map(is);
        let is_old = is_old.as_ref().map(|is_old| is_old as Knows<'_>);
        place.give(new, is_old, &is(NEW))
    }
}

#[test]
fn a_file_takes_the_place_of_the_one_that_is_known() {
    for disk in DISKS {
        let folder = Folder::with(OLD);
        folder.give(Some(OLD), disk, |_, _| {}).unwrap();
        assert_eq!(read(&folder.file()), NEW, "{disk:?}");
        assert!(folder.beside().is_empty(), "{disk:?}");
    }
}

#[test]
fn what_somebody_saves_right_before_stays() {
    for disk in DISKS {
        let folder = Folder::with(OLD);
        let done = folder.give(Some(OLD), disk, |moment, file| {
            // When it goes back, the two change places again.
            if moment == Moment::Swapping && read(file) == OLD {
                std::fs::write(file, MINE).unwrap();
            }
        });
        assert!(matches!(done, Err(ReplaceError::Changed)), "{done:?}");
        assert_eq!(read(&folder.file()), MINE, "{disk:?}");
        assert!(folder.beside().is_empty(), "{disk:?}");
    }
}

#[test]
fn of_two_versions_that_nobody_knows_both_stay() {
    for disk in DISKS {
        let folder = Folder::with(OLD);
        let mut swaps = 0;
        let done = folder.give(Some(OLD), disk, move |moment, file| match moment {
            Moment::Swapping => {
                swaps += 1;
                if swaps == 1 {
                    std::fs::write(file, MINE).unwrap();
                }
            }
            // Into the new file, or into the empty place.
            Moment::Moved => std::fs::write(file, "mine too\n").unwrap(),
            _ => {}
        });
        let Err(ReplaceError::SetAside(beside)) = done else {
            panic!("{done:?}");
        };
        let mut both = [read(&folder.file()), read(&beside)];
        both.sort();
        assert_eq!(both, [MINE, "mine too\n"], "{disk:?}");
        assert_eq!(folder.beside(), [beside], "{disk:?}");
    }
}

#[test]
fn a_file_that_somebody_makes_in_an_empty_place_stays() {
    let folder = Folder::with(MINE);
    let done = folder.give(None, Disk::Swaps, |_, _| {});
    assert!(matches!(done, Err(ReplaceError::Changed)), "{done:?}");
    assert_eq!(read(&folder.file()), MINE);
    assert!(folder.beside().is_empty());

    // The known one was moved out of the way, and is not needed.
    let folder = Folder::with(OLD);
    let done = folder.give(Some(OLD), Disk::CannotSwap, |moment, file| {
        if moment == Moment::Moved {
            std::fs::write(file, MINE).unwrap();
        }
    });
    assert!(matches!(done, Err(ReplaceError::Changed)), "{done:?}");
    assert_eq!(read(&folder.file()), MINE);
    assert!(folder.beside().is_empty());
}

#[test]
fn a_file_that_somebody_deletes_is_not_made_again() {
    for disk in DISKS {
        let folder = Folder::with(OLD);
        let done = folder.give(Some(OLD), disk, |moment, file| {
            if moment == Moment::Swapping {
                std::fs::remove_file(file).unwrap();
            }
        });
        assert!(matches!(done, Err(ReplaceError::Changed)), "{done:?}");
        assert!(!folder.file().exists(), "{disk:?}");
        assert!(folder.beside().is_empty(), "{disk:?}");
    }
}

#[test]
fn only_the_file_that_is_known_is_removed() {
    let folder = Folder::with(MINE);
    let file = folder.file();
    let place = Place::new(&file);
    let done = place.clear(&is(OLD));
    assert!(matches!(done, Err(ReplaceError::Changed)), "{done:?}");
    assert_eq!(read(&file), MINE);
    // Not known is not another one, and the file stays as well.
    let done = place.clear(&|_| Err(ErrorKind::PermissionDenied.into()));
    assert!(matches!(done, Err(ReplaceError::Io(_))), "{done:?}");
    assert_eq!(read(&file), MINE);
    assert!(folder.beside().is_empty());

    place.clear(&is(MINE)).unwrap();
    assert!(!file.exists());
    assert!(folder.beside().is_empty());
    assert!(matches!(place.clear(&is(MINE)), Err(ReplaceError::Changed)));
}

#[test]
fn a_new_file_that_cannot_be_finished_leaves_nothing() {
    let folder = Folder::with(OLD);
    let file = folder.file();
    let full = || Error::from(ErrorKind::StorageFull);
    let place = Place::new(&file);
    place.file_beside(|_| Err(full()), |_| Ok(())).unwrap_err();
    place.file_beside(|_| Ok(()), |_| Err(full())).unwrap_err();
    place.link_beside(|_| Err(full())).unwrap_err();
    let at = |moment| match moment {
        Moment::Written => Err(full()),
        _ => Ok(()),
    };
    let watched = Place::watched(&file, &at);
    watched.file_beside(|_| Ok(()), |_| Ok(())).unwrap_err();
    place.file_beside(|_| Ok(()), |_| Ok(())).unwrap().discard();
    assert_eq!(read(&file), OLD);
    assert!(folder.beside().is_empty());
}
