//! Copying a folder, in every way that there is. Where a system has fewer of them, some do the same.

use super::*;
use recode_core::Coded as _;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

const WAYS: [Way; 3] = [Way::Whole, Way::Files, Way::Bytes];
const PLENTY: CloneLimits = CloneLimits {
    entries: 1_000,
    copied_bytes: 100_000_000,
};

/// A temporary folder that goes away whatever is in it.
struct Temp(tempfile::TempDir);

impl Temp {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// What is directly in it, which shows what a failure left behind.
    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(self.0.path()).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if cfg!(target_os = "macos") {
            run("chmod", &["-RN"], self.0.path());
            run("chflags", &["-R", "nouchg"], self.0.path());
        }
        run("chmod", &["-R", "u+rwx"], self.0.path());
    }
}

fn run(program: &str, args: &[&str], path: &Path) -> bool {
    let mut command = Command::new(program);
    command.args(args).arg(path).stderr(Stdio::null());
    command.status().unwrap().success()
}

fn allow(path: &Path, bits: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
}

/// Makes a file, and the folders it is in.
fn put(path: &Path, content: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Sets when something was changed last. For a link that is the time of the link.
fn set_time(path: &Path, seconds: i64, nanos: i64) {
    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    let time = libc::timespec {
        tv_sec: seconds,
        tv_nsec: nanos,
    };
    let times = [time, time];
    // SAFETY: the path is a terminated string, and the call reads two times.
    let status = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            path.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    assert_eq!(status, 0, "{}", io::Error::last_os_error());
}

/// What can be seen of a file, a folder or a link.
#[derive(Debug, PartialEq, Eq)]
struct Look {
    kind: fs::FileType,
    bits: u32,
    time: (i64, i64),
    /// Of a file. For a link this is where it leads to.
    content: Vec<u8>,
}

/// Everything in a folder by its path, with the folder itself at the empty path.
fn look(top: &Path) -> BTreeMap<PathBuf, Look> {
    let mut seen = BTreeMap::new();
    let mut paths = vec![PathBuf::new()];
    while let Some(path) = paths.pop() {
        let place = top.join(&path);
        let meta = place.symlink_metadata().unwrap();
        let content = if meta.is_dir() {
            let inside = fs::read_dir(&place).unwrap();
            paths.extend(inside.map(|entry| path.join(entry.unwrap().file_name())));
            Vec::new()
        } else if meta.is_symlink() {
            let target = fs::read_link(&place).unwrap();
            target.as_os_str().as_bytes().to_vec()
        } else if meta.is_file() {
            fs::read(&place).unwrap()
        } else {
            Vec::new() // reading a pipe would wait for somebody to write
        };
        let look = Look {
            kind: meta.file_type(),
            bits: meta.mode() & 0o7777,
            time: (meta.mtime(), meta.mtime_nsec()),
            content,
        };
        seen.insert(path, look);
    }
    seen
}

/// A folder with something of everything in it, each with a time of its own.
fn project(temp: &Temp) -> PathBuf {
    let project = temp.at("project");
    let long: Vec<u8> = (0..700_000_u32).map(|n| (n * 31 % 251) as u8).collect();
    for (name, bits, content) in [
        ("README.md", 0o644, &b"hello\n"[..]),
        ("run.sh", 0o755, b"#!/bin/sh\n"),
        ("private", 0o600, b"only mine"),
        ("fixed", 0o444, b"not to be changed"),
        ("empty", 0o664, b""),
        ("long", 0o640, &long),
        ("src/a name with spaces/漢字 ünï", 0o644, b"text"),
        (
            "kept/inner/file",
            0o444,
            b"in a folder that nobody may write to",
        ),
    ] {
        put(&project.join(name), content);
        allow(&project.join(name), bits);
    }
    put(&temp.at("outside/file"), "outside");
    symlink("README.md", project.join("to a file")).unwrap();
    symlink("src", project.join("to a folder")).unwrap();
    symlink("nowhere", project.join("broken")).unwrap();
    symlink(temp.at("outside"), project.join("out")).unwrap();
    fs::create_dir(project.join("hollow")).unwrap();
    fs::create_dir(project.join("shared")).unwrap();
    for (name, bits) in [
        ("shared", 0o1777),
        ("src", 0o700),
        ("kept/inner", 0o555),
        ("kept", 0o555),
    ] {
        allow(&project.join(name), bits);
    }
    for (number, name) in (1..).zip(look(&project).keys()) {
        set_time(
            &project.join(name),
            1_000_000_000 + number,
            123_456_789 + number,
        );
    }
    project
}

fn size_of_files(looks: &BTreeMap<PathBuf, Look>) -> u64 {
    let files = looks.values().filter(|look| look.kind.is_file());
    files.map(|look| look.content.len() as u64).sum()
}

#[test]
fn a_copy_looks_like_the_original() {
    for way in WAYS {
        let temp = Temp::new();
        let (src, dst) = (project(&temp), temp.at("copy"));
        let before = look(&src);
        let cloned = clone_by(way, &src, &dst, PLENTY).unwrap();
        assert_eq!(look(&dst), before, "{way:?}");
        assert_eq!(look(&src), before, "{way:?} changed the original");
        assert_eq!(cloned.entries, before.len() as u64 - 1, "{way:?}");
        assert_eq!(cloned.left_out, 0, "{way:?}");
        let all = size_of_files(&before);
        match way {
            Way::Bytes => assert_eq!(cloned.copied_bytes, all),
            _ if cfg!(target_os = "macos") => assert_eq!(cloned.copied_bytes, 0, "{way:?}"),
            // The file system may be one that shares nothing.
            _ => assert!([0, all].contains(&cloned.copied_bytes), "{cloned:?}"),
        }
    }
}

#[test]
fn an_empty_folder_is_copied() {
    for way in WAYS {
        let temp = Temp::new();
        let (src, dst) = (temp.at("empty"), temp.at("copy"));
        fs::create_dir(&src).unwrap();
        allow(&src, 0o750);
        set_time(&src, 1_000_000_000, 5);
        let limits = CloneLimits {
            entries: 0,
            copied_bytes: 0,
        };
        assert_eq!(clone_by(way, &src, &dst, limits).unwrap().entries, 0);
        assert_eq!(look(&dst), look(&src), "{way:?}");
    }
}

#[test]
fn a_change_in_one_is_not_seen_in_the_other() {
    let change = |folder: &Path| {
        let mut long = OpenOptions::new()
            .write(true)
            .open(folder.join("long"))
            .unwrap();
        long.seek(SeekFrom::Start(300_000)).unwrap();
        long.write_all(b"written over").unwrap();
        fs::write(folder.join("README.md"), "something else").unwrap();
        fs::remove_file(folder.join("run.sh")).unwrap();
        put(&folder.join("src/new"), "new");
        allow(&folder.join("private"), 0o644);
    };
    for way in WAYS {
        for from_the_copy in [true, false] {
            let temp = Temp::new();
            let (src, dst) = (project(&temp), temp.at("copy"));
            let before = look(&src);
            clone_by(way, &src, &dst, PLENTY).unwrap();
            let (changed, other) = if from_the_copy {
                (&dst, &src)
            } else {
                (&src, &dst)
            };
            change(changed);
            assert_eq!(look(other), before, "{way:?}");
            assert_ne!(look(changed), before);
        }
    }
}

#[test]
fn what_is_there_already_stays_as_it_is() {
    for way in WAYS {
        let temp = Temp::new();
        let src = project(&temp);
        put(&temp.at("file"), "a file");
        put(&temp.at("folder/file"), "in a folder");
        fs::create_dir(temp.at("hollow")).unwrap();
        symlink("folder", temp.at("link")).unwrap();
        symlink("nowhere", temp.at("broken")).unwrap();
        let before = look(temp.0.path());
        for name in ["file", "folder", "hollow", "link", "broken", "hollow/"] {
            let error = clone_by(way, &src, &temp.at(name), PLENTY).unwrap_err();
            assert!(matches!(error, CloneError::Exists(_)), "{way:?}: {error}");
            assert_eq!(error.code(), "clone_exists");
            assert_eq!(look(temp.0.path()), before, "{way:?}, {name}");
        }
    }
}

#[test]
fn only_a_folder_itself_is_copied_and_only_into_a_folder() {
    let temp = Temp::new();
    let src = project(&temp);
    symlink("project", temp.at("link")).unwrap();
    let before = temp.names();
    let slash = temp.at("link/");
    assert!(slash.as_os_str().as_bytes().ends_with(b"/"));
    for (src, dst) in [
        (&temp.at("link"), temp.at("copy")),
        (&slash, temp.at("copy")),
        (&src.join("README.md"), temp.at("copy")),
        (&temp.at("missing"), temp.at("copy")),
        (&src, temp.at("missing/copy")),
        (&src, temp.at("project/README.md/copy")),
        (&src, temp.at("copy/..")),
        (&src, temp.at("nul\0")),
        (&src, PathBuf::from("/")),
    ] {
        let error = clone_tree(src, &dst, PLENTY).unwrap_err();
        assert!(matches!(error, CloneError::Failed { .. }), "{error}");
        assert_eq!(error.code(), "clone_failed");
        assert_eq!(temp.names(), before, "{}", dst.display());
    }
    // What has a slash at its end and is no link is just a folder.
    let slash = temp.at("project/");
    assert!(clone_tree(&slash, &temp.at("copy/"), PLENTY).is_ok());
    assert_eq!(look(&temp.at("copy")), look(&src));
}

#[test]
fn a_copy_cannot_be_in_the_original() {
    for way in WAYS {
        let temp = Temp::new();
        let src = project(&temp);
        symlink("project/src", temp.at("link")).unwrap();
        let before = look(temp.0.path());
        for place in ["project/copy", "project/src/copy", "link/copy"] {
            let error = clone_by(way, &src, &temp.at(place), PLENTY).unwrap_err();
            assert!(error.to_string().contains("cannot be in"), "{error}");
            assert_eq!(look(temp.0.path()), before, "{way:?}, {place}");
        }
    }
}

#[test]
fn too_many_entries_are_not_copied() {
    for way in WAYS {
        let temp = Temp::new();
        let (src, dst) = (project(&temp), temp.at("copy"));
        let entries = look(&src).len() as u64 - 1;
        let limits = |entries| CloneLimits { entries, ..PLENTY };
        for limit in [0, 1, entries - 1] {
            let error = clone_by(way, &src, &dst, limits(limit)).unwrap_err();
            assert!(
                matches!(&error, CloneError::TooManyEntries { folder, limit: said }
                    if *folder == src && *said == limit),
                "{way:?}: {error}"
            );
            assert_eq!(error.code(), "clone_too_many_entries");
            assert_eq!(temp.names(), ["outside", "project"], "{way:?}");
        }
        assert!(clone_by(way, &src, &dst, limits(entries)).is_ok());
    }
}

#[test]
fn too_many_bytes_are_not_copied() {
    let temp = Temp::new();
    let (src, dst) = (project(&temp), temp.at("copy"));
    let all = size_of_files(&look(&src));
    let limits = |copied_bytes| CloneLimits {
        copied_bytes,
        ..PLENTY
    };
    for limit in [0, 1_000, all - 1] {
        let error = clone_by(Way::Bytes, &src, &dst, limits(limit)).unwrap_err();
        assert!(
            matches!(&error, CloneError::TooManyBytes { folder, limit: said }
                if *folder == src && *said == limit),
            "{error}"
        );
        assert_eq!(error.code(), "clone_too_many_bytes");
        assert_eq!(temp.names(), ["outside", "project"]);
    }
    let cloned = clone_by(Way::Bytes, &src, &dst, limits(all)).unwrap();
    assert_eq!(cloned.copied_bytes, all);
    // Shared data does not count.
    if cfg!(target_os = "macos") {
        assert!(clone_tree(&src, &temp.at("shared"), limits(0)).is_ok());
    }
}

/// Makes the file of a socket. On Linux that also works for a build that is boxed in and may not have a socket.
fn put_socket(path: &Path) {
    #[cfg(target_os = "linux")]
    {
        let path = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: the path is a terminated string.
        let status = unsafe { libc::mknod(path.as_ptr(), libc::S_IFSOCK | 0o600, 0) };
        assert_eq!(status, 0, "{}", io::Error::last_os_error());
    }
    #[cfg(not(target_os = "linux"))]
    std::os::unix::net::UnixListener::bind(path).unwrap();
}

#[test]
fn sockets_and_pipes_are_left_out() {
    for way in WAYS {
        let temp = Temp::new();
        let (src, dst) = (project(&temp), temp.at("copy"));
        let without = look(&src);
        for folder in ["", "kept"] {
            let folder = src.join(folder);
            let (bits, time) = (
                folder.metadata().unwrap().mode(),
                &without[Path::new("")].time,
            );
            allow(&folder, 0o755);
            put_socket(&folder.join("s"));
            assert!(run("mkfifo", &[], &folder.join("p")));
            allow(&folder, bits);
            set_time(&folder, time.0, time.1);
        }
        set_time(&src.join("kept"), 1_234_567_890, 987_654_321);
        let cloned = clone_by(way, &src, &dst, PLENTY).unwrap();
        assert_eq!(cloned.left_out, 4, "{way:?}");
        assert_eq!(cloned.entries, without.len() as u64 - 1, "{way:?}");
        let copy = look(&dst);
        assert!(copy.keys().eq(without.keys()), "{way:?}: {:?}", copy.keys());
        for name in ["", "kept"] {
            let (is, was) = (dst.join(name), src.join(name));
            let (is, was) = (is.metadata().unwrap(), was.metadata().unwrap());
            assert_eq!(is.mode(), was.mode(), "{way:?}, {name}");
            assert_eq!(
                is.modified().unwrap(),
                was.modified().unwrap(),
                "{way:?}, {name}"
            );
        }
    }
}

#[test]
fn nobody_becomes_another_user_through_a_copy() {
    for way in WAYS {
        let temp = Temp::new();
        let (src, dst) = (temp.at("project"), temp.at("copy"));
        put(&src.join("tool"), "a program");
        allow(&src.join("tool"), 0o6755);
        clone_by(way, &src, &dst, PLENTY).unwrap();
        let bits = dst.join("tool").metadata().unwrap().mode() & 0o7777;
        assert_eq!(bits, 0o755, "{way:?}");
    }
}

#[test]
fn a_deep_folder_and_long_names_are_copied() {
    // A name may have 255 characters on macOS, and 255 bytes elsewhere.
    let long = if cfg!(target_os = "macos") {
        "漢".repeat(255)
    } else {
        "x".repeat(255)
    };
    for way in WAYS {
        let temp = Temp::new();
        let (src, dst) = (temp.at("project"), temp.at("copy"));
        let mut deep = src.clone();
        for level in 0..40 {
            deep.push(format!("level{level}"));
        }
        put(&deep.join("file"), "at the bottom");
        put(&src.join(&long), "long");
        symlink(&long, src.join("link")).unwrap();
        allow(&deep, 0o500);
        clone_by(way, &src, &dst, PLENTY).unwrap();
        assert_eq!(look(&dst), look(&src), "{way:?}");
    }
}

/// macOS takes no such names on its own file systems.
#[cfg(target_os = "linux")]
#[test]
fn names_that_are_not_text_are_copied() {
    for way in WAYS {
        let temp = Temp::new();
        let (src, dst) = (temp.at("project"), temp.at("copy"));
        let name = OsStr::from_bytes(b"\xff\xfe\n\x01");
        put(&src.join(name).join(name), "a file");
        symlink(name, src.join(OsStr::from_bytes(b"\x80"))).unwrap();
        clone_by(way, &src, &dst, PLENTY).unwrap();
        assert_eq!(look(&dst), look(&src));
        assert_eq!(fs::read(dst.join(name).join(name)).unwrap(), b"a file");
    }
}

/// Makes a file that cannot be read, last in its folder. `false` for the superuser, who can read everything.
fn put_unreadable(path: &Path) -> bool {
    put(path, "secret");
    allow(path, 0o000);
    File::open(path).is_err()
}

#[test]
fn nothing_is_left_when_it_fails() {
    for way in WAYS {
        let temp = Temp::new();
        let (src, dst) = (project(&temp), temp.at("copy"));
        let secret = src.join("src/deep/secret");
        if !put_unreadable(&secret) {
            return;
        }
        let outside = look(&temp.at("outside"));
        let error = clone_by(way, &src, &dst, PLENTY).unwrap_err();
        let CloneError::Failed { path, source } = &error else {
            panic!("{way:?}: {error}");
        };
        assert_eq!(
            (path, source.kind()),
            (&secret, io::ErrorKind::PermissionDenied)
        );
        assert_eq!(temp.names(), ["outside", "project"], "{way:?}");
        assert_eq!(look(&temp.at("outside")), outside);
    }
}

#[test]
fn the_folder_that_a_copy_cannot_go_into_is_named() {
    for way in WAYS {
        let temp = Temp::new();
        let src = project(&temp);
        fs::create_dir(temp.at("full")).unwrap();
        allow(&temp.at("full"), 0o555);
        let dst = temp.at("full/copy");
        if let Err(error) = clone_by(way, &src, &dst, PLENTY) {
            assert!(
                error.to_string().starts_with(dst.to_str().unwrap()),
                "{error}"
            );
            assert_eq!(fs::read_dir(temp.at("full")).unwrap().count(), 0);
        }
    }
}

/// Runs `change` again and again until `work` is done.
fn while_changing(change: impl Fn() + Sync, work: impl FnOnce()) {
    struct Stop<'a>(&'a AtomicBool);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let is_done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let _stop = Stop(&is_done);
        scope.spawn(|| {
            while !is_done.load(Ordering::Relaxed) {
                change();
            }
        });
        work();
    });
}

