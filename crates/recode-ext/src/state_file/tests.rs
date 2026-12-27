use super::*;
use std::collections::BTreeMap;
use std::sync::Barrier;

type Notes = BTreeMap<String, String>;

fn note(held: &mut Notes, name: &str) -> Result<(), StateFileError> {
    held.insert(name.into(), "kept".into());
    Ok(())
}

#[test]
fn a_missing_file_is_empty_and_a_change_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let file = StateFile::private(dir.path().join("deep/notes.json"));
    assert_eq!(file.read::<Notes>().unwrap(), Notes::new());
    file.update(|held: &mut Notes| note(held, "one")).unwrap();
    file.update(|held: &mut Notes| note(held, "two")).unwrap();
    assert_eq!(file.read::<Notes>().unwrap().len(), 2);
}

#[test]
fn a_damaged_file_is_never_written_over_and_its_contents_are_not_quoted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.json");
    // A string where a map belongs: the parser's own message would quote it.
    for damaged in [&b"\"sk-very-secret\""[..], b"{\"one\": \"ke", b"\xff\xfe"] {
        fs::write(&path, damaged).unwrap();
        let file = StateFile::private(&path);
        let read = file.read::<Notes>().unwrap_err();
        let update = file
            .update(|held: &mut Notes| note(held, "two"))
            .unwrap_err();
        for error in [read, update] {
            assert_eq!(error.code(), "state_file_damaged");
            assert!(!error.to_string().contains("sk-very"), "{error}");
            assert!(error.to_string().contains(path.to_str().unwrap()));
        }
        assert_eq!(fs::read(&path).unwrap(), damaged);
    }
}

#[test]
fn a_file_of_0_bytes_is_empty_and_can_be_changed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.json");
    fs::write(&path, "").unwrap();
    let file = StateFile::private(&path);
    assert_eq!(file.read::<Notes>().unwrap(), Notes::new());
    file.update(|held: &mut Notes| note(held, "one")).unwrap();
    assert_eq!(file.read::<Notes>().unwrap().len(), 1);
}

#[test]
fn a_damaged_file_is_set_aside_under_a_dated_name_and_never_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.json");
    let file = StateFile::private(&path);
    // Nothing is wrong with a file that is not there or can be read.
    assert_eq!(file.set_aside::<Notes>().unwrap(), None);
    file.update(|held: &mut Notes| note(held, "one")).unwrap();
    assert_eq!(file.set_aside::<Notes>().unwrap(), None);
    assert_eq!(file.read::<Notes>().unwrap().len(), 1);

    let mut aside = Vec::new();
    for damaged in ["{\"one\": \"ke", "[1"] {
        fs::write(&path, damaged).unwrap();
        let moved = file.set_aside::<Notes>().unwrap().unwrap();
        assert_eq!(moved.parent(), path.parent());
        let name = moved.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("notes.json.damaged-20"), "{name}");
        aside.push((moved, damaged));
        assert_eq!(file.read::<Notes>().unwrap(), Notes::new());
        file.update(|held: &mut Notes| note(held, "new")).unwrap();
    }
    for (moved, damaged) in aside {
        assert_eq!(fs::read_to_string(moved).unwrap(), damaged);
    }
}

#[test]
fn only_a_damaged_file_is_offered_and_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.json");
    let store = Store::of::<Notes>("the notes", StateFile::private(&path));
    assert_eq!((store.what(), store.path()), ("the notes", &*path));
    assert!(store.damage().is_none());

    fs::write(&path, "[").unwrap();
    assert_eq!(store.damage().unwrap().code(), "state_file_damaged");
    assert!(store.set_aside().unwrap().is_some());
    assert!(store.damage().is_none());

    fs::create_dir(&path).unwrap();
    assert!(store.damage().is_none());
    let error = store.set_aside().unwrap_err();
    assert_eq!(error.code(), "state_file_unreadable");
    assert!(path.is_dir());
}

#[test]
fn the_date_of_a_file_that_is_set_aside_is_right() {
    let at = |seconds| dated(std::time::UNIX_EPOCH + Duration::from_secs(seconds));
    assert_eq!(at(0), "1970-01-01-000000");
    assert_eq!(at(951_782_399), "2000-02-28-235959");
    assert_eq!(at(951_782_400), "2000-02-29-000000");
    assert_eq!(at(1_798_243_200), "2026-12-26-000000");
}

#[test]
fn a_file_that_cannot_be_read_is_an_error_and_not_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.json");
    fs::create_dir(&path).unwrap();
    let error = StateFile::private(&path).read::<Notes>().unwrap_err();
    assert_eq!(error.code(), "state_file_unreadable");
}

#[test]
fn a_change_that_is_refused_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = StateFile::private(dir.path().join("notes.json"));
    file.update(|held: &mut Notes| note(held, "one")).unwrap();
    let refused: Result<(), StateFileError> = file.update(|held: &mut Notes| {
        held.clear();
        Err(StateFileError::Busy { file: "x".into() })
    });
    assert!(refused.unwrap_err().retryable());
    assert_eq!(file.read::<Notes>().unwrap().len(), 1);
}

