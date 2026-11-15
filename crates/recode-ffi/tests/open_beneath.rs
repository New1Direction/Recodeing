#![cfg(unix)]

use recode_ffi::{open_directory, open_regular_beneath};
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
