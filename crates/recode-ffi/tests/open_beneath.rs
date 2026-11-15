#![cfg(unix)]

use recode_ffi::{
    DirectoryEntryKind, list_directory, list_directory_prefix, open_child_directory,
    open_directory, open_regular_beneath,
};
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::Path;

#[test]
fn traversal_is_anchored_to_the_open_directory_not_its_old_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("SKILL.md"), "original").unwrap();
    let opened_root = open_directory(&root).unwrap();

    fs::rename(&root, temp.path().join("moved-project")).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("SKILL.md"), "replacement").unwrap();

    let mut file = open_regular_beneath(&opened_root, Path::new("SKILL.md")).unwrap();
    let mut content = String::new();
    file.read_to_string(&mut content).unwrap();
    assert_eq!(content, "original");
    assert!(open_regular_beneath(&opened_root, Path::new("../project/SKILL.md")).is_err());
}

#[test]
fn bounded_directory_listing_uses_handles_and_does_not_follow_links() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir_all(root.join("skills")).unwrap();
    fs::write(root.join("plain"), "x").unwrap();
    fs::write(root.join("linked"), "x").unwrap();
    fs::hard_link(root.join("linked"), root.join("hard")).unwrap();
    symlink("skills", root.join("link")).unwrap();
    let opened = open_directory(&root).unwrap();
    fs::rename(&root, temp.path().join("moved")).unwrap();
    fs::create_dir(&root).unwrap();
    let entries = list_directory(&opened, 10, 4096).unwrap();
    assert!(
        entries
            .iter()
            .any(|entry| entry.name == "skills" && entry.kind == DirectoryEntryKind::Directory)
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry.name == "plain" && entry.kind == DirectoryEntryKind::Regular)
    );
    assert!(
        entries.iter().any(
            |entry| entry.name == "hard" && entry.kind == DirectoryEntryKind::HardLinkedRegular
        )
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry.name == "link" && entry.kind == DirectoryEntryKind::Symlink)
    );
    assert_eq!(
        list_directory(&opened, 10, 4096).unwrap().len(),
        entries.len()
    );
    assert!(list_directory(&opened, 1, 4096).is_err());
    let (prefix, truncated) = list_directory_prefix(&opened, 1, 4096).unwrap();
    assert_eq!(prefix.len(), 1);
    assert!(truncated);
    let (all, truncated) = list_directory_prefix(&opened, 10, 4096).unwrap();
    assert_eq!(all.len(), entries.len());
    assert!(!truncated);
    assert!(list_directory_prefix(&opened, 10, 1).is_err());
    assert!(open_child_directory(&opened, OsStr::new("skills")).is_ok());
    assert!(open_child_directory(&opened, OsStr::new("link")).is_err());
    assert!(open_child_directory(&opened, OsStr::new("../project")).is_err());
}

#[test]
fn concurrent_listings_do_not_consume_the_shared_directory_offset() {
    use std::sync::Arc;
    let temp = tempfile::tempdir().unwrap();
    for index in 0..20 {
        fs::write(temp.path().join(format!("entry-{index:02}")), "x").unwrap();
    }
    let directory = Arc::new(open_directory(temp.path()).unwrap());
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let directory = directory.clone();
            std::thread::spawn(move || {
                for _ in 0..10 {
                    assert_eq!(list_directory(&directory, 25, 4096).unwrap().len(), 20);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
}
