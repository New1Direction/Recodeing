//! Undo and redo of turns that did something unusual to the files of a project.

use recode_core::Coded as _;
use recode_ext::turn_undo::{
    Since, TurnUndoGuard, TurnUndoOutcome, hold_files, redo_with_base, rewind_files,
    status_with_base, undo_with_base,
};
use std::fs;
use std::path::PathBuf;

struct Place {
    _top: tempfile::TempDir,
    project: PathBuf,
    undo: PathBuf,
}

#[cfg(unix)]
fn unlock_tree(root: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        if let Ok(meta) = fs::symlink_metadata(&dir)
            && meta.is_dir()
            && !meta.file_type().is_symlink()
        {
            let mode = meta.permissions().mode();
            if mode & 0o700 != 0o700 {
                let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(mode | 0o700));
            }
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    if entry
                        .file_type()
                        .is_ok_and(|ft| ft.is_dir() && !ft.is_symlink())
                    {
                        dirs.push(entry.path());
                    }
                }
            }
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        #[cfg(unix)]
        unlock_tree(self._top.path());
    }
}

impl Place {
    fn new(files: &[(&str, &str)]) -> Self {
        let top = tempfile::tempdir().unwrap();
        let (project, undo) = (top.path().join("project"), top.path().join("undo"));
        fs::create_dir(&project).unwrap();
        let place = Self {
            _top: top,
            project,
            undo,
        };
        for (name, text) in files {
            place.write(name, text);
        }
        place
    }

    fn write(&self, name: &str, text: &str) {
        let file = self.project.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn rename(&self, from: &str, to: &str) {
        fs::rename(self.project.join(from), self.project.join(to)).unwrap();
    }

    fn turn(&self, message: &str, work: impl FnOnce(&Self)) {
        let guard = TurnUndoGuard::capture(&self.project, &self.undo, message);
        let guard = guard.for_message(message);
        work(self);
        drop(guard);
    }

    fn undo(&self) -> Result<TurnUndoOutcome, String> {
        undo_with_base(&self.project, &self.undo, None)
    }

    fn redo(&self) -> Result<TurnUndoOutcome, String> {
        redo_with_base(&self.project, &self.undo)
    }

    /// Every file under the name it really has, with its text, in order.
    fn files(&self) -> Vec<(String, String)> {
        let mut found = Vec::new();
        let mut folders = vec![self.project.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let name = path.strip_prefix(&self.project).unwrap();
                let text = fs::read_to_string(&path).unwrap();
                found.push((name.to_str().unwrap().to_owned(), text));
            }
        }
        found.sort();
        found
    }
}

fn texts(files: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut files: Vec<_> = files
        .iter()
        .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
        .collect();
    files.sort();
    files
}

/// Most Macs do not tell `a` and `A` apart. There both names of the entry are one file.
#[test]
fn a_file_whose_name_only_changed_its_case_is_renamed_back() {
    // The last one is `é` as one character and as two.
    for (from, to) in [
        ("Readme.md", "README.md"),
        ("README.md", "Readme.md"),
        ("Docs/a/One.md", "docs/a/one.md"),
        ("caf\u{e9}.md", "cafe\u{301}.md"),
    ] {
        for edited in [false, true] {
            let place = Place::new(&[(from, "my only text"), ("other", "old")]);
            place.turn("one", |place| {
                let folder = |name: &str| name.split_once('/').map(|(folder, _)| folder.to_owned());
                if let (Some(from), Some(to)) = (folder(from), folder(to)) {
                    place.rename(&from, &to);
                }
                let half = to
                    .rsplit_once('/')
                    .map_or(String::new(), |(f, _)| format!("{f}/"));
                let old = from.rsplit_once('/').map_or(from, |(_, name)| name);
                place.rename(&format!("{half}{old}"), to);
                if edited {
                    place.write(to, "edited");
                }
                place.write("other", "new");
            });
            let after = if edited { "edited" } else { "my only text" };
            let after = texts(&[(to, after), ("other", "new")]);
            assert_eq!(place.files(), after);
            place.undo().unwrap();
            let before = texts(&[(from, "my only text"), ("other", "old")]);
            assert_eq!(place.files(), before, "{from} to {to}, edited: {edited}");
            place.redo().unwrap();
            assert_eq!(place.files(), after, "{from} to {to}, edited: {edited}");
        }
    }
}