#[test]
fn changes_made_at_once_are_all_kept() {
    const WRITERS: usize = 16;
    const EACH: usize = 10;
    let (_dir, project, data) = project();
    for file in [
        StateFile::private(data.join("notes.json")),
        StateFile::in_project(&project, "notes.json", Some(data)),
    ] {
        let start = Barrier::new(WRITERS);
        std::thread::scope(|scope| {
            for writer in 0..WRITERS {
                let (file, start) = (&file, &start);
                scope.spawn(move || {
                    start.wait();
                    for change in 0..EACH {
                        let name = format!("{writer}-{change}");
                        file.update(|held: &mut Notes| note(held, &name)).unwrap();
                    }
                });
            }
        });
        assert_eq!(file.read::<Notes>().unwrap().len(), WRITERS * EACH);
    }
}

#[cfg(unix)]
#[test]
fn a_private_file_is_the_owners_alone_and_no_temporary_file_is_left() {
    let dir = tempfile::tempdir().unwrap();

    let path = dir.path().join("own/notes.json");
    fs::create_dir(path.parent().unwrap()).unwrap();
    fs::write(&path, "{}").unwrap();
    set_mode(&path, 0o644).unwrap();
    let file = StateFile::private(&path);
    file.update(|held: &mut Notes| note(held, "one")).unwrap();
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    let left = names(path.parent().unwrap());
    assert_eq!(left, [".notes.json.lock", "notes.json"]);
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn names(folder: &Path) -> Vec<String> {
    let names = fs::read_dir(folder).unwrap();
    let names = names.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<String> = names.collect();
    names.sort();
    names
}

/// A project folder, and Recodeing's data folder beside it.
fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let (project, data) = (dir.path().join("project"), dir.path().join("data"));
    fs::create_dir(&project).unwrap();
    (dir, project, data)
}

#[cfg(unix)]
#[test]
fn a_file_of_the_persons_keeps_who_may_read_and_write_it() {
    let (_dir, project, data) = project();
    let path = project.join("notes.json");
    set_mode(&project, 0o755).unwrap();
    let of_project = StateFile::in_project(&project, "notes.json", Some(data));
    for (file, left) in [
        (of_project, &["notes.json"][..]),
        (
            StateFile::shared(&path),
            &[".notes.json.lock", "notes.json"],
        ),
    ] {
        for access in [0o600, 0o664, 0o640, 0o644] {
            fs::write(&path, "{}").unwrap();
            set_mode(&path, access).unwrap();
            file.update(|held: &mut Notes| note(held, "one")).unwrap();
            assert_eq!(mode(&path), access, "{:o} for {access:o}", mode(&path));
            assert_eq!(file.read::<Notes>().unwrap().len(), 1);
        }
        assert_eq!(mode(&project), 0o755);
        assert_eq!(names(&project), left);
    }
}

#[cfg(unix)]
#[test]
fn a_project_file_that_is_read_only_stays_as_it_is() {
    let (_dir, project, data) = project();
    let path = project.join("notes.json");
    fs::write(&path, "{}").unwrap();
    set_mode(&path, 0o444).unwrap();
    let file = StateFile::in_project(&project, "notes.json", Some(data));
    let error = file
        .update(|held: &mut Notes| note(held, "one"))
        .unwrap_err();
    assert_eq!(error.code(), "state_file_not_saved");
    assert_eq!(fs::read(&path).unwrap(), b"{}");
}

