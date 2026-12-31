//! Waiting until a file was written to.
#![cfg(unix)]

use recode_ffi::{NativeError, Watch, Woken};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::os::unix::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// A wait that takes this long has missed what it was for.
const LONG: Duration = Duration::from_secs(10);
/// How long nothing is given to happen.
const SHORT: Duration = Duration::from_millis(50);

/// A folder that goes away with it, and a file in it.
fn a_file() -> (tempfile::TempDir, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("file");
    fs::write(&file, "first\n").unwrap();
    (folder, file)
}

fn append(file: &Path, text: &str) {
    let mut file = OpenOptions::new().append(true).open(file).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

#[test]
fn an_append_wakes_the_waiter() {
    let (_folder, file) = a_file();
    let watch = Watch::open(&file).unwrap();
    let begun = Instant::now();
    std::thread::scope(|threads| {
        threads.spawn(|| {
            std::thread::sleep(Duration::from_millis(200));
            append(&file, "more\n");
        });
        assert_eq!(watch.wait(LONG).unwrap(), Woken::Changed);
    });
    assert!((Duration::from_millis(190)..LONG / 2).contains(&begun.elapsed()));
}

#[test]
fn what_happens_while_nobody_waits_is_kept() {
    let (_folder, file) = a_file();
    let watch = Watch::open(&file).unwrap();
    append(&file, "before the first wait");
    assert_eq!(watch.wait(LONG).unwrap(), Woken::Changed);
    assert_eq!(watch.wait(SHORT).unwrap(), Woken::Timeout);
    append(&file, "between");
    append(&file, "two waits");
    assert_eq!(watch.wait(LONG).unwrap(), Woken::Changed);
    assert_eq!(watch.wait(SHORT).unwrap(), Woken::Timeout);
    File::create(&file).unwrap(); // which empties it
    assert_eq!(watch.wait(LONG).unwrap(), Woken::Changed);
}

#[test]
fn who_reads_on_after_each_report_misses_nothing() {
    let (_folder, file) = a_file();
    let watch = Watch::open(&file).unwrap();
    let mut reader = File::open(&file).unwrap();
    let mut seen = String::new();
    std::thread::scope(|threads| {
        threads.spawn(|| (0..100).for_each(|number| append(&file, &format!("{number}\n"))));
        loop {
            reader.read_to_string(&mut seen).unwrap();
            if seen.ends_with("\n99\n") {
                break;
            }
            assert_eq!(watch.wait(LONG).unwrap(), Woken::Changed, "{seen}");
        }
    });
    assert_eq!(seen.lines().count(), 101);
}

#[test]
fn a_file_that_is_deleted_renamed_or_replaced_is_gone() {
    let delete = |file: &Path| fs::remove_file(file).unwrap();
    let rename = |file: &Path| fs::rename(file, file.with_extension("old")).unwrap();
    let replace = |file: &Path| {
        let new = file.with_extension("new");
        fs::write(&new, "another").unwrap();
        fs::rename(new, file).unwrap();
    };
    for lose in [&delete as &dyn Fn(&Path), &rename, &replace] {
        let (_folder, file) = a_file();
        let watch = Watch::open(&file).unwrap();
        lose(&file);
        assert_eq!(watch.wait(LONG).unwrap(), Woken::Gone);
        assert_eq!(watch.wait(LONG).unwrap(), Woken::Gone);
    }
}

#[test]
fn another_thread_wakes_the_waiter() {
    let (_folder, file) = a_file();
    let watch = Watch::open(&file).unwrap();
    let begun = Instant::now();
    std::thread::scope(|threads| {
        threads.spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            watch.wake();
        });
        assert_eq!(watch.wait(LONG).unwrap(), Woken::Asked);
    });
    assert!(begun.elapsed() < LONG / 2);
    watch.wake();
    assert_eq!(watch.wait(LONG).unwrap(), Woken::Asked);
    assert_eq!(watch.wait(SHORT).unwrap(), Woken::Timeout);
}

#[test]
fn the_time_runs_out() {
    let (_folder, file) = a_file();
    let watch = Watch::open(&file).unwrap();
    for time in [100_000, 500, 1].map(Duration::from_micros) {
        let begun = Instant::now();
        assert_eq!(watch.wait(time).unwrap(), Woken::Timeout);
        assert!(begun.elapsed() >= time, "{time:?}");
    }
    assert_eq!(watch.wait(Duration::ZERO).unwrap(), Woken::Timeout);
    watch.wake();
    assert_eq!(watch.wait(Duration::MAX).unwrap(), Woken::Asked);
}

#[test]
fn threads_that_wait_at_the_same_time_take_turns() {
    let (_folder, file) = a_file();
    let watch = Watch::open(&file).unwrap();
    let ended = AtomicUsize::new(0);
    std::thread::scope(|threads| {
        for _ in 0..4 {
            threads.spawn(|| {
                assert_eq!(watch.wait(6 * LONG).unwrap(), Woken::Asked);
                ended.fetch_add(1, Ordering::SeqCst);
            });
        }
        let begun = Instant::now();
        while ended.load(Ordering::SeqCst) < 4 && begun.elapsed() < LONG {
            watch.wake();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ended.load(Ordering::SeqCst), 4);
    });
}

#[test]
fn only_a_regular_file_is_accepted() {
    use recode_core::Coded as _;

    let (folder, file) = a_file();
    let link = folder.path().join("link");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    let missing = folder.path().join("missing");
    for (path, wrong) in [
        (folder.path(), (-1, 0)),
        (&link, (-1, 0)),
        (&missing, (-3, libc::ENOENT)),
    ] {
        let error = Watch::open(path).unwrap_err();
        assert_eq!(error.code(), "native_error");
        assert!(
            matches!(error, NativeError::Native { status, os_error, .. } if (status, os_error) == wrong),
            "{}: {error:?}",
            path.display()
        );
    }
    let nul = PathBuf::from(OsString::from_vec(b"bad\0path".to_vec()));
    let error = Watch::open(&nul).unwrap_err();
    assert_eq!(error.code(), "native_invalid_argument");
}

#[test]
fn nothing_is_left_open() {
    let open_now = || fs::read_dir("/dev/fd").unwrap().count();
    let (_folder, file) = a_file();
    let before = open_now();
    for _ in 0..1000 {
        drop(Watch::open(&file).unwrap());
    }
    // The other tests of this program open a few files meanwhile. A thousand watches would be two thousand.
    let after = open_now();
    assert!(after < before + 100, "{before} and then {after}");
}