#[test]
fn what_comes_and_goes_meanwhile_does_not_stop_a_copy() {
    for way in WAYS {
        let temp = Temp::new();
        let (src, dst) = (project(&temp), temp.at("copy"));
        let before = look(&src);
        let (file, folder) = (src.join("src/file"), src.join("src/folder"));
        let (new_file, aside) = (temp.at("new"), temp.at("aside"));
        let change = || {
            put(&new_file, "text");
            fs::rename(&new_file, &file).unwrap();
            put(&folder.join("inner/file"), "text");
            fs::rename(&folder, &aside).unwrap();
            fs::rename(&aside, &folder).unwrap();
            fs::remove_dir_all(&folder).unwrap();
            fs::remove_file(&file).unwrap();
        };
        while_changing(change, || {
            for _ in 0..50 {
                let cloned = clone_by(way, &src, &dst, PLENTY);
                assert!(cloned.is_ok(), "{way:?}: {}", cloned.unwrap_err());
                let copy = look(&dst);
                // The folder in which that happens has a new time.
                for (path, was) in before.iter().filter(|(path, _)| *path != Path::new("src")) {
                    assert_eq!(copy.get(path), Some(was), "{way:?}: {}", path.display());
                }
                assert!(run("chmod", &["-R", "u+rwx"], &dst));
                fs::remove_dir_all(&dst).unwrap();
            }
        });
    }
}

