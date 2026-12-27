//! What a look says when it cannot see everything.

use super::*;

fn project(files: &[(&str, usize)]) -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    for (name, size) in files {
        write(&project, name, *size);
    }
    project
}

fn write(project: &tempfile::TempDir, name: &str, size: usize) {
    let file = project.path().join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, "x".repeat(size)).unwrap();
}

fn paths(changes: &[TurnFileDelta]) -> Vec<&str> {
    changes.iter().map(|delta| delta.path.as_str()).collect()
}

const TOO_LARGE: usize = 600 * 1024;
const FEW: Limits = Limits {
    names: 3,
    output_names: 3,
    all_output_names: 5,
};

/// Three names are kept here, and the folders are looked at from the last one on.
#[test]
fn more_names_than_are_kept_put_only_the_folders_beyond_in_doubt() {
    let large = ["c/1", "c/2", "b/1", "b/2", "a/1"].map(|name| (name, TOO_LARGE));
    let project = project(&large);
    write(&project, "kept", 1);
    write(&project, "c/kept", 1);
    let before = look(project.path(), Earlier::None, FEW);
    let unseen: Vec<&str> = before.unseen.iter().map(String::as_str).collect();
    assert_eq!(unseen, ["a", "b"]);
    for gone in ["kept", "c/kept", "c/2", "a/1"] {
        fs::remove_file(project.path().join(gone)).unwrap();
    }
    write(&project, "made", 1);
    write(&project, "c/made", 1);
    write(&project, "a/made", 1);
    let after = look(project.path(), Earlier::Unwritten(&before), FEW);
    assert_eq!(
        paths(&before.changes(&after)),
        ["c/kept", "c/made", "kept", "made"]
    );
    assert_eq!(before.missed(&after), ["c/2"]);
    assert_eq!(before.in_doubt(&after), ["a/", "b/"]);
}

#[test]
fn a_long_list_of_folders_in_doubt_is_cut_to_the_ones_further_up() {
    let scan = |folders: Vec<String>| Scan {
        unseen: folders.into_iter().collect(),
        ..Scan::default()
    };
    let nothing = Scan::default();
    assert!(nothing.in_doubt(&nothing).is_empty());
    let many = (0..MAX_FOLDERS_IN_DOUBT + 1).map(|n| format!("data/part/{n}"));
    let many = scan(many.chain(["other".into()]).collect());
    assert_eq!(nothing.in_doubt(&many), ["data/part/", "other/"]);
    let too_many = scan((0..100).map(|n| format!("{n}/x")).collect());
    assert_eq!(too_many.in_doubt(&nothing), ["./"]);
    assert_eq!(scan(vec![String::new()]).in_doubt(&nothing), ["./"]);
}

#[test]
fn a_path_is_in_doubt_only_below_a_folder_that_was_not_seen() {
    let unseen = ["a/b".to_owned()].into_iter().collect();
    let scan = Scan {
        unseen,
        ..Scan::default()
    };
    assert!(scan.is_unseen("a/b/c") && scan.is_unseen("a/b/c/d"));
    for seen in ["a/b", "a/c", "a/bc", "b", "a"] {
        assert!(!scan.is_unseen(seen), "{seen}");
        assert!(scan.lacks(seen), "{seen}");
    }
    let nothing = Scan {
        unseen: [String::new()].into_iter().collect(),
        ..Scan::default()
    };
    assert!(nothing.is_unseen("a") && nothing.is_unseen("a/b"));
}

