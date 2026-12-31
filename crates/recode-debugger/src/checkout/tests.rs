use super::*;
use std::process::Command;

/// A project in a temporary folder, with the real Git.
pub(crate) struct Repository {
    pub dir: tempfile::TempDir,
}

impl Repository {
    pub fn new(options: &[&str]) -> Self {
        let place = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        place.git(&[&["init", "-q", "-b", "main"], options].concat());
        place
    }

    pub fn top(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("project")
    }

    pub fn git_in(&self, folder: &Path, arguments: &[&str]) -> String {
        fs::create_dir_all(folder).unwrap();
        let mut git = Command::new("git");
        git.current_dir(folder)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(arguments);
        let output = git.output().unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{arguments:?}: {error}");
        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    pub fn git(&self, arguments: &[&str]) -> String {
        self.git_in(&self.top(), arguments)
    }

    pub fn write(&self, name: &str, text: &str) {
        let file = self.top().join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn filled(options: &[&str]) -> Self {
        let place = Self::new(options);
        for name in [
            "a.txt",
            "src/lib.rs",
            "src/deep/er/x",
            "src/deep/y",
            "web/é ß.js",
            "web/z",
        ] {
            place.write(name, &format!("this is {name}\n"));
        }
        std::os::unix::fs::symlink("a.txt", place.top().join("link")).unwrap();
        place.write("run.sh", "#!/bin/sh\n");
        place.git(&["add", "-A"]);
        place.git(&["update-index", "--chmod=+x", "run.sh"]);
        place.git(&["commit", "-qm", "one"]);
        place
    }

    /// What the list has, as `git ls-files --stage` writes it.
    fn listed(&self, checkout: &Checkout) -> String {
        let list = checkout.list.as_ref().unwrap();
        let (mut entries, mut lines) = (list.entries(), Vec::new());
        while let Some(entry) = entries.next_entry() {
            let path = String::from_utf8(entry.path.to_vec()).unwrap();
            lines.push(format!(
                "{:06o} {} {path}",
                entry.mode,
                hex::encode(entry.id)
            ));
        }
        lines.join("\n")
    }

    fn stage(&self) -> String {
        let lines = self.git(&["-c", "core.quotepath=off", "ls-files", "--stage"]);
        let lines = lines.lines().map(|line| line.replacen(" 0\t", " ", 1));
        lines.collect::<Vec<_>>().join("\n")
    }
}

#[test]
fn a_checkout_is_read_as_git_reads_it() {
    let formats = ["sha1", "sha256"];
    for (version, format) in ["2", "3", "4"].iter().zip(formats.iter().cycle()) {
        let place = Repository::filled(&[&format!("--object-format={format}")]);
        place.git(&["update-index", "--index-version", version]);
        let checkout = Checkout::open(&place.top()).unwrap();
        assert_eq!(checkout.top(), place.top());
        assert_eq!(checkout.within, "");
        assert_eq!(
            checkout.commit.as_deref(),
            Some(&*place.git(&["rev-parse", "HEAD"]))
        );
        assert_eq!(place.listed(&checkout), place.stage(), "version {version}");
    }
}

#[test]
fn a_whole_checkout_is_one_tree() {
    let place = Repository::filled(&[]);
    let trees = |within: &str| {
        let checkout = Checkout::open(&place.top().join(within)).unwrap();
        let cover = checkout.cover(place.dir.path());
        assert!(
            !place.dir.path().join("empty.git").exists(),
            "Git was asked"
        );
        cover.trees
    };
    let tree = |of: &str| place.git(&["rev-parse", of]);
    assert_eq!(trees(""), [(String::new(), tree("HEAD^{tree}"))]);
    assert_eq!(trees("src"), [(String::new(), tree("HEAD:src"))]);
    assert_eq!(trees("src/deep"), [(String::new(), tree("HEAD:src/deep"))]);
    // What is only in the list is in no tree, and so is what lies beside it.
    place.write("src/deep/y", "other");
    place.git(&["update-index", "src/deep/y"]);
    let named = |folder: &str, of: &str| (folder.to_owned(), tree(of));
    assert_eq!(
        trees(""),
        [
            named("src/deep/er/", "HEAD:src/deep/er"),
            named("web/", "HEAD:web")
        ]
    );
    assert_eq!(trees("src"), [named("deep/er/", "HEAD:src/deep/er")]);
}

#[test]
fn the_project_can_be_a_folder_of_a_checkout_and_the_checkout_a_worktree() {
    let place = Repository::filled(&[]);
    let beside = place.top().with_file_name("beside");
    place.git(&["worktree", "add", "-qb", "other", beside.to_str().unwrap()]);
    fs::write(beside.join("new"), "x").unwrap();
    place.git_in(&beside, &["add", "-A"]);
    place.git_in(&beside, &["commit", "-qm", "two"]);
    let checkout = Checkout::open(&beside.join("src/deep")).unwrap();
    assert_eq!((checkout.top(), &*checkout.within), (&*beside, "src/deep/"));
    let commit = place.git_in(&beside, &["rev-parse", "HEAD"]);
    assert_ne!(commit, place.git(&["rev-parse", "HEAD"]));
    assert_eq!(checkout.commit.as_deref(), Some(&*commit));
    // The same branch when its name is no longer in a file of its own.
    place.git(&["pack-refs", "--all"]);
    assert_eq!(checkout.commit_now(), Some(commit.clone()));
    place.git_in(&beside, &["checkout", "-q", "--detach"]);
    assert_eq!(checkout.commit_now(), Some(commit));
    assert!(checkout.stamp.is_some());
    place.git_in(&beside, &["rm", "-q", "a.txt"]);
    assert!(checkout.is_written_again());
}

#[test]
fn what_is_not_a_checkout_is_none() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Checkout::open(dir.path()).is_none());
    // Nothing leads out of the repository, and nothing that is no file is read.
    let git = dir.path().join(".git");
    fs::create_dir(&git).unwrap();
    assert!(Checkout::open(dir.path()).is_none(), "it has no HEAD");
    fs::write(dir.path().join("id"), "a".repeat(40)).unwrap();
    for head in [
        "ref: ../id",
        "ref: refs/../../id",
        "ref: /etc/passwd",
        "text",
    ] {
        fs::write(git.join("HEAD"), head).unwrap();
        let checkout = Checkout::open(dir.path()).unwrap();
        assert!(
            checkout.commit.is_none() && checkout.list.is_none(),
            "{head}"
        );
    }
    fs::create_dir(git.join("index")).unwrap();
    assert!(Checkout::open(dir.path()).unwrap().list.is_none());
}

