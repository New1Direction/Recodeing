//! Which folders open, and that nothing looks through a home folder.

use super::{Place, told};
use serde_json::{Value, json};
use std::fs::{self, FileTimes};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[tokio::test]
async fn any_folder_opens_and_one_line_says_what_a_home_folder_means() {
    let place = Place::open("code/app").await;
    assert_eq!(told(&place.get("/api/workspaces").await), "");

    let home = told(&place.switch_to(&place.home).await);
    assert!(home.contains("your home folder"), "{home}");
    assert!(home.contains("A project folder is safer"), "{home}");
    let above = told(&place.switch_to(&place.top).await);
    assert!(above.contains("holds your home folder"), "{above}");
    let root = told(&place.switch_to(Path::new("/")).await);
    assert!(root.contains("holds your home folder"), "{root}");

    fs::create_dir(place.home.join("empty")).unwrap();
    assert_eq!(told(&place.switch_to(&place.home.join("empty")).await), "");
    let files = place.get("/api/files").await;
    assert_eq!(files["files"], json!([]));
}

#[tokio::test]
async fn a_read_only_folder_opens_and_says_that_nothing_can_be_written() {
    let place = Place::open("code/app").await;
    let closed = place.home.join("closed");
    fs::create_dir(&closed).unwrap();
    fs::write(closed.join("a.txt"), "text").unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(closed.join("probe"), "").is_ok() {
        return; // The one who runs this may write everywhere.
    }
    let said = told(&place.switch_to(&closed).await);
    assert!(said.contains("read-only"), "{said}");
    let files = place.get("/api/files").await;
    assert_eq!(files["files"][0]["path"], "a.txt");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A home folder with 200,000 files in 200 folders, and no folder read by anybody yet.
fn large_home(home: &Path) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for top in ["Documents", "Library", "Pictures", ".config"] {
        for number in 0..50 {
            let folder = home.join(top).join(number.to_string());
            fs::create_dir_all(&folder).unwrap();
            for file in 0..1_000 {
                fs::File::create(folder.join(format!("{file}.txt"))).unwrap();
            }
            folders.push(folder);
        }
        folders.push(home.join(top));
    }
    fs::write(home.join("notes.txt"), "a needle\n").unwrap();
    fs::write(home.join("Documents/0/needle.txt"), "a needle\n").unwrap();
    fs::create_dir(home.join(".git")).unwrap();
    for folder in &folders {
        not_read_yet(folder);
    }
    folders
}

fn long_ago() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000)
}

/// The disk notes the first time that a folder is read after this.
fn not_read_yet(folder: &Path) {
    let times = FileTimes::new().set_accessed(long_ago());
    fs::File::open(folder).unwrap().set_times(times).unwrap();
}

fn was_read(folder: &Path) -> bool {
    fs::metadata(folder).unwrap().accessed().unwrap() != long_ago()
}

