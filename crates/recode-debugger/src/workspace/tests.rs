//! A project is put together again at every step of a turn by programs from outside, Git and `tar`, and compared with
//! a copy that `cp` made at that step.

use super::*;
use crate::checkout::tests::Repository;
use crate::event::Kind;
use crate::index::{Filter, Gap, Index, Moment, Part};
use crate::trace::{End, Line, What};
use recode_core::{Gain, ModelRef, TakeId};
use recode_ext::turn_undo::{Look, TurnUndoGuard};
use recode_store::{NewTake, Store};
use std::process::Command;

struct Chat {
    place: Repository,
    /// The project, which can be a folder in the repository.
    project: PathBuf,
    folder: PathBuf,
    store: Store,
    take: TakeId,
    trace: Trace,
    workspace: Arc<Workspace>,
    turns: usize,
    /// The ids of the requests, each with a copy of the project from right before it.
    copies: Vec<(String, PathBuf)>,
}

struct Turning {
    run: String,
    guard: Option<TurnUndoGuard>,
    steps: usize,
}

fn sh(folder: &Path, script: &str) -> String {
    let output = Command::new("sh")
        .current_dir(folder)
        .args(["-ec", script])
        .output()
        .unwrap();
    let said = [output.stdout, output.stderr].concat();
    let said = String::from_utf8_lossy(&said).into_owned();
    assert!(output.status.success(), "{script}: {said}");
    said
}

impl Chat {
    /// `within` is the project's folder in the repository.
    fn new(place: Repository, within: &str) -> Self {
        let project = place.top().join(within);
        fs::create_dir_all(&project).unwrap();
        let folder = place.dir.path().canonicalize().unwrap().join("recording");
        let store = Store::open_in_memory().unwrap();
        let model = ModelRef::parse("mock/one").unwrap();
        let root = project.to_str().unwrap();
        let take = store
            .create_take(&NewTake::new(root, root, Gain::Warm, model))
            .unwrap()
            .id;
        Self {
            trace: Trace::open(&folder, &take, &project).unwrap(),
            workspace: Workspace::of(&folder),
            place,
            project,
            folder,
            store,
            take,
            turns: 0,
            copies: Vec::new(),
        }
    }

    fn write(&self, name: &str, text: impl AsRef<[u8]>) {
        let file = self.project.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn turn(&mut self) -> Turning {
        self.turn_with(Look::Project)
    }

    fn turn_with(&mut self, look: Look) -> Turning {
        self.turns += 1;
        let run = format!("rn_{}", self.turns);
        self.trace.note(What::Turn {
            run: run.clone().into(),
            message: None,
            label: "a turn".into(),
        });
        let undo = self.place.dir.path().join("undo");
        let guard = TurnUndoGuard::capture_by(&self.project, &undo, "", look);
        let mut turning = Turning {
            guard: Some(guard.watched_by(self.workspace.turn(&self.trace, &run))),
            run,
            steps: 0,
        };
        self.request(&mut turning);
        turning
    }

    /// A request leaves, and `cp` copies the project.
    fn request(&mut self, turn: &mut Turning) {
        turn.steps += 1;
        let id = format!("{}.{}", turn.run, turn.steps);
        self.trace.note(What::Request {
            id: id.clone().into(),
            run: turn.run.clone().into(),
            step: turn.steps as u32,
            model: "mock/one".into(),
            hash: "h".into(),
            rest: crate::trace::Rest {
                digest: "r".into(),
                system: None,
                tools: None,
                settings: None,
            },
            same: 0,
            added: Vec::new(),
            window: None,
        });
        let copy = self
            .place
            .dir
            .path()
            .join(format!("copy-{}", self.copies.len()));
        fs::create_dir(&copy).unwrap();
        sh(&self.project, &format!("cp -Rp . '{}'", copy.display()));
        self.copies.push((id, copy));
    }

    /// A call that may change files, and the request with its answer.
    fn call(&mut self, turn: &mut Turning, work: impl FnOnce(&Self)) {
        let call = format!("c{}", turn.steps);
        let id = format!("{}/{call}", turn.run);
        self.trace.note(What::Tool {
            id: id.clone().into(),
            request: format!("{}.{}", turn.run, turn.steps).into(),
            name: "execute_command".into(),
            label: "work".into(),
            effect: "non_idempotent_effect".into(),
            input: "i".into(),
        });
        let guard = turn.guard.as_mut().unwrap();
        guard.call_begins("execute_command");
        work(self);
        self.trace.note(What::ToolEnd {
            id: id.into(),
            state: End::Done,
            code: None,
            bytes: None,
            since: None,
            at: None,
        });
        guard.look_after(Some(&call));
        // It is told on another thread, and the next request can come first.
        self.request(turn);
    }

    fn end(&self, mut turn: Turning) {
        drop(turn.guard.take());
        self.trace.note(What::TurnEnd {
            run: turn.run.into(),
            state: End::Done,
            code: None,
        });
    }

    fn index(&self) -> Index {
        Index::discard(&self.folder).unwrap();
        let mut index = Index::open(&self.folder, &self.take).unwrap();
        while index.catch_up(&self.store).unwrap().is_behind {}
        index
    }

    fn moment(&self, index: &Index, id: &str) -> Moment {
        let nth = self
            .copies
            .iter()
            .position(|(known, _)| known == id)
            .unwrap();
        let requests = Filter {
            kinds: vec![Kind::Request],
            ..Filter::default()
        };
        let requests = index.list(&requests, 0, 100).unwrap().events;
        index.moment(requests[nth].id).unwrap().unwrap()
    }

    fn lines(&self) -> Vec<What<'static>> {
        let text = fs::read_to_string(self.folder.join(crate::trace::FILE)).unwrap();
        let lines = text.lines().skip(1);
        lines
            .map(|line| serde_json::from_str::<Line>(line).unwrap().2)
            .collect()
    }

