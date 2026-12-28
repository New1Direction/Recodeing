//! A folder that is held: a program that is started in it starts there, whatever took its place since it was looked at.

#![cfg(unix)]

use recode_core::Coded;
use recode_tools::HeldFolder;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The folder of a run, `work/run`, and one that is none of its business, `outside/run`. Each says in `name` which it is.
struct Places {
    _temp: tempfile::TempDir,
    top: PathBuf,
}

impl Places {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        for place in ["work", "outside"] {
            fs::create_dir_all(top.join(place).join("run")).unwrap();
            fs::write(top.join(place).join("run/name"), place).unwrap();
        }
        Self { _temp: temp, top }
    }

    fn run(&self) -> PathBuf {
        self.top.join("work/run")
    }

    /// Moves `place` away and puts a link to `target` where it was.
    fn replace(&self, place: &str, target: &str) {
        fs::rename(self.top.join(place), self.top.join("moved")).unwrap();
        symlink(self.top.join(target), self.top.join(place)).unwrap();
    }
}

fn said_by(program: &mut Command) -> String {
    let ended = program.output().unwrap();
    assert!(ended.status.success(), "{ended:?}");
    String::from_utf8(ended.stdout).unwrap()
}

/// What a program finds that is started in `folder`.
fn found_by_a_program(folder: impl AsRef<Path>) -> String {
    said_by(Command::new("/bin/cat").arg("name").current_dir(folder))
}

#[test]
fn a_program_starts_in_the_folder_that_was_looked_at_and_not_in_what_took_its_place() {
    for (place, target) in [("work/run", "outside/run"), ("work", "outside")] {
        let places = Places::new();
        let held = HeldFolder::open(&places.run()).unwrap();

        places.replace(place, target);

        assert_eq!(found_by_a_program(places.run()), "outside", "{place}");
        assert_eq!(found_by_a_program(&held), "work", "{place}");
        let read = fs::read_to_string(held.as_ref().join("name")).unwrap();
        assert_eq!(read, "work", "{place}");
        assert_eq!(held.path(), places.run());
    }
}

#[test]
fn a_file_is_opened_in_the_folder_that_was_looked_at() {
    let places = Places::new();
    let held = HeldFolder::open(&places.run()).unwrap();
    places.replace("work/run", "outside/run");

    let mut read = String::new();
    let mut file = held.open_file(Path::new("name")).unwrap();
    file.read_to_string(&mut read).unwrap();

    assert_eq!(read, "work");
}

/// A command can put a link among the files, or a pipe that nothing ever writes to.
#[test]
fn only_a_file_of_the_folder_itself_is_opened() {
    let places = Places::new();
    let run = places.run();
    let outside = places.top.join("outside/run");
    symlink(outside.join("name"), run.join("link")).unwrap();
    symlink(&outside, run.join("folder")).unwrap();
    said_by(Command::new("mkfifo").arg(run.join("pipe")));
    fs::create_dir(run.join("inside")).unwrap();
    let held = HeldFolder::open(&run).unwrap();

    let above = "../../outside/run/name";
    for name in ["link", "folder/name", "pipe", "inside", "", above] {
        assert!(held.open_file(Path::new(name)).is_err(), "{name}");
    }
    assert!(held.open_file(&outside.join("name")).is_err());
}

/// What Recodeing itself does with the files of a run goes through the name as well.
#[test]
fn files_are_made_replaced_and_removed_in_the_folder_that_was_looked_at() {
    let places = Places::new();
    let (run, outside) = (places.run(), places.top.join("outside/run"));
    symlink(outside.join("name"), run.join("link")).unwrap();
    let held = HeldFolder::open(&run).unwrap();
    places.replace("work/run", "outside/run");
    let at = |name: &str| held.as_ref().join(name);

    let mut made = tempfile::NamedTempFile::new_in(&held).unwrap();
    made.write_all(b"new").unwrap();
    made.persist(at("name")).unwrap();
    assert!(fs::symlink_metadata(at("link")).unwrap().is_symlink());
    fs::remove_file(at("link")).unwrap();
    fs::create_dir_all(at("folder/in")).unwrap();
    fs::remove_dir_all(at("folder")).unwrap();

    let moved = places.top.join("moved");
    assert_eq!(fs::read_to_string(moved.join("name")).unwrap(), "new");
    assert_eq!(fs::read_dir(&moved).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(outside.join("name")).unwrap(), "outside");
}