#[tokio::test]
async fn opening_a_home_folder_with_many_files_reads_none_of_the_folders_in_it() {
    let place = Place::open("code/app").await;
    let folders = large_home(&place.home);
    let control = place.top.join("control");
    fs::create_dir(&control).unwrap();
    fs::write(control.join("a"), "").unwrap();
    not_read_yet(&control);
    assert_eq!(fs::read_dir(&control).unwrap().count(), 1);
    assert!(
        was_read(&control),
        "this disk does not note what is read, so nothing can be told"
    );

    // What the page asks for when it opens, and while it is open.
    place.switch_to(&place.home).await;
    let first = place.get("/api/workspace/fingerprint").await;
    for path in [
        "/api/workspaces",
        "/api/changes",
        "/api/changes/pr-status",
        "/api/undo",
        "/api/context/suggest?q=",
        "/api/context/suggest?q=needle",
        "/api/files",
    ] {
        place.get(path).await;
    }
    let found = place
        .post("/api/files/search", json!({ "query": "needle" }))
        .await;
    // The gate looks for links among the settings, not in the folders there.
    let settings = place.home.join(".config");
    let read: Vec<&PathBuf> = folders
        .iter()
        .filter(|folder| was_read(folder) && **folder != settings)
        .collect();
    assert!(
        read.is_empty(),
        "{} folders were read: {:?}",
        read.len(),
        read.first()
    );

    // The files there are shown, and it is said that there are more.
    let files = place.get("/api/files").await;
    let names: Vec<&Value> = files["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| &file["path"])
        .collect();
    assert_eq!(names, ["notes.txt"]);
    assert!(
        files["note"]
            .as_str()
            .unwrap()
            .contains("directly in your home folder")
    );
    assert_eq!(found["matches"].as_array().unwrap().len(), 1);
    assert!(
        found["note"]
            .as_str()
            .unwrap()
            .contains("directly in your home folder")
    );

    // A folder is listed once somebody names it.
    let named = place.get("/api/context/suggest?q=Documents/0/need").await;
    assert_eq!(named["items"][0]["path"], "Documents/0/needle.txt");
    fs::write(place.home.join("new.txt"), "").unwrap();
    assert_ne!(
        place.get("/api/workspace/fingerprint").await["fingerprint"],
        first["fingerprint"]
    );
}

#[tokio::test]
async fn the_page_does_not_open_keys_or_change_settings_in_the_home_folder() {
    let place = Place::open("code/app").await;
    for (file, text) in [
        (".netrc", "needle"),
        (".vimrc", "needle"),
        ("notes.txt", "needle"),
    ] {
        fs::write(place.home.join(file), text).unwrap();
    }
    place.switch_to(&place.home).await;
    let refused = |answer: (reqwest::StatusCode, Value)| answer.1["error"] == "guarded_file";
    let read = |file: &str| place.try_post("/api/files/read", json!({ "path": file }));
    assert!(refused(read(".netrc").await));
    assert_eq!(read(".vimrc").await.1["content"], "needle");
    let write = |file: &str| {
        place.try_post(
            "/api/files/write",
            json!({ "path": file, "content": "new" }),
        )
    };
    assert!(refused(write(".vimrc").await) && refused(write(".zshrc").await));
    let moved = json!({ "from": "notes.txt", "to": ".zprofile" });
    assert!(refused(place.try_post("/api/files/rename", moved).await));
    let delete = json!({ "path": ".vimrc" });
    assert!(refused(place.try_post("/api/files/delete", delete).await));
    assert!(write("notes.txt").await.0.is_success());
    assert_eq!(
        fs::read_to_string(place.home.join("notes.txt")).unwrap(),
        "new"
    );

    let found = place
        .post("/api/files/search", json!({ "query": "needle" }))
        .await;
    let names: Vec<&Value> = found["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| &hit["path"])
        .collect();
    assert_eq!(names, [".vimrc"]);
}

/// The preview asks for no token: every program on this computer can ask it, and so can the scripts of the app that it
/// shows. Of a project it gives the files. A home folder is all that a person has.
#[tokio::test]
async fn the_preview_gives_nothing_of_a_home_folder() {
    let place = Place::open("code/app").await;
    let files = [
        "index.html",
        "notes.txt",
        ".zsh_history",
        ".local/share/recode/recode.db",
        ".config/tool/settings.json",
        "Library/Keychains/login.keychain-db",
        "code/app/index.html",
    ];
    for file in files {
        let file = place.home.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "<p>only for ada</p>").unwrap();
    }
    let (status, page) = place.previewed("index.html").await;
    assert!(status == 200 && page.contains("only for ada"), "{page}");

    let above = |file: &str| format!("home/ada/{file}");
    for (folder, names) in [
        (&place.home, files.map(String::from)),
        (&place.top, files.map(above)),
    ] {
        place.switch_to(folder).await;
        for name in names.iter().map(String::as_str).chain([""]) {
            let (status, said) = place.previewed(name).await;
            assert_eq!(status, 403, "{name}: {said}");
            assert!(!said.contains("only for ada"), "{name}: {said}");
            assert!(said.contains("folder of the app"), "{name}: {said}");
        }
    }
    place.switch_to(&place.home.join("code/app")).await;
    assert_eq!(place.previewed("index.html").await.0, 200);
}