#[test]
fn a_repository_without_a_commit_has_a_list() {
    let place = Repository::new(&[]);
    assert!(Checkout::open(&place.top()).unwrap().list.is_none());
    place.write("a", "x");
    place.git(&["add", "a"]);
    let checkout = Checkout::open(&place.top()).unwrap();
    assert_eq!(checkout.commit, None);
    assert_eq!(place.listed(&checkout), place.stage());
    assert_eq!(checkout.cover(place.dir.path()), Cover::default());
}

#[test]
fn a_damaged_list_is_none_and_never_a_part_of_one() {
    let place = Repository::filled(&[]);
    let index = place.top().join(".git/index");
    let whole = fs::read(&index).unwrap();
    let read = |bytes: &[u8]| List::read(bytes.to_vec(), 20, None);
    assert!(read(&whole).is_some());
    let count = |list: List| {
        let mut entries = list.entries();
        std::iter::from_fn(|| entries.next_entry().map(drop)).count()
    };
    for length in 0..whole.len() {
        // Without its last part it can still have every file.
        let found = read(&whole[..length]).map(count);
        assert!(
            matches!(found, None | Some(8)),
            "{length} of {}: {found:?}",
            whole.len()
        );
    }
    // Any byte can be another one. What comes out does not matter, but that it ends does.
    for at in 0..whole.len() {
        for with in [0, 1, 0x7f, 0xff] {
            let mut bytes = whole.clone();
            bytes[at] = with;
            let _ = read(&bytes).map(|list| list.trees(""));
        }
    }
}