    /// How large the folder of the recording is.
    fn size(&self, name: &str) -> u64 {
        fs::metadata(self.folder.join(name)).map_or(0, |about| about.len())
    }

    /// Makes the project of a moment in a new folder.
    fn put_together(&self, index: &Index, moment: &Moment, name: &str) -> PathBuf {
        let to = self.place.dir.path().join(name);
        fs::create_dir(&to).unwrap();
        for (folder, tree) in &moment.trees {
            let into = to.join(folder);
            let script = format!(
                "mkdir -p '{0}'; git archive --format=tar '{tree}' | tar -xf - -C '{0}'",
                into.display()
            );
            sh(&self.place.top(), &script);
        }
        for (path, Part { held, mode }) in &moment.files {
            let file = to.join(path);
            let _ = fs::remove_file(&file);
            let bytes = match held {
                Held::Gone => continue,
                Held::Copy(_) => index.content(held).expect(path),
                Held::Git(id) => {
                    let mut git = Command::new("git");
                    let git = git
                        .current_dir(self.place.top())
                        .args(["cat-file", "blob", id]);
                    git.output().unwrap().stdout
                }
                Held::Without { .. } => fs::read(self.project.join(path)).unwrap(),
            };
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            if mode.is_some_and(|mode| mode & LINK == LINK) {
                let to = String::from_utf8(bytes).unwrap();
                std::os::unix::fs::symlink(to, &file).unwrap();
                continue;
            }
            fs::write(&file, bytes).unwrap();
            if let Some(mode) = mode {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(&file, fs::Permissions::from_mode(*mode)).unwrap();
            }
        }
        to
    }

    /// Every request of the conversation has a moment that is the project as `cp` found it, but for `ignored`.
    fn is_put_together_again(&self, ignored: &str) {
        let index = self.index();
        for (nth, (id, copy)) in self.copies.iter().enumerate() {
            let moment = self.moment(&index, id);
            assert_eq!(moment.gaps, [], "{id}");
            let made = self.put_together(&index, &moment, &format!("made-{nth}"));
            let clean =
                "find . -name .git -prune -exec rm -rf {} + ; find . -type d -empty -delete";
            sh(copy, &format!("{clean}; rm -rf {ignored}"));
            sh(&made, "find . -type d -empty -delete");
            let differ = format!("diff -r '{}' '{}'", copy.display(), made.display());
            sh(&self.folder, &differ);
            let listed = "find . -type l -exec ls -l {} + | sed 's/.* \\./\\./' | sort; \
                          find . -type f -perm -u+x | sort";
            assert_eq!(sh(copy, listed), sh(&made, listed), "{id}");
        }
    }
}