#[test]
fn a_rewind_past_a_new_spelling_brings_the_old_name_and_text_back() {
    let place = Place::new(&[("Readme.md", "zero")]);
    place.turn("one", |place| place.write("Readme.md", "one"));
    place.turn("two", |place| place.rename("Readme.md", "README.md"));
    place.turn("three", |place| place.write("README.md", "three"));
    let messages = ["one", "two", "three"].map(str::to_owned);
    let since = Since {
        messages: &messages,
        from_ms: 1,
    };
    rewind_files(&place.project, &place.undo, since, "back").unwrap();
    assert_eq!(place.files(), texts(&[("Readme.md", "zero")]));
    place.redo().unwrap();
    assert_eq!(place.files(), texts(&[("README.md", "three")]));
}

/// Somebody's later work under the new name stops the undo, and nothing is renamed or lost.
#[test]
fn a_renamed_file_that_was_edited_since_is_left_alone() {
    let place = Place::new(&[("Readme.md", "old")]);
    place.turn("one", |place| place.rename("Readme.md", "README.md"));
    place.write("README.md", "my work");
    let refusal = place.undo().unwrap_err();
    assert!(refusal.contains("`README.md` changed after"), "{refusal}");
    assert_eq!(place.files(), texts(&[("README.md", "my work")]));
}

const APP_A: &str = "apps/a/.recode/app-db.json";
const ROOT: &str = ".recode/app-db.json";

/// Every app has a file of that name, and each is its own.
#[test]
fn the_database_of_one_app_is_never_put_into_another() {
    let all = [(ROOT, "ROOT"), (APP_A, "A"), ("x", "old")];
    let place = Place::new(&all);
    place.turn("one", |place| {
        fs::remove_dir_all(place.project.join("apps/a")).unwrap();
        place.write("x", "new");
    });
    let gone = texts(&[(ROOT, "ROOT"), ("x", "new")]);
    assert_eq!(place.files(), gone);
    place.undo().unwrap();
    assert_eq!(place.files(), texts(&all));
    place.redo().unwrap();
    assert_eq!(place.files(), gone);
}

#[test]
fn a_change_to_one_of_several_databases_is_undone_there() {
    for changed in [ROOT, APP_A] {
        let all = [(ROOT, "ROOT"), (APP_A, "A"), ("x", "old")];
        let place = Place::new(&all);
        place.turn("one", |place| {
            place.write(changed, "changed");
            place.write("x", "new");
        });
        let recorded = status_with_base(&place.project, &place.undo).unwrap();
        let entry = &recorded.undo_entries[0];
        assert_eq!(entry.touches_app_db, changed == ROOT);
        assert_eq!(entry.files[0].path, changed);
        place.undo().unwrap();
        assert_eq!(place.files(), texts(&all));
    }
}

/// The names of what cannot be put back, or `None` when nothing is recorded at all.
fn not_kept(place: &Place) -> Option<Vec<String>> {
    let recorded = status_with_base(&place.project, &place.undo).unwrap();
    (recorded.can_undo || !recorded.missed.is_empty()).then_some(recorded.missed)
}

/// `false` for who may read everything, such as root.
#[cfg(unix)]
fn lock_folder(folder: &std::path::Path, locked: bool) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = if locked { 0o000 } else { 0o755 };
    fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
    fs::read_dir(folder).is_err()
}

