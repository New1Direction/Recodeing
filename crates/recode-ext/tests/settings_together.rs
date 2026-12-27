//! Settings that are saved at the same moment, by two parts of Recodeing or by two of them.

use recode_core::paths::Dirs;
use recode_ext::access::{Access, remember, remembered};
use recode_ext::settings;
use serde_json::{Value, json};
use std::sync::Barrier;

fn dirs(top: &std::path::Path) -> Dirs {
    let root = top.display().to_string();
    Dirs::resolve(|name| (name == "RECODE_HOME").then(|| root.clone())).unwrap()
}

#[test]
fn settings_saved_at_the_same_moment_are_all_kept() {
    const WRITERS: usize = 8;
    const EACH: usize = 25;
    let top = tempfile::tempdir().unwrap();
    let file = dirs(top.path()).settings_file();
    let start = Barrier::new(WRITERS);
    std::thread::scope(|scope| {
        for writer in 0..WRITERS {
            let (file, start) = (&file, &start);
            scope.spawn(move || {
                start.wait();
                for number in 0..EACH {
                    let name = format!("m{writer}-{number}");
                    let key = ["mcp", "servers", name.as_str(), "disabled"];
                    settings::write_setting(file, &key, Some(&json!(true))).unwrap();
                }
            });
        }
    });
    let text = std::fs::read_to_string(&file).unwrap();
    let kept: Value = serde_json::from_str(&text).unwrap();
    let servers = kept["mcp"]["servers"].as_object().unwrap();
    assert_eq!(servers.len(), WRITERS * EACH);
}

#[test]
fn of_levels_chosen_at_once_one_holds_and_not_half_of_each() {
    let levels = [Access::Full, Access::Ask].repeat(4);
    for round in 0..50 {
        // Halves are left most often where nothing was chosen before.
        let top = tempfile::tempdir().unwrap();
        let dirs = dirs(top.path());
        let start = Barrier::new(levels.len());
        std::thread::scope(|scope| {
            for &level in &levels {
                let (dirs, start) = (&dirs, &start);
                scope.spawn(move || {
                    start.wait();
                    remember(dirs, level).unwrap();
                });
            }
        });
        let held = remembered(&dirs).unwrap();
        assert!(held.is_some(), "round {round}: asking, without a sandbox");
    }
}

#[cfg(unix)]
#[test]
fn a_change_waits_for_the_one_of_another_process() {
    let top = tempfile::tempdir().unwrap();
    let file = dirs(top.path()).settings_file();
    let key = ["ui", "sound"];
    settings::write_setting(&file, &key, Some(&json!(true))).unwrap();
    // A lock belongs to the opened folder, so this one is like that of another process.
    let other = std::fs::File::open(file.parent().unwrap()).unwrap();
    other.lock().unwrap();
    std::thread::scope(|scope| {
        let change = scope.spawn(|| settings::write_setting(&file, &key, Some(&json!(false))));
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(std::fs::read_to_string(&file).unwrap().contains("true"));
        drop(other);
        change.join().unwrap().unwrap();
    });
    assert!(std::fs::read_to_string(&file).unwrap().contains("false"));
}