fn filled() -> Repository {
    let place = Repository::new(&[]);
    for name in [
        "a.txt",
        "b.txt",
        "src/one.rs",
        "src/two.rs",
        "src/deep/three.rs",
        "web/é.js",
    ] {
        place.write(name, &format!("this is {name}\n"));
    }
    place.write(".gitignore", "*.log\n/target\n");
    place.write("run.sh", "#!/bin/sh\n");
    std::os::unix::fs::symlink("a.txt", place.top().join("link")).unwrap();
    sh(&place.top(), "chmod +x run.sh");
    place.git(&["add", "-A"]);
    place.git(&["commit", "-qm", "one"]);
    // The list is older than the files at first, and then nobody can tell without a look.
    std::thread::sleep(Duration::from_millis(30));
    place.git(&["update-index", "-q", "--really-refresh"]);
    sh(&place.top(), "touch .git/index");
    place
}

#[test]
fn a_project_without_changes_is_told_in_one_line() {
    let mut chat = Chat::new(filled(), "");
    let turn = chat.turn();
    chat.end(turn);
    let lines = chat.lines();
    let start = lines.iter().find(|line| matches!(line, What::Start { .. }));
    let tree = chat.place.git(&["rev-parse", "HEAD^{tree}"]);
    let expected = What::Start {
        run: "rn_1".into(),
        commit: Some(chat.place.git(&["rev-parse", "HEAD"]).into()),
        trees: vec![("".into(), tree.into())],
        files: Vec::new(),
        doubt: Vec::new(),
        more: 0,
    };
    assert_eq!(start, Some(&expected));
    assert!(!lines.iter().any(|line| matches!(line, What::Files { .. })));
    assert_eq!(chat.size(crate::contents::FILE), 0);
    chat.is_put_together_again("");
}

#[test]
fn a_project_with_work_in_it_is_put_together_at_every_step() {
    let place = filled();
    // Work that the person had not committed.
    place.write("a.txt", "changed and not staged\n");
    place.write("src/one.rs", "changed and staged\n");
    place.git(&["add", "src/one.rs"]);
    place.write("src/one.rs", "changed and staged, and changed again\n");
    place.write("new/file.txt", "new\n");
    place.write("error.log", "ignored\n");
    fs::remove_file(place.top().join("src/two.rs")).unwrap();
    std::os::unix::fs::symlink("nowhere", place.top().join("new/link")).unwrap();
    sh(
        &place.top(),
        "chmod +x b.txt; rm link; ln -s b.txt link; mkdir target; echo x > target/x",
    );
    let mut chat = Chat::new(place, "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| {
        chat.write("a.txt", "by the agent\n");
        chat.write("made/by/agent.txt", "one\n");
    });
    chat.call(&mut turn, |chat| {
        chat.write("made/by/agent.txt", "two\n");
        fs::remove_file(chat.project.join("b.txt")).unwrap();
        fs::rename(
            chat.project.join("src/deep"),
            chat.project.join("src/deeper"),
        )
        .unwrap();
    });
    chat.call(&mut turn, |_| {});
    chat.call(&mut turn, |chat| {
        sh(
            &chat.project,
            "rm link; ln -s run.sh link; rm new/link; printf '\\000\\377' > binary",
        );
        chat.write("a.txt", "changed and not staged\n");
    });
    chat.end(turn);
    // The person goes on by hand.
    chat.write("src/two.rs", "back again\n");
    fs::remove_file(chat.project.join("binary")).unwrap();
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| chat.write("src/two.rs", "and changed\n"));
    chat.end(turn);
    chat.is_put_together_again("error.log target");

    // Every call has its look, also the one that changed nothing.
    let looks = chat.lines().into_iter().filter_map(|line| match line {
        What::Files { after, changed, .. } => Some((after?.into_owned(), changed.len())),
        _ => None,
    });
    let looks: Vec<(String, usize)> = looks.collect();
    let expected = [
        ("rn_1/c1", 2),
        ("rn_1/c2", 4),
        ("rn_1/c3", 0),
        ("rn_1/c4", 4),
        ("rn_2/c1", 1),
    ];
    assert_eq!(
        looks,
        expected.map(|(call, files)| (call.to_owned(), files))
    );
}