/// The first turn installs packages, and Git was not told to ignore them.
#[test]
fn a_folder_of_output_is_kept_whole_or_only_by_name() {
    let project = project(&[(".git/HEAD", 1), ("src/main", 1)]);
    let empty = look(project.path(), Earlier::None, FEW);
    for file in ["dist/1", "dist/a/2", "dist/a/3"] {
        write(&project, file, 1);
    }
    let whole = look(project.path(), Earlier::Unwritten(&empty), FEW);
    let changes = empty.changes(&whole);
    assert_eq!(paths(&changes), ["dist/1", "dist/a/2", "dist/a/3"]);
    assert!(empty.missed(&whole).is_empty() && empty.in_doubt(&whole).is_empty());

    // One more than is named, so none of them is kept, and one folder is not looked at.
    write(&project, "dist/b/4", 1);
    write(&project, "src/more", 1);
    let named = look(project.path(), Earlier::Unwritten(&empty), FEW);
    assert_eq!(paths(&empty.changes(&named)), ["src/more"]);
    assert_eq!(empty.missed(&named), ["dist/1", "dist/a/2", "dist/b/4"]);
    assert_eq!(empty.in_doubt(&named), ["dist/a/"]);
    // What was there before and is as it was is neither changed nor named.
    assert!(whole.missed(&named).iter().eq(["dist/b/4"]));
    assert_eq!(paths(&whole.changes(&named)), ["src/more"]);
}

#[test]
fn many_folders_of_output_are_named_up_to_a_limit() {
    let project = project(&[(".git/HEAD", 1)]);
    let before = look(project.path(), Earlier::None, FEW);
    for package in ["a", "b", "c"] {
        for file in ["1", "2"] {
            write(&project, &format!("{package}/node_modules/{file}"), 1);
        }
    }
    let after = look(project.path(), Earlier::Unwritten(&before), FEW);
    assert_eq!(before.in_doubt(&after), ["a/node_modules/"]);
    assert_eq!(before.missed(&after), ["a/node_modules/1"]);
    assert_eq!(before.changes(&after).len(), 4);
}

/// A large output takes no room from what a person writes, whatever it is called.
#[test]
fn output_comes_after_everything_else() {
    let project = project(&[(".git/HEAD", 1)]);
    let many = |folder: &str| {
        for file in 0..MAX_WORKSPACE_FILES / 2 + 10 {
            write(&project, &format!("{folder}/{file}"), 1);
        }
    };
    many("dist");
    many("src");
    let seen = look(project.path(), Earlier::None, LIMITS);
    for (name, file) in &seen.names {
        assert_eq!(name.starts_with("src/"), file.content.is_some(), "{name}");
        assert_eq!(name.starts_with("dist/"), file.is_uncaptured, "{name}");
    }
    assert_eq!(seen.names.len(), 2 * (MAX_WORKSPACE_FILES / 2 + 10));
}

/// The contents of up to 1,500 files are kept from before a turn, and again from after it.
#[test]
fn what_did_not_change_is_in_the_memory_once() {
    let project = project(&[("same", 10), ("changed", 10)]);
    let before = look(project.path(), Earlier::None, LIMITS);
    write(&project, "changed", 11);
    let after = look(project.path(), Earlier::Compared(&before), LIMITS);
    let is_shared = |name| Arc::ptr_eq(before.content(name).unwrap(), after.content(name).unwrap());
    let named = |scan: &Scan| Arc::clone(scan.names.get_key_value("changed").unwrap().0);
    assert!(Arc::ptr_eq(&named(&before), &named(&after)));
    assert!(is_shared("same"));
    assert!(!is_shared("changed"));
    assert_eq!(paths(&before.changes(&after)), ["changed"]);
}

/// The look at the end goes by what is in a file and not by its time.
#[test]
fn a_change_that_keeps_the_size_and_the_time_is_seen_at_the_end() {
    let project = project(&[("a", 0)]);
    let file = project.path().join("a");
    let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let save = |text: &str| {
        fs::write(&file, text).unwrap();
        let file = fs::File::options().write(true).open(&file).unwrap();
        file.set_modified(long_ago).unwrap();
    };
    save("one");
    let before = look(project.path(), Earlier::None, LIMITS);
    save("two");
    let trusted = look(project.path(), Earlier::Unwritten(&before), LIMITS);
    assert!(before.changes(&trusted).is_empty());
    let read = look(project.path(), Earlier::Compared(&before), LIMITS);
    assert_eq!(paths(&before.changes(&read)), ["a"]);
}