/// Such as the data folder of a database that Docker made.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_read_puts_only_its_own_files_in_doubt() {
    let before = [("a", "precious"), ("b", "old"), ("pgdata/x", "db")];
    let place = Place::new(&before);
    let data = place.project.join("pgdata");
    if !lock_folder(&data, true) {
        return;
    }
    place.turn("nothing changed", |_| ());
    assert_eq!(not_kept(&place), None, "doubt alone is not a change");
    place.turn("one", |place| {
        fs::remove_file(place.project.join("a")).unwrap();
        place.write("b", "new");
        place.write("made/c", "new");
    });
    assert_eq!(not_kept(&place), Some(vec!["pgdata/".to_owned()]));
    let undone = place.undo().unwrap();
    assert_eq!(undone.files_changed, ["a", "b", "made/c"]);
    assert_eq!(undone.missed, ["pgdata/"]);
    lock_folder(&data, false);
    assert_eq!(place.files(), texts(&before));
}

/// What was in it before nobody knows, so nothing there passes for new, and an undo deletes nothing.
#[cfg(unix)]
#[test]
fn a_folder_that_a_turn_makes_readable_keeps_all_its_files() {
    let place = Place::new(&[("b", "old"), ("data/deep/x", "db"), ("data/y", "db")]);
    let data = place.project.join("data");
    if !lock_folder(&data, true) {
        return;
    }
    place.turn("one", |place| {
        lock_folder(&data, false);
        place.write("b", "new");
        place.write("data/z", "made by the turn, but who can tell");
    });
    let undone = place.undo().unwrap();
    assert_eq!(undone.files_changed, ["b"]);
    assert_eq!(undone.missed, ["data/"]);
    let left = [
        ("b", "old"),
        ("data/deep/x", "db"),
        ("data/y", "db"),
        ("data/z", "made by the turn, but who can tell"),
    ];
    assert_eq!(place.files(), texts(&left));
}
const OUTPUT: [&str; 4] = [
    "src/target/lib.rs",
    "dist/index.html",
    "src/coverage/report.rs",
    "node_modules/a/index.js",
];

/// A project where the turn `one` changes `changed`, and makes and deletes a file beside each.
fn change_output(place: &Place, changed: &[&str]) {
    place.turn("one", |place| {
        for name in changed {
            place.write(name, "new");
            place.write(&format!("{name}.made"), "new");
            fs::remove_file(place.project.join(format!("{name}.gone"))).unwrap();
        }
    });
}

fn with_output() -> Vec<(String, String)> {
    let names = OUTPUT
        .iter()
        .flat_map(|name| [name.to_string(), format!("{name}.gone")]);
    names.map(|name| (name, "old".to_owned())).collect()
}

/// Folders called `target` or `dist` hold a person's own files too. In a repository Git knows.
#[test]
fn what_git_does_not_ignore_is_undone_also_in_folders_with_the_names_of_output() {
    let place = Place::new(&[(".git/HEAD", "ref"), (".gitignore", "/target\n*.log\n")]);
    for (name, text) in with_output() {
        place.write(&name, &text);
    }
    place.write("target/debug/built", "old");
    let before = place.files();
    change_output(&place, &OUTPUT);
    place.write("target/debug/built", "new");
    assert_eq!(place.undo().unwrap().files_changed.len(), 3 * OUTPUT.len());
    place.write("target/debug/built", "old");
    assert_eq!(place.files(), before);
}

/// Without a repository nobody can tell, and output is too much to look at. That is a stated limit.
#[test]
fn output_that_git_ignores_and_output_without_a_repository_stays_out_of_the_list() {
    let ignored = "target\nnode_modules/\ncoverage\n/dist/\n";
    let repository = [(".git/HEAD", "ref"), (".gitignore", ignored)];
    for files in [&repository[..], &[]] {
        let place = Place::new(files);
        for (name, text) in with_output() {
            place.write(&name, &text);
        }
        change_output(&place, &OUTPUT);
        assert_eq!(not_kept(&place), None, "{files:?}");
    }
}