/// Makes the file in a process of its own, because a process has only one umask.
#[cfg(unix)]
#[test]
fn a_new_project_file_follows_the_umask() {
    const FOLDER: &str = "RECODE_TEST_UMASK_FOLDER";
    let file = |folder: &Path| {
        let data = folder.join("data");
        StateFile::in_project(folder, "deep/notes.json", Some(data))
    };
    if let Some(folder) = std::env::var_os(FOLDER) {
        let file = file(Path::new(&folder));
        file.update(|held: &mut Notes| note(held, "one")).unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for (umask, access) in [("077", 0o600), ("002", 0o664)] {
        let folder = dir.path().join(umask);
        fs::create_dir(&folder).unwrap();
        let test = "state_file::tests::a_new_project_file_follows_the_umask";
        let run = std::process::Command::new("sh")
            .args(["-c", "umask \"$0\" && exec \"$@\"", umask])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env(FOLDER, &folder)
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        assert_eq!(
            mode(&folder.join("deep/notes.json")),
            access,
            "umask {umask}"
        );
        assert_eq!(file(&folder).read::<Notes>().unwrap().len(), 1);
    }
}

/// A project that somebody else made can hold anything, also links.
#[cfg(unix)]
#[test]
fn a_change_to_a_project_file_makes_nothing_outside_the_project_or_beside_it() {
    let (dir, project, data) = project();
    let planted = dir.path().join("planted");
    for name in [".notes.json.lock", ".notes.json.tmp"] {
        std::os::unix::fs::symlink(&planted, project.join(name)).unwrap();
    }
    let before = names(&project);
    let file = StateFile::in_project(&project, "notes.json", Some(data.clone()));
    file.update(|held: &mut Notes| note(held, "one")).unwrap();
    assert!(!planted.exists(), "a file was made where a link points");
    assert_eq!(
        names(&project),
        [&before[..], &["notes.json".into()]].concat()
    );
    assert_eq!(names(&data), ["locks"]);
    assert_eq!(mode(&data.join("locks")), 0o700);
}

#[test]
fn a_project_file_is_read_but_not_changed_without_a_data_folder() {
    let (_dir, project, _) = project();
    let path = project.join("notes.json");
    fs::write(&path, r#"{"one":"kept"}"#).unwrap();
    let file = StateFile::in_project(&project, "notes.json", None);
    assert_eq!(file.read::<Notes>().unwrap().len(), 1);
    let error = file
        .update(|held: &mut Notes| note(held, "two"))
        .unwrap_err();
    assert_eq!(error.code(), "state_file_not_saved");
    assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"one":"kept"}"#);
    assert_eq!(names(&project), ["notes.json"]);
}

/// Two names for one project are one file, so they need one lock.
#[cfg(unix)]
#[test]
fn a_project_that_is_reached_through_a_link_has_the_same_lock() {
    let (dir, project, data) = project();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&project, &link).unwrap();
    for folder in [&project, &link] {
        let file = StateFile::in_project(folder, "notes.json", Some(data.clone()));
        file.update(|held: &mut Notes| note(held, "one")).unwrap();
    }
    assert_eq!(names(&data.join("locks")).len(), 1);
}

/// Such a link would be read forever.
#[cfg(unix)]
#[test]
fn a_link_to_a_device_is_an_error() {
    let (_dir, project, _) = project();
    let path = project.join("notes.json");
    std::os::unix::fs::symlink("/dev/null", &path).unwrap();
    let error = StateFile::in_project(&project, "notes.json", None)
        .read::<Notes>()
        .unwrap_err();
    assert_eq!(error.code(), "state_file_unreadable");
}

#[cfg(unix)]
#[test]
fn a_save_never_writes_through_a_link() {
    let dir = tempfile::tempdir().unwrap();
    let (link, target) = (dir.path().join("notes.json"), dir.path().join("other.json"));
    fs::write(&target, "{}").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let file = StateFile::private(&link);
    file.update(|held: &mut Notes| note(held, "one")).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"{}");
    assert_eq!(file.read::<Notes>().unwrap().len(), 1);
}

#[cfg(unix)]
#[test]
fn a_damaged_file_that_a_project_only_links_to_is_not_set_aside() {
    use std::os::unix::fs::symlink;
    let (dir, project, data) = project();
    let other = dir.path().join("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("notes.json"), "settings of another program").unwrap();
    symlink("../other", project.join("far")).unwrap();
    let store = |name: &str| {
        let file = StateFile::in_project(&project, name, Some(data.clone()));
        Store::of::<Notes>("the notes", file)
    };
    let far = store("far/notes.json");
    assert!(far.damage().is_some(), "the person is told");
    let error = far.set_aside().unwrap_err();
    assert_eq!(error.code(), "state_file_elsewhere");
    let folder = fs::canonicalize(&other).unwrap();
    assert!(error.to_string().contains(folder.to_str().unwrap()));
    assert_eq!(names(&other), ["notes.json"]);

    // A link that stays in the project, and a project that is itself reached through one.
    fs::create_dir(project.join("near")).unwrap();
    symlink("near", project.join("link")).unwrap();
    let alias = dir.path().join("alias");
    symlink(&project, &alias).unwrap();
    let through_alias = StateFile::in_project(&alias, "near/notes.json", Some(data.clone()));
    let through_alias = Store::of::<Notes>("the notes", through_alias);
    for near in [store("link/notes.json"), through_alias] {
        fs::write(project.join("near/notes.json"), "[").unwrap();
        assert!(near.set_aside().unwrap().is_some());
        assert!(!project.join("near/notes.json").exists());
    }
}

/// Such as the `.recode` that several checkouts share.
#[cfg(unix)]
#[test]
fn a_file_that_a_project_links_to_is_read_and_changed_there() {
    let (dir, project, data) = project();
    let shared = dir.path().join("shared");
    fs::create_dir(&shared).unwrap();
    fs::write(shared.join("notes.json"), r#"{"one":"kept"}"#).unwrap();
    std::os::unix::fs::symlink(&shared, project.join("far")).unwrap();
    let file = StateFile::in_project(&project, "far/notes.json", Some(data));
    file.update(|held: &mut Notes| note(held, "two")).unwrap();
    assert_eq!(file.read::<Notes>().unwrap().len(), 2);
    assert_eq!(names(&shared), ["notes.json"]);
}