/// macOS turns the number of a folder into its path of that moment and goes along that. A link that is put there just
/// then is followed, unless the name says to follow none.
#[cfg(target_vendor = "apple")]
#[test]
fn the_name_of_a_held_folder_leads_through_no_link() {
    if !Path::new("/.nofollow/").exists() {
        return; // An older system does not know the word for it.
    }
    let places = Places::new();
    symlink(places.top.join("outside/run"), places.run().join("link")).unwrap();
    let held = HeldFolder::open(&places.run()).unwrap();

    let through = fs::read_to_string(held.as_ref().join("link/name"));

    assert!(through.is_err(), "{through:?} by {held:?}");
}

/// It would keep its files elsewhere otherwise, and show the person a path that says nothing.
#[test]
fn a_program_knows_the_folder_by_its_usual_path() {
    let places = Places::new();
    let held = HeldFolder::open(&places.run()).unwrap();

    let known = said_by(Command::new("/bin/pwd").arg("-P").current_dir(&held));

    assert_eq!(Path::new(known.trim_end()), places.run());
}

#[test]
fn a_folder_that_a_link_leads_to_is_not_held_and_the_link_is_named() {
    for (place, target) in [("work/run", "outside/run"), ("work", "outside")] {
        let places = Places::new();
        places.replace(place, target);

        let refused = HeldFolder::open(&places.run()).unwrap_err();

        assert_eq!(refused.code(), "project_replaced", "{place}");
        let link = places.top.join(place).display().to_string();
        assert!(refused.to_string().ends_with(&link), "{refused}");
    }
}

/// macOS keeps its folders for temporary files behind one.
#[test]
fn a_link_that_the_system_made_is_followed() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("name"), "here").unwrap();

    let held = HeldFolder::open(temp.path()).unwrap();

    assert_eq!(found_by_a_program(&held), "here");
}

#[test]
fn a_folder_that_is_gone_or_is_a_file_is_told_apart_from_a_replaced_one() {
    let places = Places::new();
    for name in ["gone", "name"] {
        let refused = HeldFolder::open(&places.run().join(name)).unwrap_err();
        assert_eq!(refused.code(), "path_unknown", "{name}: {refused}");
        assert!(refused.to_string().contains(name), "{refused}");
    }
}

/// Two places whose contents change places all the time, in one step: at no moment is one of them empty.
fn while_swapped(one: &Path, other: &Path, work: impl FnOnce()) {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let swapped = scope.spawn(|| {
            while !is_over.load(Ordering::Relaxed) {
                renameat_with(CWD, one, CWD, other, RenameFlags::EXCHANGE)?;
            }
            Ok::<_, rustix::io::Errno>(())
        });
        work();
        is_over.store(true, Ordering::Relaxed);
        swapped.join().unwrap().unwrap();
    });
}

/// Before it is held and after, a link takes the place of the folder, or of the one above it.
#[test]
fn a_folder_that_is_replaced_again_and_again_is_held_or_refused_and_never_another() {
    const ENOUGH: usize = 2_000;
    const READS: usize = 5;
    const STARTS: usize = 50;
    for (place, target) in [("work/run", "outside/run"), ("work", "outside")] {
        let places = Places::new();
        let (run, link) = (places.run(), places.top.join("link"));
        symlink(places.top.join(target), &link).unwrap();
        let is_by_path = |folder: &HeldFolder| folder.as_ref().ends_with("work/run");
        let usually = is_by_path(&HeldFolder::open(&run).unwrap());

        let (mut held, mut refused, mut unusual, mut found) = (0, 0, 0, Vec::new());
        let started = Instant::now();
        while_swapped(&places.top.join(place), &link, || {
            let in_time = || started.elapsed() < Duration::from_secs(60);
            while (held < ENOUGH || refused < ENOUGH) && in_time() {
                let Ok(folder) = HeldFolder::open(&run) else {
                    refused += 1;
                    continue;
                };
                held += 1;
                unusual += usize::from(is_by_path(&folder) != usually);
                let name = folder.as_ref().join("name");
                found.extend((0..READS).map(|_| fs::read_to_string(&name)));
                if held % (ENOUGH / STARTS) == 0 {
                    let mut program = Command::new("/bin/cat");
                    let ended = program.arg("name").current_dir(&folder).output();
                    found.push(ended.map(|ended| String::from_utf8(ended.stdout).unwrap()));
                }
            }
        });

        let of = |name: &str| {
            found
                .iter()
                .flatten()
                .filter(|found| *found == name)
                .count()
        };
        assert_eq!(of("outside"), 0, "{place}: of {}", found.len());
        assert_eq!(
            unusual, 0,
            "{place}: of {held}, the name is of another kind"
        );
        assert!(
            of("work") > held && held >= ENOUGH && refused >= ENOUGH,
            "{place}: {held} held, {refused} refused"
        );
    }
}