impl Place {
    /// The folder in which the list of turns of this project is kept.
    fn bucket(&self) -> PathBuf {
        let mut buckets = fs::read_dir(&self.undo).unwrap();
        buckets.next().unwrap().unwrap().path()
    }

    /// The labels of the turns that can be undone, and how many can be redone.
    fn list(&self) -> (Vec<String>, usize) {
        let recorded = status_with_base(&self.project, &self.undo).unwrap();
        let labels = recorded.undo_entries.into_iter().map(|entry| entry.label);
        (labels.collect(), recorded.redo_entries.len())
    }

    #[cfg(target_os = "macos")]
    fn rewind(&self, message: &str) -> Result<Vec<String>, String> {
        let messages = [message.to_owned()];
        let since = Since {
            messages: &messages,
            from_ms: 1,
        };
        let back = rewind_files(&self.project, &self.undo, since, "back");
        back.map(|back| back.files)
    }
}

/// The files and the list always agree. Here the list can be read and not replaced.
#[cfg(target_os = "macos")]
#[test]
fn files_go_back_when_the_list_cannot_be_saved() {
    let set = |flag: &str, file: &std::path::Path| {
        let mut chflags = std::process::Command::new("/usr/bin/chflags");
        assert!(chflags.arg(flag).arg(file).status().unwrap().success());
    };
    let place = Place::new(&[("a", "old"), ("gone", "old")]);
    place.turn("one", |place| {
        place.write("a", "new");
        place.write("made", "new");
        fs::remove_file(place.project.join("gone")).unwrap();
    });
    let list = place.bucket().join("journal.json");
    let (after, listed) = (place.files(), place.list());
    let refused = |done: Result<Vec<String>, String>, what: &str| {
        let error = done.unwrap_err();
        assert!(error.contains(&format!("Nothing was {what}.")), "{error}");
        assert!(
            error.contains("list of turns could not be saved"),
            "{error}"
        );
    };
    set("uchg", &list);
    refused(place.undo().map(|done| done.files_changed), "undone");
    refused(place.rewind("one"), "rewound");
    assert_eq!((place.files(), place.list()), (after.clone(), listed));
    set("nouchg", &list);
    place.undo().unwrap();
    let before = place.files();
    set("uchg", &list);
    refused(place.redo().map(|done| done.files_changed), "redone");
    assert_eq!(place.files(), before);
    set("nouchg", &list);
    place.redo().unwrap();
    assert_eq!(place.files(), after);
}

#[test]
fn an_undo_that_was_cut_off_before_the_list_was_saved_is_finished_by_the_next_one() {
    let place = Place::new(&[("a", "old"), ("gone", "old")]);
    place.turn("one", |place| {
        place.write("a", "new");
        fs::remove_file(place.project.join("gone")).unwrap();
    });
    let list = place.bucket().join("journal.json");
    let (saved, listed) = (fs::read(&list).unwrap(), place.list());
    place.undo().unwrap();
    // As it is when the program dies right before the new list takes the old one's place.
    let unfinished = place.bucket().join(".list-abc123");
    fs::write(&unfinished, &fs::read(&list).unwrap()[..50]).unwrap();
    fs::write(&list, saved).unwrap();
    assert_eq!(place.list(), listed);
    place.undo().unwrap();
    assert_eq!(place.files(), texts(&[("a", "old"), ("gone", "old")]));
    assert_eq!(place.list(), (vec![], 1));
    assert!(!unfinished.exists());
}