#[test]
fn git_is_asked_when_it_forgot_its_trees_and_too_many_files_would_be_named() {
    let place = Repository::filled(&["--object-format=sha256"]);
    for n in 0..FEW + 50 {
        place.write(&format!("many/{n}"), &n.to_string());
    }
    place.git(&["add", "-A"]);
    place.git(&["commit", "-qm", "two"]);
    place.write("src/deep/y", "other");
    place.write("new", "x");
    fs::remove_file(place.top().join("web/z")).unwrap();
    // Git may remember the tree of a folder in which nothing changed. It forgets one that was taken out of its list.
    place.git(&["rm", "-rq", "--cached", "many"]);
    place.git(&["add", "-A"]);
    // The project's settings are not read. No Git would work with these.
    let settings = place.top().join(".git/config");
    let broken = fs::read_to_string(&settings).unwrap() + "[core]\nrepositoryFormatVersion = 99\n";
    fs::write(settings, broken).unwrap();
    for (within, tree) in [("", ""), ("src", ":src")] {
        let checkout = Checkout::open(&place.top().join(within)).unwrap();
        let commit = checkout.commit.clone().unwrap();
        let list = checkout.list.as_ref().unwrap();
        let cover = checkout.asked(place.dir.path(), list).unwrap();
        assert_eq!(cover.trees, [(String::new(), format!("{commit}{tree}"))]);
        let expected: &[&str] = match within {
            "" => &["new", "src/deep/y", "web/z"],
            _ => &["deep/y"],
        };
        assert!(cover.differing.iter().eq(expected), "{:?}", cover.differing);
        assert!(!cover.has(expected[0]) && cover.has("deep/er/x"));
        if within.is_empty() {
            assert_eq!(checkout.cover(place.dir.path()), cover);
        }
    }
}

#[test]
fn a_file_is_in_a_tree_when_its_folder_is() {
    let cover = |folders: &[&str]| {
        let trees = folders
            .iter()
            .map(|name| ((*name).to_owned(), String::new()));
        let differing = BTreeSet::from(["src/x".to_owned()]);
        Cover {
            trees: trees.collect(),
            differing,
        }
    };
    let some = cover(&["lib/", "src-old/", "src/", "web/deep/"]);
    for (path, is_there) in [
        ("a", false),
        ("lib/a", true),
        ("lib", false),
        ("library", false),
        ("src/a/b", true),
        ("src/x", false),
        ("src-old/x", true),
        ("srd", false),
        ("web/a", false),
        ("web/deep/a", true),
        ("z", false),
    ] {
        assert_eq!(some.has(path), is_there, "{path}");
    }
    assert!(cover(&[""]).has("anything") && !cover(&[]).has("anything"));
}

#[test]
fn lists_that_are_told_in_parts_are_not_understood() {
    let place = Repository::filled(&[]);
    place.git(&["update-index", "--split-index"]);
    assert!(Checkout::open(&place.top()).unwrap().list.is_none());
}

#[test]
fn a_file_is_as_listed_only_when_its_length_and_time_say_so_for_certain() {
    let place = Repository::filled(&[]);
    std::thread::sleep(std::time::Duration::from_nanos(2 * TICK as u64));
    place.write("late", "x");
    place.git(&["add", "-A"]);
    let list = Checkout::open(&place.top()).unwrap().list.unwrap();
    let said = |name: &str| {
        let about = fs::symlink_metadata(place.top().join(name)).unwrap();
        let mut entries = list.entries();
        while let Some(entry) = entries.next_entry() {
            if entry.path == name.as_bytes() {
                return entry.compare(about.len(), nanos(about.modified().unwrap()).unwrap());
            }
        }
        panic!("{name} is not in the list")
    };
    assert_eq!(said("src/lib.rs"), Some(true));
    assert_eq!(said("link"), Some(true));
    place.write("src/lib.rs", "longer than it was before");
    assert_eq!(said("src/lib.rs"), Some(false));
    // The same length at another time can be the same or not.
    let text = fs::read_to_string(place.top().join("a.txt")).unwrap();
    place.write("a.txt", &text);
    assert_eq!(said("a.txt"), None);
}

#[test]
fn a_blob_has_the_id_that_git_gives_it() {
    for (format, ids) in [("sha1", 20), ("sha256", 32)] {
        let place = Repository::new(&[&format!("--object-format={format}")]);
        for text in ["", "one\n", "two\0three"] {
            place.write("x", text);
            let id = place.git(&["hash-object", "x"]);
            assert_eq!(hex::encode(blob_id(text.as_bytes(), ids)), id);
        }
    }
}