#[test]
fn what_git_does_during_a_turn_is_put_together_too() {
    let place = filled();
    for n in 0..150 {
        place.write(&format!("many/{n}.txt"), &format!("{n}\n").repeat(200));
    }
    place.git(&["add", "-A"]);
    place.git(&["commit", "-qm", "many"]);
    place.git(&["checkout", "-qb", "other"]);
    for n in 0..150 {
        place.write(
            &format!("many/{n}.txt"),
            &format!("other {n}\n").repeat(200),
        );
    }
    place.git(&["commit", "-qam", "other"]);
    std::thread::sleep(Duration::from_millis(30));
    sh(&place.top(), "touch .git/index");
    let mut chat = Chat::new(place, "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| {
        chat.place.git(&["checkout", "-q", "main"]);
    });
    chat.call(&mut turn, |chat| {
        chat.write("a.txt", "committed\n");
        chat.place.git(&["commit", "-qam", "by the agent"]);
    });
    chat.call(&mut turn, |chat| {
        chat.place.git(&["checkout", "-q", "--", "."]);
    });
    chat.end(turn);
    let commits: Vec<String> = chat
        .copies
        .iter()
        .map(|(_, copy)| chat.place.git_in(copy, &["rev-parse", "HEAD"]))
        .collect();
    let index = chat.index();
    for ((id, _), commit) in chat.copies.iter().zip(&commits) {
        assert_eq!(
            chat.moment(&index, id).commit.as_ref(),
            Some(commit),
            "{id}"
        );
    }
    // Git has all of the many files, so none of them was copied.
    let size = chat.size(crate::contents::FILE);
    assert!(size < 4_000, "{size}");
    chat.is_put_together_again("");
}

#[test]
fn a_folder_of_a_repository_can_be_the_project() {
    let place = filled();
    place.write("src/one.rs", "changed\n");
    place.write("a.txt", "not in the project\n");
    let mut chat = Chat::new(place, "src");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| chat.write("deep/three.rs", "changed\n"));
    chat.end(turn);
    chat.is_put_together_again("");
}

#[test]
fn a_repository_is_told_whatever_git_left_in_its_list() {
    // Nothing committed, a merge that is not decided, everything staged at once, and settings of another version.
    let nothing: fn(&Repository) = |place| {
        place.write("x", "one");
        place.git(&["add", "x"]);
    };
    let merging: fn(&Repository) = |place| {
        for (branch, text) in [("one", "one\n"), ("two", "two\n")] {
            place.git(&["checkout", "-qb", branch, "main"]);
            place.write("a.txt", text);
            place.git(&["commit", "-qam", branch]);
        }
        sh(
            &place.top(),
            "git -c user.name=T -c user.email=t@t merge one || true",
        );
    };
    let staged: fn(&Repository) = |place| {
        for n in 0..300 {
            place.write(&format!("many/{n}.txt"), "x");
        }
        place.git(&["add", "-A"]);
        place.git(&["commit", "-qm", "many"]);
        place.write("a.txt", "staged");
        place.git(&["add", "-A"]);
        place.write("many/7.txt", "changed");
        place.write("many/new.txt", "new");
    };
    for (make, place) in [
        (nothing, Repository::new(&[])),
        (merging, filled()),
        (staged, filled()),
        (staged, Repository::new(&["--object-format=sha256"])),
    ] {
        make(&place);
        let mut chat = Chat::new(place, "");
        let mut turn = chat.turn();
        chat.call(&mut turn, |chat| chat.write("a.txt", "by the agent"));
        chat.end(turn);
        chat.is_put_together_again("");
    }
}

/// A folder without a repository.
fn plain() -> Repository {
    let place = Repository {
        dir: tempfile::tempdir().unwrap(),
    };
    for n in 0..200 {
        place.write(&format!("notes/{n}.txt"), &format!("note {n}\n"));
    }
    place
}