/// Between the text and the name of a file, and between the names of two folders.
#[test]
fn a_new_spelling_that_was_only_half_taken_back_is_finished_by_the_next_undo() {
    let place = Place::new(&[("Readme.md", "old")]);
    if !place.project.join("README.md").exists() {
        return; // This disk tells them apart.
    }
    place.turn("one", |place| {
        place.rename("Readme.md", "README.md");
        place.write("README.md", "edited");
    });
    place.write("README.md", "old");
    place.undo().unwrap();
    assert_eq!(place.files(), texts(&[("Readme.md", "old")]));

    for text in ["old", "edited"] {
        let place = Place::new(&[("Docs/A/One.md", "old")]);
        place.turn("one", |place| {
            place.rename("Docs", "docs");
            place.rename("docs/A", "docs/a");
            place.rename("docs/a/One.md", "docs/a/one.md");
            place.write("docs/a/one.md", text);
        });
        place.write("docs/a/one.md", "old");
        place.rename("docs", "Docs");
        place.undo().unwrap();
        assert_eq!(place.files(), texts(&[("Docs/A/One.md", "old")]), "{text}");
    }
}

#[test]
fn a_file_that_became_a_folder_and_a_folder_that_became_a_file_go_back() {
    let file = [("b", "old"), ("conf", "one file")];
    let folder = [
        ("b", "new"),
        ("conf/deep/er", "x"),
        ("conf/main", "in a folder"),
    ];
    for (before, after) in [(&file[..], &folder[..]), (&folder, &file)] {
        let place = Place::new(before);
        let conf = place.project.join("conf");
        place.turn("one", |place| {
            let _ = fs::remove_file(&conf);
            let _ = fs::remove_dir_all(&conf);
            for (name, text) in after {
                place.write(name, text);
            }
        });
        place.undo().unwrap();
        assert_eq!(place.files(), texts(before));
        place.redo().unwrap();
        assert_eq!(place.files(), texts(after));
    }
}

/// What a person put into the folder is in the way of the file, and stays.
#[test]
fn a_folder_with_other_files_is_not_replaced() {
    let place = Place::new(&[("b", "old"), ("conf", "one file")]);
    place.turn("one", |place| {
        fs::remove_file(place.project.join("conf")).unwrap();
        place.write("conf/main", "in a folder");
        place.write("b", "new");
    });
    place.write("conf/mine", "my work");
    let before = place.files();
    let refusal = place.undo().unwrap_err();
    assert!(refusal.contains("Nothing was undone"), "{refusal}");
    assert_eq!(place.files(), before);
}

/// A folder in the project has turns and a list of its own, and the same files.
#[test]
fn a_turn_in_a_folder_around_or_inside_the_project_holds_the_files_too() {
    let place = Place::new(&[("web/app/a", "old"), ("top", "old"), ("web2/a", "old")]);
    let project = fs::canonicalize(&place.project).unwrap();
    let (around, inside, beside) = (
        project.clone(),
        project.join("web/app"),
        project.join("web2"),
    );
    for folder in [&around, &inside, &beside] {
        let turn = TurnUndoGuard::capture(folder, &place.undo, "one").for_message("one");
        fs::write(folder.join("made"), "new").unwrap();
        drop(turn);
    }
    let messages = ["one".to_owned()];
    let since = Since {
        messages: &messages,
        from_ms: 1,
    };
    let refused = |moved: &std::path::Path, running: &std::path::Path| {
        let before = place.files();
        let turn = TurnUndoGuard::capture(running, &place.undo, "at work");
        let undone = undo_with_base(moved, &place.undo, None).unwrap_err();
        let redone = redo_with_base(moved, &place.undo).unwrap_err();
        let rewound = rewind_files(moved, &place.undo, since, "back").unwrap_err();
        let held = hold_files(moved, &place.undo, "undoing").unwrap_err();
        for refusal in [&undone, &redone, &rewound, &held.to_string()] {
            let folder = format!("`{}`", running.display());
            assert!(refusal.contains(&folder), "{refusal}");
            assert!(refusal.contains("a turn is running in"), "{refusal}");
        }
        assert_eq!((held.code(), held.retryable()), ("turn_running", true));
        assert_eq!(place.files(), before);
        drop(turn);
    };
    refused(&around, &inside);
    refused(&inside, &around);
    // Neither holds the other: a name that only begins alike is another folder.
    let turn = TurnUndoGuard::capture(&beside, &place.undo, "at work");
    undo_with_base(&project.join("web"), &place.undo, None).unwrap_err();
    undo_with_base(&inside, &place.undo, None).unwrap();
    drop(turn);
    undo_with_base(&around, &place.undo, None).unwrap();
}

