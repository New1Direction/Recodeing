//! Projects that are not like most: a checkout that shares its repository, a repository in the project, pipes, folders that
//! nobody may open, files with a second name, and names that a program can take for something else.

use super::*;
use std::sync::mpsc;
use std::thread;

impl Recorded {
    /// The group of one branch that did what `script` says, and its id.
    pub(super) async fn branch_does(
        &self,
        event: i64,
        script: &str,
        more: Value,
    ) -> (String, Value) {
        self.agent(&format!("{script}\nsays 'done' 1"));
        let id = self.begins(event, more).await;
        let group = self.ended(&id).await;
        assert_eq!(group["state"], "done", "{group}");
        (id, group)
    }

    /// Brings the branch in, gives the project as it is then to `look`, and takes that back.
    pub(super) async fn there_and_back(&self, id: &str, more: Value, look: impl FnOnce(&Path)) {
        let before = self.copied("before bringing in");
        let (status, brought) = self.brings(id, more).await;
        assert_eq!(status, StatusCode::OK, "{brought}");
        look(&self.project);
        self.undoes_it(&brought).await;
        assert_same(&before, &self.copied("undone"), "undone");
    }

    /// The folders that the branches of the group worked in are gone, also half made ones. That is done beside other work.
    async fn has_no_copies(&self, id: &str) {
        let begun = std::time::Instant::now();
        loop {
            let entries = fs::read_dir(self.folder_of(id)).unwrap().flatten();
            let left: Vec<PathBuf> = entries.map(|entry| entry.path()).collect();
            let Some(left) = left.iter().find(|path| path.is_dir()) else {
                return;
            };
            assert!(begun.elapsed() < PATIENCE, "{}", left.display());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// Every file of the folder and what is in it. Of a Git index only the names and ids: every look at a project may write the
/// times of the files into it.
fn all_of(folder: &Path) -> String {
    git(
        folder,
        "find . -type f ! -path '*/worktrees/*/index' -print0 | sort -z | xargs -0 shasum",
    )
}

#[tokio::test]
async fn a_checkout_that_shares_its_repository_is_left_alone() {
    let make = |project: &Path| {
        let shared = "mkdir shared; cd shared; git init -q -b main; printf 'one\\n' > a.txt; printf 'two\\n' > b.txt
            git add -A; git commit -qm one; git worktree add -q -b side ../project";
        git(project.parent().unwrap(), shared);
        assert!(project.join(".git").is_file());
    };
    let mut chat = Recorded::of("project", make).await;
    let event = chat.works("c1", "printf 'more\\n' > later.txt").await;
    let repository = chat.at("shared/.git");
    let before = all_of(&repository);
    let staged = || git(&chat.project, "git ls-files --stage");
    let index = staged();
    let work = r#"git status --porcelain=v1 --branch > "$marks/status"; printf 'branch\n' > a.txt; rm b.txt
        git add -A; git -c user.name=T -c user.email=t@t commit -qm 'of the branch'; git log --format=%s > "$marks/log""#;
    let (id, group) = chat.branch_does(event, work, json!({})).await;
    assert_eq!(chat.marked("status"), "## recode/fork\n");
    assert_eq!(chat.marked("log"), "of the branch\none\n");
    let files = &group["branches"][0]["files"];
    assert_eq!(files["paths"], json!(["a.txt", "b.txt"]), "{group}");
    let look = |project: &Path| {
        let now = fs::read_to_string(project.join("a.txt")).unwrap();
        assert_eq!(now, "branch\n");
        assert!(!project.join("b.txt").exists());
    };
    chat.there_and_back(&id, json!({}), look).await;
    assert_eq!(staged(), index);
    assert_eq!(all_of(&repository), before);
}

fn with_a_repository_in_it(project: &Path) {
    let files = "git init -q -b main; printf 'one\\n' > a.txt; git add -A; git commit -qm one
        mkdir inner; cd inner; git init -q -b main; printf 'theirs\\n' > in.txt; git add -A; git commit -qm in";
    git(project, files);
}

const IN_IT: &str = r#"ls > "$marks/list"; mkdir -p inner; printf 'branch\n' > inner/in.txt"#;

/// The recording has copies of its files too.
#[tokio::test]
async fn the_files_of_a_repository_in_the_project_come_along_as_they_were() {
    let mut chat = Recorded::of("project", with_a_repository_in_it).await;
    let event = chat
        .works(
            "c1",
            "printf 'later\\n' > inner/in.txt; printf 'more\\n' > later.txt",
        )
        .await;
    let (id, group) = chat
        .branch_does(
            event,
            &format!("cp inner/in.txt \"$marks/was\"; {IN_IT}"),
            json!({}),
        )
        .await;
    assert_eq!(chat.marked("was"), "theirs\n");
    let files = &group["branches"][0]["files"];
    assert_eq!(files["paths"], json!(["inner/in.txt"]), "{group}");
    assert_eq!(files["missing"], json!([]));
    let repository = chat.project.join("inner/.git");
    let before = all_of(&repository);
    let (_, said) = chat.brings(&id, json!({})).await;
    assert_eq!(
        said["error"], "changed_since",
        "the chat changed it later: {said}"
    );
    let look = |project: &Path| {
        let now = fs::read_to_string(project.join("inner/in.txt")).unwrap();
        assert_eq!(now, "branch\n");
    };
    chat.there_and_back(&id, json!({ "anyway": said["anyway"] }), look)
        .await;
    assert_eq!(all_of(&repository), before);
}

/// A snapshot of the project passes it over.
#[tokio::test]
async fn a_repository_in_the_project_stays_behind_by_its_name_when_the_files_are_those_of_now() {
    let mut chat = Recorded::of("project", with_a_repository_in_it).await;
    let event = chat.works("c1", "printf 'more\\n' > later.txt").await;
    let told = chat.get(&format!("/fork/{event}")).await;
    let now = json!({ "left_out": ["inner"], "left_out_count": 1 });
    // The recording has its files, but nobody copies its history.
    assert_eq!(told["files"]["left_out"], json!(["inner/.git"]), "{told}");
    assert_eq!(told["files"]["now"], now, "{told}");
    let (id, group) = chat
        .branch_does(event, IN_IT, json!({ "files": "now" }))
        .await;
    assert_eq!(chat.marked("list"), "a.txt\nlater.txt\n");
    let files = &group["branches"][0]["files"];
    assert_eq!(files["paths"], json!(["inner/in.txt"]), "{group}");
    assert_eq!(files["missing"], json!(["inner"]));
    let inner = chat.project.join("inner");
    let before = all_of(&inner);
    let (status, said) = chat.brings(&id, json!({})).await;
    assert_eq!(
        (status, &said["files"]),
        (StatusCode::CONFLICT, &json!(["inner/in.txt"])),
        "{said}"
    );
    assert_eq!(all_of(&inner), before);
    let look = |project: &Path| {
        let now = fs::read_to_string(project.join("inner/in.txt")).unwrap();
        assert_eq!(now, "branch\n");
    };
    chat.there_and_back(&id, json!({ "anyway": said["anyway"] }), look)
        .await;
    assert_eq!(all_of(&inner), before);
}

/// A submodule is one, which Git lists by its commit.
#[tokio::test]
async fn a_submodule_is_named_and_not_written_over() {
    let make = |project: &Path| {
        let theirs = "mkdir lib; cd lib; git init -q -b main; printf 'theirs\n' > in.txt
            git add -A; git commit -qm in";
        git(project.parent().unwrap(), theirs);
        let own = "git init -q -b main; printf 'one\n' > a.txt
            git -c protocol.file.allow=always submodule --quiet add ../lib sub 2> /dev/null
            git add -A; git commit -qm one";
        git(project, own);
        assert!(project.join("sub/in.txt").is_file());
    };
    let mut chat = Recorded::of("project", make).await;
    let event = chat.works("c1", "printf 'more\n' > later.txt").await;
    let told = chat.get(&format!("/fork/{event}")).await;
    let now = json!({ "left_out": ["sub"], "left_out_count": 1 });
    assert_eq!(told["files"]["left_out"], json!(["sub/.git"]), "{told}");
    assert_eq!(told["files"]["now"], now, "{told}");
    let sub = chat.project.join("sub");
    let before = all_of(&sub);
    for (files, there) in [("then", "in.txt\n"), ("now", "")] {
        let work = r#"mkdir -p sub; ls sub > "$marks/list"; printf 'branch\n' > sub/in.txt"#;
        let more = json!({ "files": files });
        let (id, group) = chat.branch_does(event, work, more).await;
        assert_eq!(chat.marked("list"), there, "{files}");
        let made = &group["branches"][0]["files"];
        assert_eq!(made["paths"], json!(["sub/in.txt"]), "{group}");
        let is_known = files == "then";
        assert_eq!(
            made["missing"],
            if is_known { json!([]) } else { json!(["sub"]) }
        );
        let (status, said) = chat.brings(&id, json!({})).await;
        if is_known {
            assert_eq!(status, StatusCode::OK, "{said}");
            chat.undoes_it(&said).await;
        } else {
            let named = (status, &said["files"]);
            assert_eq!(named, (StatusCode::CONFLICT, &json!(["sub/in.txt"])));
        }
        assert_eq!(all_of(&sub), before, "{files}");
    }
}

/// What a snapshot leaves out for another reason is named as well.
#[tokio::test]
async fn what_stays_behind_of_the_files_of_now_is_named() {
    let make = |project: &Path| {
        let files = "git init -q -b main; printf '*.log\\n' > .gitignore; printf 'one\\n' > a.txt; git add -A; git commit -qm one
            printf 'KEY=1\\n' > .env; printf 'x\\n' > run.log; printf 'new\\n' > new.txt
            dd if=/dev/zero of=large.bin bs=1048576 count=9 2> /dev/null; mkdir shut; printf 'x\\n' > shut/x.txt; chmod 000 shut";
        git(project, files);
    };
    let mut chat = Recorded::of("project", make).await;
    let _open_again = OpenAgain(chat.dir.path().to_path_buf());
    let event = chat.works("c1", "printf 'more\\n' > later.txt").await;
    let told = chat.get(&format!("/fork/{event}")).await;
    let left = json!([".env", "large.bin", "run.log", "shut"]);
    let now = json!({ "left_out": left, "left_out_count": 4 });
    assert_eq!(told["files"]["now"], now, "{told}");
    let work = r#"ls -A > "$marks/list""#;
    let (_, group) = chat
        .branch_does(event, work, json!({ "files": "now" }))
        .await;
    assert_eq!(
        chat.marked("list"),
        ".git\n.gitignore\na.txt\nlater.txt\nnew.txt\n"
    );
    let missing = &group["branches"][0]["files"]["missing"];
    assert_eq!(missing, &json!([".env", "large.bin", "shut"]), "{group}");
}

/// Unblock any stuck FIFO after the test's deadline. The timer must work even if
/// the runtime is blocked. A shell running `sleep` left its child holding both output pipes.
struct Opens {
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Opens {
    fn later(chat: &Recorded) -> Self {
        let folder = chat.dir.path().to_path_buf();
        let (stop, wait) = mpsc::channel();
        let worker = thread::spawn(move || {
            if wait.recv_timeout(Duration::from_secs(40)) == Err(mpsc::RecvTimeoutError::Timeout) {
                let script = r#"find "$0" -type p -exec /bin/sh -c 'exec 3<>"$0"' {} \;"#;
                Command::new("/bin/sh")
                    .args(["-c", script])
                    .arg(folder)
                    .status()
                    .unwrap();
            }
        });
        Self {
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for Opens {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        self.worker.take().unwrap().join().unwrap();
    }
}

#[tokio::test]
async fn pipes_and_sockets_hold_nothing_up() {
    let make = |project: &Path| {
        let files = "git init -q -b main; printf 'one\\n' > a.txt; printf 'two\\n' > b.txt; git add -A; git commit -qm one
            mkfifo pipe";
        git(project, files);
    };
    let mut chat = Recorded::of("project", make).await;
    let _opens = Opens::later(&chat);
    let _listens = std::os::unix::net::UnixListener::bind(chat.project.join("socket")).unwrap();
    let begun = std::time::Instant::now();
    let event = chat.works("c1", "printf 'more\\n' > later.txt").await;
    // One of its own, and one in the place of a file.
    let work =
        "ls > \"$marks/list\"; mkfifo own; rm b.txt; mkfifo b.txt; printf 'branch\\n' > a.txt";
    let (id, group) = chat.branch_does(event, work, json!({})).await;
    assert_eq!(chat.marked("list"), "a.txt\nb.txt\n");
    let files = &group["branches"][0]["files"];
    assert_eq!(files["paths"], json!(["a.txt", "b.txt"]), "{group}");
    let (status, brought) = chat.brings(&id, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{brought}");
    assert!(!chat.project.join("b.txt").exists());
    chat.undoes_it(&brought).await;
    let now = fs::read_to_string(chat.project.join("b.txt")).unwrap();
    assert_eq!(now, "two\n");
    assert!(
        begun.elapsed() < Duration::from_secs(35),
        "it waited for a pipe"
    );
}

/// Lets the folder of the test be deleted.
struct OpenAgain(PathBuf);

impl Drop for OpenAgain {
    fn drop(&mut self) {
        let _ = Command::new("chmod")
            .args(["-R", "u+rwX"])
            .arg(&self.0)
            .status();
    }
}

#[tokio::test]
async fn folders_that_nobody_may_open_are_no_hindrance() {
    let make = |project: &Path| {
        let files = "git init -q -b main; printf 'one\\n' > a.txt; git add -A; git commit -qm one
            mkdir -p shut/in; printf 'x\\n' > shut/in/x.txt; chmod 000 shut";
        git(project, files);
    };
    let mut chat = Recorded::of("project", make).await;
    let _open_again = OpenAgain(chat.dir.path().to_path_buf());
    let event = chat.works("c1", "printf 'more\\n' > later.txt").await;
    let work = "ls > \"$marks/list\"; mkdir -p own/deep; printf 'x\\n' > own/deep/x.txt; chmod 000 own/deep; chmod 500 own
        printf 'branch\\n' > a.txt";
    // Nobody could see what was in one of them, so the person has to say that it may be missing.
    let (status, said) = chat.branches(event, json!({})).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::CONFLICT, &json!("not_exact"))
    );
    assert_eq!(said["gaps"][0]["paths"], json!(["shut/"]), "{said}");
    let (id, group) = chat
        .branch_does(event, work, json!({ "with_gaps": true }))
        .await;
    assert_eq!(chat.marked("list"), "a.txt\n");
    let files = &group["branches"][0]["files"];
    assert_eq!(files["paths"], json!(["a.txt"]), "{group}");
    let (status, brought) = chat.brings(&id, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{brought}");
    let now = fs::read_to_string(chat.project.join("a.txt")).unwrap();
    assert_eq!(now, "branch\n");
    // With the folders in it that it had shut.
    chat.has_no_copies(&id).await;
}

#[tokio::test]
async fn a_file_with_a_second_name_outside_is_not_changed_there() {
    let make = |project: &Path| {
        let files = "printf 'theirs\\n' > ../outside.txt; ln ../outside.txt linked.txt; printf 'one\\n' > a.txt
            git init -q -b main; git add -A; git commit -qm one";
        git(project, files);
    };
    let mut chat = Recorded::of("project", make).await;
    let event = chat.works("c1", "printf 'more\\n' >> a.txt").await;
    let outside = chat.at("outside.txt");
    let is_as_it_was = || assert_eq!(fs::read_to_string(&outside).unwrap(), "theirs\n");
    let (id, _) = chat
        .branch_does(event, "printf 'branch\\n' > linked.txt", json!({}))
        .await;
    is_as_it_was();
    let look = |project: &Path| {
        let now = fs::read_to_string(project.join("linked.txt")).unwrap();
        assert_eq!(now, "branch\n");
        is_as_it_was();
    };
    chat.there_and_back(&id, json!({}), look).await;
    is_as_it_was();
}

#[tokio::test]
async fn a_name_that_looks_like_something_else_is_only_a_name() {
    const NAMES: &[&str] = &[
        "-n",
        "--all",
        ":(exclude)a.txt",
        ":!a.txt",
        "*.txt",
        "[a].txt",
        "two\nlines",
        " around ",
        "\"quoted\"",
        "back\\slash",
        "$(touch ran)",
        "%00",
        // One letter with its accent, and a letter and an accent.
        "caf\u{e9}.txt",
        "re\u{301}sume\u{301}.txt",
    ];
    let make = |project: &Path| {
        fs::create_dir(project.join("--")).unwrap();
        for name in NAMES {
            fs::write(project.join(name), "one\n").unwrap();
            fs::write(project.join("--").join(name.replace('/', "")), "one\n").unwrap();
        }
        git(
            project,
            "printf 'one\\n' > a.txt; git init -q -b main; git add -A; git commit -qm one",
        );
    };
    let mut chat = Recorded::of("project", make).await;
    let was = chat.copied("was");
    let event = chat
        .works(
            "c1",
            "for name in ./*; do test -d \"$name\" || printf 'more\\n' >> \"$name\"; done",
        )
        .await;
    let work = r#"cp -R -p . "$marks/found"; for name in ./* ./--/*; do test -d "$name" || printf 'branch\n' > "$name"; done
        printf 'new\n' > './-new'; printf 'new\n' > './:(top)new'"#;
    let (id, group) = chat.branch_does(event, work, json!({})).await;
    let found = chat.at("marks/found");
    fs::remove_dir_all(found.join(".git")).unwrap();
    assert_same(&was, &found, "the branch began with it");
    let count = 2 * NAMES.len() + 1 + 2;
    assert_eq!(group["branches"][0]["files"]["changed"], count, "{group}");
    let look = |project: &Path| {
        let said = git(
            project,
            "cat ./* ./--/* 2> /dev/null | sort | uniq -c | tr -s ' '",
        );
        assert_eq!(said, format!(" {} branch\n 2 new\n", count - 2));
        // With `a.txt`, the two new ones, `--` and `.git`.
        let names = fs::read_dir(project).unwrap().count();
        assert_eq!(names, NAMES.len() + 1 + 2 + 2);
    };
    // Those that the chat changed as well.
    let (_, said) = chat.brings(&id, json!({})).await;
    let mut both = [NAMES, &["a.txt"]].concat();
    both.sort_unstable();
    assert_eq!(said["files"], json!(both), "{said}");
    chat.there_and_back(&id, json!({ "anyway": said["anyway"] }), look)
        .await;
}

/// How many bytes a path can have, with the zero at its end.
const LONGEST: usize = if cfg!(target_os = "macos") {
    1024
} else {
    4096
};

/// A file in folders so deep that its whole path has `left` bytes less than it can have.
fn with_a_long_path(project: &Path, left: usize) -> PathBuf {
    let mut place = project.to_path_buf();
    let room = |place: &Path| LONGEST - 1 - left - place.as_os_str().len() - 1;
    while room(&place) > 230 {
        place.push("d".repeat(200));
    }
    fs::create_dir_all(&place).unwrap();
    place.push("f".repeat(room(&place)));
    fs::write(&place, "one\n").unwrap();
    git(
        project,
        "git init -q -b main; git add -A; git commit -qm one",
    );
    place.strip_prefix(project).unwrap().to_path_buf()
}

/// The folder of a branch is deeper than the project. The one for its check is a little deeper still, but that is made as a
/// whole, and nobody has to say the whole path.
#[tokio::test]
async fn a_path_that_is_too_long_for_a_copy_is_said() {
    let deeper = |name: &str| "data/branches/bg_0123456789abcdef/".len() + name.len() + 1;
    let (start, check) = (deeper("start"), deeper("1.check"));
    assert!(start < check);
    for left in [0, start - 1, start, check] {
        let mut long = PathBuf::new();
        let make = |project: &Path| long = with_a_long_path(project, left);
        let mut chat = Recorded::of("project", make).await;
        let event = chat.works("c1", "printf 'more\\n' > later.txt").await;
        chat.agent("printf 'branch\\n' > new.txt; says 'done' 1");
        let mut more = json!({});
        if super::check::has_a_sandbox() {
            more["check"] = json!("test -f new.txt");
        }
        let id = chat.begins(event, more).await;
        let group = chat.ended(&id).await;
        let branch = &group["branches"][0];
        if left < start {
            assert_eq!(group["state"], "failed", "{left}: {group}");
            assert_eq!(branch["state"], "failed", "{left}: {group}");
            let said = group["error"].as_str().unwrap();
            assert!(said.contains(long.to_str().unwrap()), "{said}");
            assert!(said.contains("File name too long"), "{said}");
            chat.has_no_copies(&id).await;
            continue;
        }
        assert_eq!(branch["state"], "done", "{left}: {group}");
        if super::check::has_a_sandbox() {
            assert_eq!(branch["verdict"]["state"], "passed", "{left}: {group}");
        }
        chat.has_no_copies(&id).await;
        let look = |project: &Path| {
            assert_eq!(
                fs::read_to_string(project.join("new.txt")).unwrap(),
                "branch\n"
            );
            assert_eq!(fs::read_to_string(project.join(&long)).unwrap(), "one\n");
        };
        chat.there_and_back(&id, json!({}), look).await;
    }
}