#[test]
fn a_folder_without_a_repository_is_told_file_by_file_and_only_once() {
    let place = plain();
    place.write("large.bin", &"x".repeat(MOST_OF_ONE as usize + 1));
    place.write("notes/tail.txt", &"y".repeat(600 * 1024));
    let mut chat = Chat::new(place, "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| chat.write("notes/7.txt", "changed\n"));
    chat.end(turn);
    let turn = chat.turn();
    chat.end(turn);
    let (before, lines) = (chat.size(crate::contents::FILE), chat.lines().len());
    for _ in 0..5 {
        let turn = chat.turn();
        chat.end(turn);
    }
    // Only the line of the start is new, which names the lists that are there already.
    assert_eq!(chat.size(crate::contents::FILE), before);
    assert_eq!(chat.lines().len(), lines + 5 * 4);
    chat.write("notes/8.txt", "changed by hand\n");
    let turn = chat.turn();
    chat.end(turn);
    let grown = chat.size(crate::contents::FILE) - before;
    assert!((100..20_000).contains(&grown), "{grown}");
    chat.is_put_together_again("");
}

#[test]
fn a_file_that_can_hold_credentials_is_never_copied() {
    let place = plain();
    place.write(".env", "TOKEN=hunter2");
    place.write("keys/server.pem", "hunter2");
    let mut chat = Chat::new(place, "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| {
        chat.write(".env", "TOKEN=hunter2-changed");
        chat.write("keys/new.key", "hunter2");
        fs::remove_file(chat.project.join("keys/server.pem")).unwrap();
    });
    chat.end(turn);
    let found = sh(&chat.folder, "grep -r hunter2 . || echo nothing");
    assert_eq!(found, "nothing\n");
    let index = chat.index();
    let moment = chat.moment(&index, "rn_1.2");
    let held = |path: &str| moment.files[path].held.clone();
    let without = |held: Held<'_>, length: u64| matches!(held, Held::Without { why: Why::Private, bytes, time: Some(_) } if bytes == length);
    assert!(without(held(".env"), 21));
    assert!(without(held("keys/new.key"), 7));
    assert_eq!(held("keys/server.pem"), Held::Gone);
    // What was in it is not known at any time, and that is said.
    assert!(without(
        chat.moment(&index, "rn_1.1").files["keys/server.pem"]
            .held
            .clone(),
        7
    ));
}

