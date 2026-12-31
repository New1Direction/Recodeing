use super::*;
use std::fs;

fn folder(files: &[&str]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    for file in files {
        write(folder.path(), file, "x");
    }
    folder
}

fn write(root: &Path, file: &str, text: &str) {
    let place = root.join(file);
    fs::create_dir_all(place.parent().unwrap()).unwrap();
    fs::write(place, text).unwrap();
}

fn names(found: &ProjectFiles) -> Vec<&str> {
    found.files.iter().map(|file| file.path.as_str()).collect()
}

#[test]
fn every_file_is_there_with_its_size_and_nothing_of_version_control() {
    let folder = folder(&[
        "b.txt",
        "a/deep/er/one.rs",
        "a/two.rs",
        ".git/HEAD",
        "node_modules/x/i.js",
    ]);
    write(folder.path(), "b.txt", "12345");
    let found = project_files(folder.path(), FilesWanted::default());
    assert_eq!(names(&found), ["a/deep/er/one.rs", "a/two.rs", "b.txt"]);
    assert_eq!(found.files[2].size, 5);
    assert!(!found.cut);
}

#[test]
fn an_ignored_folder_is_left_out_and_an_ignored_file_is_marked() {
    let folder = folder(&[
        "out/app.js",
        ".env",
        "src/a.log",
        "src/keep.log",
        "src/a.rs",
        "docs/gen/x.html",
        "docs/x.md",
    ]);
    write(
        folder.path(),
        ".gitignore",
        "/out/\n.env\n*.log\n!keep.log\n",
    );
    write(folder.path(), "docs/.gitignore", "gen/\n");
    let found = project_files(folder.path(), FilesWanted::default());
    let marked: Vec<_> = found
        .files
        .iter()
        .filter(|file| file.ignored)
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(
        names(&found),
        [
            ".env",
            ".gitignore",
            "docs/.gitignore",
            "docs/x.md",
            "src/a.log",
            "src/a.rs",
            "src/keep.log"
        ]
    );
    assert_eq!(marked, [".env", "src/a.log"]);
}

#[test]
fn a_cache_says_so_itself_and_a_folder_of_that_name_is_listed_otherwise() {
    let folder = folder(&[
        "target/market.md",
        "crate/target/debug/app",
        "crate/target/CACHEDIR.TAG",
        "dist/notes.md",
    ]);
    let found = project_files(folder.path(), FilesWanted::default());
    assert_eq!(names(&found), ["dist/notes.md", "target/market.md"]);
}

#[test]
fn the_files_near_the_top_come_first_when_there_are_too_many() {
    let folder = folder(&["a/b/1", "a/b/2", "a/b/3", "a/4", "z/5", "z.txt"]);
    let wanted = FilesWanted {
        most: 3,
        ..FilesWanted::default()
    };
    let found = project_files(folder.path(), wanted);
    assert_eq!(names(&found), ["a/4", "z.txt", "z/5"]);
    assert!(found.cut);
    let exactly = project_files(folder.path(), FilesWanted { most: 6, ..wanted });
    assert_eq!((exactly.files.len(), exactly.cut), (6, false));
}

#[test]
fn the_repository_around_the_folder_says_what_is_ignored_and_other_folders_do_not() {
    let around = folder(&[
        "repo/.git/HEAD",
        "repo/app/build/x.js",
        "repo/app/a.ts",
        "plain/app/build/x.js",
    ]);
    write(around.path(), ".gitignore", "a.ts\n");
    write(around.path(), "repo/.gitignore", "build/\n");
    write(around.path(), "plain/.gitignore", "build/\n");
    let found = project_files(&around.path().join("repo/app"), FilesWanted::default());
    assert_eq!(names(&found), ["a.ts"]);
    assert!(!found.files[0].ignored);
    assert_eq!(
        names(&project_files(
            &around.path().join("plain/app"),
            FilesWanted::default()
        )),
        ["build/x.js"]
    );
}

#[test]
fn a_folder_that_the_repository_around_it_ignores_is_shown_whole() {
    let home = folder(&[".git/HEAD", "work/plan.md", "work/lib/dist/x.js"]);
    write(home.path(), ".gitignore", "*\n!.gitignore\n");
    let found = project_files(&home.path().join("work"), FilesWanted::default());
    assert_eq!(names(&found), ["lib/dist/x.js", "plan.md"]);
}

#[test]
fn only_the_files_directly_in_the_folder_when_that_is_wanted() {
    let folder = folder(&["notes.md", "Desktop/list.txt"]);
    let found = project_files(
        folder.path(),
        FilesWanted {
            top_only: true,
            ..FilesWanted::default()
        },
    );
    assert_eq!(names(&found), ["notes.md"]);
    assert!(!found.cut);
}

#[test]
fn it_ends_in_time_and_says_that_there_may_be_more() {
    let folder = folder(&["a", "b/c"]);
    let found = project_files(
        folder.path(),
        FilesWanted {
            time: Duration::ZERO,
            ..FilesWanted::default()
        },
    );
    assert!(found.cut);
    let gone = project_files(&folder.path().join("nowhere"), FilesWanted::default());
    assert!(gone.files.is_empty());
}

#[cfg(unix)]
#[test]
fn links_are_not_followed_and_a_pipe_is_not_waited_for() {
    let folder = folder(&["real/a.rs"]);
    std::os::unix::fs::symlink(folder.path(), folder.path().join("real/again")).unwrap();
    std::os::unix::fs::symlink("a.rs", folder.path().join("real/b.rs")).unwrap();
    let pipe = folder.path().join(".gitignore");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        names(&project_files(folder.path(), FilesWanted::default())),
        ["real/a.rs"]
    );
}