/// A link is not followed and not kept. The rest of the turn goes back.
#[cfg(unix)]
#[test]
fn files_and_folders_that_became_links_are_named_and_do_not_stop_the_undo() {
    use std::os::unix::fs::symlink;
    let before = [
        ("a", "old"),
        ("b", "old"),
        ("docs/one", "old"),
        ("other/one", "x"),
    ];
    let place = Place::new(&before);
    let project = place.project.clone();
    symlink("b", project.join("was a link")).unwrap();
    symlink("b", project.join("stays")).unwrap();
    place.turn("one", |place| {
        fs::remove_file(project.join("a")).unwrap();
        symlink("b", project.join("a")).unwrap();
        fs::remove_dir_all(project.join("docs")).unwrap();
        symlink("other", project.join("docs")).unwrap();
        fs::remove_file(project.join("was a link")).unwrap();
        place.write("was a link", "now a file");
        place.write("b", "new");
    });
    let undone = place.undo().unwrap();
    assert_eq!(undone.files_changed, ["b"]);
    assert_eq!(undone.missed, ["a", "docs", "was a link"]);
    assert_eq!(fs::read_to_string(project.join("b")).unwrap(), "old");
    assert_eq!(
        fs::read_link(project.join("docs")).unwrap(),
        PathBuf::from("other")
    );
    assert_eq!(fs::read_to_string(project.join("other/one")).unwrap(), "x");
    let left = fs::read_to_string(project.join("was a link")).unwrap();
    assert_eq!(left, "now a file");
}

/// On Windows it parts folders. Elsewhere it is a character like any other.
#[cfg(unix)]
#[test]
fn a_file_with_a_backslash_in_its_name_goes_back() {
    let before = [("a\\b", "old"), ("a/b", "another file"), ("c", "old")];
    let place = Place::new(&before);
    place.turn("one", |place| {
        place.write("a\\b", "new");
        place.write("c", "new");
        place.write("made\\here", "new");
    });
    let undone = place.undo().unwrap();
    assert_eq!(undone.files_changed, ["a\\b", "c", "made\\here"]);
    assert_eq!(place.files(), texts(&before));
}

/// Most Macs refuse such a name.
#[cfg(target_os = "linux")]
#[test]
fn a_file_whose_name_is_no_text_is_named_and_does_not_stop_the_undo() {
    use std::os::unix::ffi::OsStrExt as _;
    let place = Place::new(&[("b", "old")]);
    let odd = place.project.join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
    fs::write(&odd, "old").unwrap();
    place.turn("one", |place| {
        fs::write(&odd, "changed").unwrap();
        place.write("b", "new");
    });
    let undone = place.undo().unwrap();
    assert_eq!(undone.files_changed, ["b"]);
    assert_eq!(undone.missed, ["caf\u{fffd}"]);
    assert_eq!(fs::read_to_string(&odd).unwrap(), "changed");
}

/// Such as a worktree or a submodule that a turn added.
#[test]
fn a_file_of_git_that_a_turn_made_does_not_stop_the_undo() {
    let place = Place::new(&[("b", "old")]);
    place.turn("one", |place| {
        place.write("tree/.git", "gitdir: elsewhere");
        place.write("tree/file", "new");
        place.write("b", "new");
    });
    assert_eq!(place.undo().unwrap().files_changed, ["b", "tree/file"]);
    let left = [("b", "old"), ("tree/.git", "gitdir: elsewhere")];
    assert_eq!(place.files(), texts(&left));
}