#[test]
fn a_large_file_is_known_by_its_length_and_time_until_it_changes() {
    let place = plain();
    let large = "z".repeat(MOST_OF_ONE as usize + 5);
    place.write("data.bin", &large);
    let mut chat = Chat::new(place, "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| chat.write("data.bin", "small now"));
    chat.call(&mut turn, |chat| {
        chat.write("data.bin", large.replace('z', "y"))
    });
    chat.end(turn);
    let index = chat.index();
    let held = |id: &str| chat.moment(&index, id).files["data.bin"].held.clone();
    let is_large = |held: &Held<'_>| matches!(held, Held::Without { why: Why::Large, bytes, .. } if *bytes == MOST_OF_ONE + 5);
    assert!(is_large(&held("rn_1.1")), "{:?}", held("rn_1.1"));
    assert_eq!(index.content(&held("rn_1.2")).unwrap(), b"small now");
    assert!(is_large(&held("rn_1.3")));
    assert_ne!(held("rn_1.1"), held("rn_1.3"), "written at another time");
}

#[test]
fn a_home_folder_that_nobody_looks_through_is_in_doubt_and_not_empty() {
    let place = filled();
    let mut chat = Chat::new(place, "");
    let mut turn = chat.turn_with(Look::NamedFiles);
    turn.guard.as_mut().unwrap().capture_before_edit("a.txt");
    chat.call(&mut turn, |chat| chat.write("a.txt", "changed\n"));
    chat.end(turn);
    let index = chat.index();
    let everything = Gap::Folder("./".into());
    let before = chat.moment(&index, "rn_1.1");
    assert_eq!(before.gaps, [everything]);
    // What the call changed is known all the same, before and after it.
    let known: Vec<&String> = before.files.keys().collect();
    assert_eq!(known, ["a.txt"]);
    assert_eq!(
        index.content(&before.files["a.txt"].held).unwrap(),
        b"this is a.txt\n"
    );
    let after = chat.moment(&index, "rn_1.2");
    assert_eq!(
        index.content(&after.files["a.txt"].held).unwrap(),
        b"changed\n"
    );
}

#[test]
fn a_call_after_which_nobody_looked_leaves_a_gap() {
    let mut chat = Chat::new(filled(), "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| chat.write("a.txt", "one\n"));
    chat.trace.note(What::Tool {
        id: "rn_1/cut".into(),
        request: "rn_1.2".into(),
        name: "execute_command".into(),
        label: "work".into(),
        effect: "non_idempotent_effect".into(),
        input: "i".into(),
    });
    turn.guard.as_mut().unwrap().call_begins("execute_command");
    chat.write("b.txt", "two\n");
    chat.request(&mut turn);
    let index = chat.index();
    let cut = index.find("cut").unwrap().unwrap().id;
    assert_eq!(chat.moment(&index, "rn_1.3").gaps, [Gap::Call(cut)]);
    // The end of the turn looks once more, and from then on it is known again.
    drop(turn.guard.take());
    let index = chat.index();
    assert_eq!(chat.moment(&index, "rn_1.2").gaps, []);
    let turn = index.event(cut).unwrap().unwrap().turn.unwrap();
    let after = index.moment_after(turn).unwrap();
    assert_eq!(after.gaps, []);
    assert_eq!(index.content(&after.files["b.txt"].held).unwrap(), b"two\n");
}

#[test]
fn during_a_call_the_project_is_known_as_it_was_before_the_call() {
    let mut chat = Chat::new(filled(), "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| {
        let helper = chat
            .trace
            .helper("rn_1/c1", "worker", "mock/one", "a part of it");
        chat.write("a.txt", "one\n");
        helper.note(What::Tool {
            id: "rn_1/h@1".into(),
            request: "rn_1.1@1".into(),
            name: "patch".into(),
            label: "a.txt".into(),
            effect: "idempotent_effect".into(),
            input: "i".into(),
        });
    });
    chat.end(turn);
    let index = chat.index();
    let call = index.find("c1").unwrap().unwrap().id;
    let inside = index.find("h").unwrap().unwrap();
    let moment = index.moment(inside.id).unwrap().unwrap();
    assert_eq!((moment.event, moment.gaps), (call, Vec::new()));
    assert!(
        !moment.files.contains_key("a.txt") || {
            let held = &moment.files["a.txt"].held;
            index.content(held).unwrap() == b"this is a.txt\n"
        }
    );
}

#[test]
fn what_changed_since_a_moment_is_named_with_what_was_in_it() {
    let mut chat = Chat::new(filled(), "");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| chat.write("a.txt", "one\n"));
    chat.call(&mut turn, |chat| {
        chat.write("a.txt", "two\n");
        chat.write("new.txt", "new\n");
        chat.write("b.txt", "for a moment\n");
    });
    chat.call(&mut turn, |chat| chat.write("b.txt", "this is b.txt\n"));
    chat.end(turn);
    chat.write("a.txt", "by hand\n");
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| chat.write("a.txt", "three\n"));
    chat.end(turn);
    let index = chat.index();
    let since = |id: &str| {
        let later = index.changed_since(&chat.moment(&index, id)).unwrap();
        let text = |part: &Part| match &part.held {
            Held::Gone => "-".to_owned(),
            held => String::from_utf8(index.content(held).unwrap()).unwrap(),
        };
        let line = |file: &crate::index::Later| {
            let mixed = if file.is_mixed { " mixed" } else { "" };
            format!(
                "{}: {:?} {:?}{mixed}",
                file.path,
                text(&file.then),
                text(&file.last)
            )
        };
        later.iter().map(line).collect::<Vec<_>>()
    };
    assert_eq!(
        since("rn_1.1"),
        [
            r#"a.txt: "this is a.txt\n" "three\n" mixed"#,
            r#"new.txt: "-" "new\n""#
        ]
    );
    assert_eq!(
        since("rn_1.2"),
        [
            r#"a.txt: "one\n" "three\n" mixed"#,
            r#"new.txt: "-" "new\n""#
        ]
    );
    assert_eq!(since("rn_2.1"), [r#"a.txt: "by hand\n" "three\n""#]);
    assert_eq!(since("rn_2.2"), Vec::<String>::new());
}