#[test]
fn a_file_that_grows_meanwhile_does_not_break_the_limit() {
    let temp = Temp::new();
    let (src, dst) = (temp.at("project"), temp.at("copy"));
    put(&src.join("log"), "");
    let limits = CloneLimits {
        copied_bytes: 1_000_000,
        ..PLENTY
    };
    let change = || {
        let mut log = File::create(src.join("log")).unwrap();
        for _ in 0..40 {
            log.write_all(&[7; 100_000]).unwrap();
        }
    };
    while_changing(change, || {
        for _ in 0..50 {
            match clone_by(Way::Bytes, &src, &dst, limits) {
                Ok(cloned) => {
                    assert!(cloned.copied_bytes <= limits.copied_bytes, "{cloned:?}");
                    fs::remove_dir_all(&dst).unwrap();
                }
                Err(error) => assert_eq!(error.code(), "clone_too_many_bytes", "{error}"),
            }
        }
    });
}

#[test]
fn a_link_that_takes_the_place_of_a_folder_is_not_followed() {
    for way in WAYS {
        let temp = Temp::new();
        let (src, dst) = (project(&temp), temp.at("copy"));
        let (folder, aside, outside) = (src.join("src"), temp.at("aside"), temp.at("outside"));
        let change = || {
            fs::rename(&folder, &aside).unwrap();
            symlink(&outside, &folder).unwrap();
            fs::remove_file(&folder).unwrap();
            fs::rename(&aside, &folder).unwrap();
        };
        while_changing(change, || {
            for _ in 0..50 {
                if clone_by(way, &src, &dst, PLENTY).is_err() {
                    assert!(dst.symlink_metadata().is_err(), "{way:?}");
                    continue;
                }
                let copy = look(&dst);
                assert!(!copy.contains_key(Path::new("src/file")), "{way:?}");
                assert!(run("chmod", &["-R", "u+rwx"], &dst));
                fs::remove_dir_all(&dst).unwrap();
            }
        });
        assert_eq!(fs::read(outside.join("file")).unwrap(), b"outside");
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::os::macos::fs::MetadataExt as _;

    fn lock(path: &Path) {
        assert!(run("chflags", &["uchg"], path));
    }

    #[test]
    fn a_locked_folder_is_copied_with_its_time_and_without_the_lock() {
        for way in WAYS {
            let temp = Temp::new();
            let (src, dst) = (project(&temp), temp.at("copy"));
            assert!(run("chflags", &["hidden"], &src.join("src")));
            lock(&src.join("src"));
            lock(&src);
            let before = look(&src);
            clone_by(way, &src, &dst, PLENTY).unwrap();
            assert_eq!(look(&dst), before, "{way:?}");
            put(&dst.join("src/new"), "not locked");
            if way == Way::Whole {
                let flags = dst.join("src").metadata().unwrap().st_flags();
                assert_eq!(flags & libc::UF_HIDDEN, libc::UF_HIDDEN);
            }
        }
    }

    #[test]
    fn a_locked_file_does_not_stay_when_it_fails() {
        for way in WAYS {
            let temp = Temp::new();
            let (src, dst) = (project(&temp), temp.at("copy"));
            lock(&src.join("README.md"));
            assert!(put_unreadable(&src.join("src/deep/secret")));
            let error = clone_by(way, &src, &dst, PLENTY).unwrap_err();
            assert_eq!(error.code(), "clone_failed", "{way:?}: {error}");
            assert_eq!(temp.names(), ["outside", "project"], "{way:?}");
        }
    }

    #[test]
    fn it_says_when_some_of_the_copy_is_left() {
        for way in WAYS {
            let temp = Temp::new();
            let src = project(&temp);
            assert!(put_unreadable(&src.join("src/deep/secret")));
            // Nobody may delete what is made in here.
            let trap = temp.at("trap");
            fs::create_dir(&trap).unwrap();
            let rule = "everyone deny delete,file_inherit,directory_inherit";
            assert!(run("chmod", &["+a", rule], &trap));
            let error = clone_by(way, &src, &trap.join("copy"), PLENTY).unwrap_err();
            assert_eq!(error.code(), "clone_left_behind", "{way:?}: {error}");
            let text = error.to_string();
            assert!(
                text.contains("src/deep/secret: Permission denied"),
                "{text}"
            );
            assert!(text.contains("trap/copy"), "{text}");
        }
    }
}