/// A turn can change what Git ignores. Then only one of the two looks saw what is in such a folder, and
/// that does not make its files new or gone.
#[test]
fn a_turn_that_changes_what_git_ignores_does_not_make_or_delete_output() {
    let output = [
        ("dist/index.html", "old"),
        ("web/node_modules/a/b.js", "old"),
    ];
    let repository = [(".git/HEAD", "ref"), (".gitignore", "*.log")];
    let not_yet = [("b", "old")];
    // What the turn writes: a repository of its own, or rules that ignore more or less than before.
    let ignored = "dist\nnode_modules";
    let cases = [
        (not_yet.to_vec(), repository.to_vec()),
        (repository.to_vec(), vec![(".gitignore", ignored)]),
        (
            vec![(".git/HEAD", "ref"), (".gitignore", ignored)],
            vec![(".gitignore", "")],
        ),
    ];
    for (before, written) in cases {
        let place = Place::new(&before);
        place.write("b", "old");
        for (name, text) in output {
            place.write(name, text);
        }
        place.turn("one", |place| {
            for (name, text) in &written {
                place.write(name, text);
            }
            place.write("b", "new");
            place.write("dist/index.html", "new");
        });
        let kept = |place: &Place| {
            assert!(place.project.join("web/node_modules/a/b.js").exists());
            assert!(place.project.join("dist/index.html").exists());
        };
        let undone = place.undo().unwrap();
        assert!(
            undone.files_changed.iter().all(|file| !file.contains('/')),
            "{undone:?}"
        );
        assert_eq!(fs::read_to_string(place.project.join("b")).unwrap(), "old");
        kept(&place);
        place.redo().unwrap();
        assert_eq!(fs::read_to_string(place.project.join("b")).unwrap(), "new");
        kept(&place);
    }
}

#[test]
fn a_file_that_somebody_deleted_since_is_not_brought_back() {
    let place = Place::new(&[("a", "old"), ("b", "old")]);
    place.turn("one", |place| {
        place.write("a", "new");
        place.write("b", "new");
    });
    fs::remove_file(place.project.join("a")).unwrap();
    let refusal = place.undo().unwrap_err();
    assert!(
        refusal.contains("`a` changed after the agent's turn"),
        "{refusal}"
    );
    assert_eq!(place.files(), texts(&[("b", "new")]));
}

const SKILL: &str = ".recode/riffs/weekly-failures/SKILL.md";

/// What an agent writes to change how Recodeing works here goes back like any other file.
#[test]
fn a_changed_command_of_the_project_goes_back() {
    let place = Place::new(&[(SKILL, "good\n")]);
    place.turn("refine it", |place| {
        place.write(SKILL, "bad\n");
        place.write(".recode/presets/new.md", "made\n");
        place.write("apps/a/.recode/themes/dusk.json", "{}\n");
    });
    let undone = place.undo().unwrap();
    assert_eq!(undone.files_changed.len(), 3, "{undone:?}");
    assert_eq!(place.files(), texts(&[(SKILL, "good\n")]));
    place.redo().unwrap();
    assert_eq!(
        fs::read_to_string(place.project.join(SKILL)).unwrap(),
        "bad\n"
    );
}

/// The settings, the caches and the captures in `.recode` are not the turn's to put back.
#[test]
fn the_rest_of_the_recode_folder_is_left_alone() {
    let settings = ".recode/settings.json";
    let place = Place::new(&[(settings, "{}\n"), ("a.txt", "one\n")]);
    place.turn("work", |place| {
        place.write("a.txt", "two\n");
        place.write(settings, "{\"ui\":{}}\n");
        place.write(".recode/captures/shot.txt", "picture\n");
    });
    let undone = place.undo().unwrap();
    assert_eq!(undone.files_changed.len(), 1, "{undone:?}");
    let left = [
        (".recode/captures/shot.txt", "picture\n"),
        (settings, "{\"ui\":{}}\n"),
        ("a.txt", "one\n"),
    ];
    assert_eq!(place.files(), texts(&left));
}
