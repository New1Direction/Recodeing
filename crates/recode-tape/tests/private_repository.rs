//! Copies of a folder that has no repository: made, worked in, merged back and removed, with nothing left in the folder.

use recode_tape::checkout::private::{Above, is_kept, keep_in, save as save_with};
use recode_tape::checkout::{
    self, Checkout, CheckoutError, OWN_NAME, add_worktree, git, remove_worktree,
};
use std::fs;
use std::path::{Path, PathBuf};

/// A folder with `a.txt` and `b.txt`, and where Recodeing keeps its repositories.
fn folder() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let top = fs::canonicalize(dir.path()).unwrap();
    let (folder, kept_in) = (top.join("notes"), top.join("data/copies"));
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("a.txt"), "a1\na2\na3\n").unwrap();
    fs::write(folder.join("b.txt"), "b\r\n").unwrap();
    (dir, folder, kept_in)
}

fn save(folder: &Path, kept_in: &Path, files: &[PathBuf]) -> Result<String, CheckoutError> {
    save_with(folder, kept_in, files, &["node_modules"], Above::Nothing)
}

fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap().flatten();
    let mut names: Vec<String> = entries
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect();
    names.sort_unstable();
    names
}

fn both() -> [PathBuf; 2] {
    ["a.txt", "b.txt"].map(PathBuf::from)
}

#[test]
fn an_agent_works_in_a_copy_and_its_result_comes_back() {
    let (_dir, folder, kept_in) = folder();
    save(&folder, &kept_in, &both()).unwrap();
    assert!(checkout::has_commit(&folder).unwrap());
    let copy = folder.join(".recode/worktrees/one");
    add_worktree(&folder, "recode/one", &copy, "HEAD").unwrap();
    assert_eq!(names(&copy), [".git", "a.txt", "b.txt"]);
    assert_eq!(fs::read(copy.join("b.txt")).unwrap(), b"b\r\n");

    fs::write(copy.join("a.txt"), "a1\na2\nTHREE\n").unwrap();
    fs::create_dir(copy.join("node_modules")).unwrap();
    fs::write(copy.join("node_modules/made.js"), "").unwrap();
    let work = Checkout::open_worktree(&folder, &copy).unwrap();
    work.commit_all("recode/one", OWN_NAME, "Three").unwrap();
    drop(work);

    // The person went on in the folder meanwhile.
    fs::write(folder.join("a.txt"), "ONE\na2\na3\n").unwrap();
    save(&folder, &kept_in, &both()).unwrap();
    git(
        &folder,
        &["merge", "--no-ff", "-m", "Take it over", "recode/one"],
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(folder.join("a.txt")).unwrap(),
        "ONE\na2\nTHREE\n"
    );
    remove_worktree(&folder, &copy).unwrap();
    assert_eq!(
        names(&folder),
        [".recode", "a.txt", "b.txt"],
        "no `.git` and nothing that was made"
    );
}

#[test]
fn a_save_is_the_folder_as_it_is_at_that_moment() {
    let (_dir, folder, kept_in) = folder();
    let first = save(&folder, &kept_in, &both()).unwrap();
    assert_eq!(
        save(&folder, &kept_in, &both()).unwrap(),
        first,
        "nothing changed"
    );
    fs::remove_file(folder.join("b.txt")).unwrap();
    fs::write(folder.join("c.txt"), "c\n").unwrap();
    let files = ["a.txt", "c.txt"].map(PathBuf::from);
    let second = save(&folder, &kept_in, &files).unwrap();
    let list = ["ls-tree", "--name-only", &second];
    assert_eq!(git(&folder, &list).unwrap(), "a.txt\nc.txt\n");
}

#[test]
fn a_repository_of_the_folder_itself_comes_first() {
    let (_dir, folder, kept_in) = folder();
    keep_in(&kept_in);
    assert!(
        !checkout::has_commit(&folder).unwrap(),
        "nothing was saved yet"
    );
    save(&folder, &kept_in, &both()).unwrap();
    assert!(checkout::has_commit(&folder).unwrap());
    let below = folder.join("below");
    fs::create_dir(&below).unwrap();
    assert!(
        !checkout::has_commit(&below).unwrap(),
        "it is for that folder alone"
    );

    git(&folder, &["--git-dir=.git", "init", "-q"]).unwrap();
    assert!(
        !checkout::has_commit(&folder).unwrap(),
        "the new one has no commit"
    );
    assert!(checkout::is_in_repository(&folder));
}

/// `inner` is a project of its own. Its files are in the copy, and an agent can change them.
#[test]
fn the_files_of_a_repository_in_the_folder_are_in_a_copy() {
    let (_dir, folder, kept_in) = folder();
    let inner = folder.join("inner");
    fs::create_dir(&inner).unwrap();
    fs::write(inner.join("c.txt"), "c\n").unwrap();
    git(&inner, &["--git-dir=.git", "init", "-q"]).unwrap();
    let files = ["a.txt", "b.txt", "inner/c.txt"].map(PathBuf::from);
    save(&folder, &kept_in, &files).unwrap();
    let copy = folder.join(".recode/worktrees/one");
    add_worktree(&folder, "recode/one", &copy, "HEAD").unwrap();
    assert_eq!(names(&copy.join("inner")), ["c.txt"]);

    fs::write(copy.join("inner/c.txt"), "changed\n").unwrap();
    fs::write(copy.join("inner/d.txt"), "new\n").unwrap();
    let work = Checkout::open_worktree(&folder, &copy).unwrap();
    work.commit_all("recode/one", OWN_NAME, "Inner").unwrap();
    drop(work);
    git(
        &folder,
        &["merge", "--no-ff", "-m", "Take it over", "recode/one"],
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(inner.join("c.txt")).unwrap(),
        "changed\n"
    );
    assert_eq!(names(&inner), [".git", "c.txt", "d.txt"]);
}

#[test]
fn a_repository_further_up_that_lacks_the_folder_does_not_stand_in_its_way() {
    let (_dir, folder, kept_in) = folder();
    let above = folder.parent().unwrap();
    git(above, &["--git-dir=.git", "init", "-q"]).unwrap();
    save_with(&folder, &kept_in, &both(), &[], Above::WithoutIt).unwrap();
    assert!(is_kept(&folder) && checkout::has_commit(&folder).unwrap());
    save(&folder, &kept_in, &both()).unwrap();
    assert!(!is_kept(&folder), "the one above has it now");
}
