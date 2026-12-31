//! The files of a moment, written into an empty folder, are compared with a copy that `cp` made at that moment. Other
//! programs compare them: `diff`, `stat` and `git`.

use super::super::back::write_out;
use super::*;
use crate::changes_api::{Moment, act};

/// Every file, link and folder below `folder` with its permission bits, as the system says them.
fn listed(folder: &Path) -> String {
    let stat = match cfg!(target_os = "macos") {
        true => "stat -f '%Mp%Lp %HT %N'",
        false => "stat -c '%04a %F %n'",
    };
    let list = "find . -mindepth 1 ! -type l";
    git(
        folder,
        &format!("{list} -exec {stat} {{}} + | LC_ALL=C sort"),
    )
}

/// Fails unless both folders have the same files, byte for byte, the same links and the same permission bits.
pub(super) fn assert_same(one: &Path, other: &Path, when: &str) {
    let compare = Command::new("diff")
        .args(["-r", "--no-dereference"])
        .args([one, other])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&compare.stdout);
    let error = String::from_utf8_lossy(&compare.stderr);
    assert!(compare.status.success(), "{when}: {said}{error}");
    assert_eq!(listed(one), listed(other), "{when}");
}

impl Recorded {
    /// A copy of the project as it is now, without the repository and without folders that have nothing in them.
    pub(super) fn copied(&self, name: &str) -> PathBuf {
        let to = self.project.parent().unwrap().join(name);
        let made = Command::new("cp")
            .args(["-R", "-p"])
            .args([&self.project, &to])
            .status()
            .unwrap();
        assert!(made.success());
        git(
            &to,
            "rm -rf .git; find . -mindepth 1 -type d -empty -delete",
        );
        to
    }

    /// The files as they were at `event`, in a folder of their own, and the names of those that are not in it.
    pub(super) async fn written_out(&self, event: i64) -> (PathBuf, Vec<String>) {
        let into = self.project.parent().unwrap().join(format!("at {event}"));
        fs::create_dir(&into).unwrap();
        let missing = write_out(&self.state, self.take.as_str(), event, &into).await;
        let missing = missing.unwrap_or_else(|refused| panic!("{refused:?}"));
        for one in &missing {
            eprintln!(
                "not written out: {} ({})",
                one.path.display(),
                one.why.code()
            );
        }
        let names = missing.iter().map(|one| one.path.display().to_string());
        (into, names.collect())
    }

    async fn asks_and_runs(&mut self, id: &str, work: impl FnOnce(&Self)) {
        let command = json!({ "command": format!("sh {id}.sh") });
        self.asks(vec![call(id, "execute_command", command)]);
        self.runs(id, work, "done", End::Done);
    }

    /// Two turns with two calls each run a script, and somebody else runs one in between. At every step the files that
    /// are written out are those that were there.
    async fn proves_every_step(mut self, scripts: [&str; 5]) {
        let [one, two, between, three, four] = scripts;
        let mut copies = Vec::new();
        self.begin("first");
        for (id, script) in [("c1", one), ("c2", two)] {
            copies.push((id, self.copied(&format!("before {id}"))));
            self.asks_and_runs(id, |chat| drop(git(&chat.project, script)))
                .await;
        }
        self.end();
        git(&self.project, between);
        self.begin("second");
        for (id, script) in [("c3", three), ("c4", four)] {
            copies.push((id, self.copied(&format!("before {id}"))));
            self.asks_and_runs(id, |chat| drop(git(&chat.project, script)))
                .await;
        }
        self.end();
        for (id, copy) in copies {
            let event = self.event_of(id).await;
            let (into, missing) = self.written_out(event).await;
            assert_eq!(missing, [""; 0], "before {id}");
            assert_same(&copy, &into, &format!("before {id}"));
        }
    }
}

/// A repository with a few files in folders, a program, a link and a binary file.
const REPOSITORY: &str = r"
    git init -q -b main
    mkdir -p src/deep bin docs
    printf 'one\ntwo\nthree\n' > a.txt
    printf 'to be deleted\n' > b.txt
    printf 'fn one() {}\n' > src/lib.rs
    printf 'deep\n' > src/deep/er.rs
    printf '#!/bin/sh\n' > bin/run; chmod 755 bin/run
    printf 'a\000b\377\r\n\001' > docs/picture.bin
    ln -s ../a.txt docs/link
    git add -A; git commit -qm one";

/// What calls change: files, folders, links, permission bits, and what is staged and committed.
const WORK: [&str; 5] = [
    r"printf 'one\n2\nthree\n' > a.txt; rm b.txt; mkdir -p new/er; printf 'new\n' > new/er/file.txt",
    r"chmod 755 src/lib.rs; ln -sf ../src/lib.rs docs/link; printf 'c\000d' > docs/picture.bin; git add -A",
    r"printf 'by hand\n' > hand.txt; printf 'fn two() {}\n' >> src/lib.rs",
    r"git add -A; git commit -qm two; rm -r new; printf 'back\n' > b.txt; chmod 700 bin/run",
    r"rm -r src; printf 'src is a file now\n' > src; printf 'one\n' > a.txt",
];

#[tokio::test]
async fn a_clean_project_can_be_written_out_at_every_step() {
    let make = |project: &Path| drop(git(project, REPOSITORY));
    let chat = Recorded::of("project", make).await;
    chat.proves_every_step(WORK).await;
}

#[tokio::test]
async fn a_project_with_changes_that_are_not_committed_can_be_written_out_at_every_step() {
    let make = |project: &Path| {
        git(project, REPOSITORY);
        git(
            project,
            r"printf 'staged\n' > a.txt; git add a.txt; printf 'and more\n' >> a.txt
              printf 'only staged\n' > staged.txt; git add staged.txt
              rm src/deep/er.rs; git rm -q --cached docs/picture.bin
              printf 'not tracked\n' > untracked.txt; chmod 640 untracked.txt
              printf '#!/bin/sh\n' > tool; chmod 750 tool; ln -s /nowhere broken; chmod 600 docs/picture.bin",
        );
    };
    let chat = Recorded::of("project", make).await;
    chat.proves_every_step(WORK).await;
}

#[tokio::test]
async fn files_with_odd_names_can_be_written_out_at_every_step() {
    let make = |project: &Path| {
        git(project, REPOSITORY);
        let odd = r#"printf 'space\n' > 'with a space'; printf 'quote\n' > 'say "it"'; mkdir 'fo lder'
            printf 'line\n' > "$(printf 'fo lder/two\nlines')"; printf 'umlaut\n' > 'größe ☃'
            printf 'back\n' > 'back\slash'; printf 'tab\n' > "$(printf 'a\tb')"; printf 'star\n' > '*'
            printf 'dash\n' > './-n'; printf 'colon\n' > ':(top)x'; printf 'lead\n' > ' first'"#;
        git(project, odd);
        git(project, "git add -A; git commit -qm odd");
    };
    let chat = Recorded::of("project", make).await;
    let work = [
        r#"printf 'more\n' >> 'with a space'; printf 'more\n' >> "$(printf 'fo lder/two\nlines')""#,
        r#"rm 'say "it"'; printf 'new\n' > "$(printf 'new\nname "x" \\ y')"; printf 'more\n' >> ' first'"#,
        r"printf 'more\n' >> '*'; printf 'more\n' >> ':(top)x'",
        r"rm 'größe ☃' './-n'; printf 'more\n' >> 'back\slash'",
        r#"rm -r 'fo lder'; printf 'more\n' >> "$(printf 'a\tb')""#,
    ];
    chat.proves_every_step(work).await;
}

#[tokio::test]
async fn a_folder_of_a_repository_can_be_written_out_at_every_step() {
    let make = |project: &Path| {
        let top = project.parent().unwrap();
        git(
            top,
            "git init -q -b main; printf 'above\\n' > above.txt; printf 'data\\n' > .gitignore",
        );
        let files = REPOSITORY.replace("git init -q -b main", "");
        git(project, &files);
    };
    let chat = Recorded::of("project", make).await;
    chat.proves_every_step(WORK).await;
}

#[tokio::test]
async fn a_folder_without_a_repository_can_be_written_out_at_every_step() {
    let without_git = |script: &str| {
        let lines = script.lines().flat_map(|line| line.split("; "));
        let others = lines.filter(|part| !part.trim_start().starts_with("git "));
        others.collect::<Vec<_>>().join("\n")
    };
    let make = |project: &Path| drop(git(project, &without_git(REPOSITORY)));
    let chat = Recorded::of("project", make).await;
    let work = WORK.map(without_git);
    let work = work.each_ref().map(String::as_str);
    chat.proves_every_step(work).await;
}

#[tokio::test]
async fn files_that_git_converts_can_be_written_out_at_every_step() {
    let make = |project: &Path| {
        let files = r"
            git init -q -b main
            printf '*.txt eol=crlf\n*.id ident\n*.wide working-tree-encoding=UTF-16LE eol=lf text\n' > .gitattributes
            printf 'one\r\ntwo\r\n' > a.txt; printf 'mine\r\n' > b.txt; printf 'three\r\n' > c.txt
            printf '$Id$\n' > v.id; printf 'w\000i\000\n\000' > w.wide; printf 'x\r\n' > 'odd  name.txt'
            printf 'y\r\n' > ' first.txt'; mkdir sub; printf 'z\r\n' > sub/z.txt
            git add -A; git commit -qm one; rm a.txt c.txt v.id; git checkout -q .
            printf 'line ends of its own\n' > b.txt; git add b.txt";
        git(project, files);
    };
    let chat = Recorded::of("project", make).await;
    let work = [
        r"printf 'one\r\n2\r\n' > a.txt; printf '2\r\n' >> 'odd  name.txt'; printf '2\r\n' >> ' first.txt'",
        r"rm c.txt; printf 'changed\n' > v.id; printf 'x\000\n\000' > w.wide",
        r"printf 'by hand\r\n' >> sub/z.txt",
        r"git add -A; git commit -qm two; printf 'more\r\n' >> sub/z.txt",
        r"rm -r sub; rm b.txt; printf 'last\r\n' > c.txt",
    ];
    chat.proves_every_step(work).await;
}

/// Git only knows of a file whether it can be run. Which other permission bits files have is a setting of the person.
/// In a process of its own for each, because a process has only one.
#[test]
fn the_same_holds_for_people_whose_files_are_more_open_or_private() {
    let names = [
        "a_clean_project_can_be_written_out_at_every_step",
        "files_that_git_converts_can_be_written_out_at_every_step",
    ];
    let names = names.map(|name| format!("debugger_api::tests::moment::{name}"));
    for umask in ["002", "077"] {
        let run = Command::new("sh")
            .args(["-c", "umask \"$0\" && exec \"$@\"", umask])
            .arg(std::env::current_exe().unwrap())
            .arg("--exact")
            .args(&names)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&run.stdout);
        assert!(said.contains("2 passed"), "umask {umask}: {said}");
    }
}

/// The project names a program that Git is to run for some files. It leaves a trace when it runs.
#[tokio::test]
async fn a_program_that_a_filter_names_is_never_started() {
    let make = |project: &Path| {
        let files = r"
            git init -q -b main; printf '*.big filter=up\n' > .gitattributes
            printf 'one\n' > one.big; printf 'two\n' > two.big; printf 'a\n' > a.txt
            touch -t 202601010000 one.big two.big a.txt .gitattributes
            git config filter.up.clean 'touch ../ran; tr a-z A-Z'
            git config filter.up.smudge 'touch ../ran; tr A-Z a-z'
            git config filter.up.required true
            git add -A; git commit -qm one; test ONE = $(git cat-file blob HEAD:one.big); rm ../ran";
        git(project, files);
    };
    let mut chat = Recorded::of("project", make).await;
    let was = chat.copied("was");
    let first = chat.works("c1", "printf 'b\\n' > a.txt").await;
    let second = chat.works("c2", "printf 'more\\n' >> one.big").await;
    // Only a copy tells what was in the file that was changed.
    let (into, missing) = chat.written_out(first).await;
    assert_eq!(missing, ["one.big"]);
    fs::write(into.join("one.big"), "one\n").unwrap();
    assert_same(&was, &into, "with the file that is missing");
    let told = chat.get(&format!("/moment/{first}")).await;
    assert_eq!(told["gaps"][0]["paths"], json!(["one.big"]), "{told}");
    let said = chat
        .get(&format!("/moment/{first}/file?path=one.big"))
        .await;
    assert_eq!(
        (&said["unknown"], &said["file"]),
        (&json!("filtered"), &Value::Null)
    );
    for (event, left) in [(first, json!("one.big")), (second, Value::Null)] {
        let address = format!("/api/debugger/threads/{}/moment/{event}/restore", chat.take);
        let (status, went) = chat.posts(&address, &json!({})).await;
        assert_eq!(
            (status, &went["left"][0]["path"]),
            (StatusCode::OK, &left),
            "{went}"
        );
    }
    assert_same(&was, &chat.copied("now"), "after going back");
    assert!(
        !was.parent().unwrap().join("ran").exists(),
        "it was started"
    );
}

/// Another repository in the project, and files that the person keeps out of the folder.
#[tokio::test]
async fn files_of_a_repository_inside_are_there_and_those_left_out_are_not() {
    let make = |project: &Path| {
        git(project, REPOSITORY);
        let more = r"
            mkdir inner; cd inner; git init -q -b main; printf 'inner\n' > i.txt; git add -A; git commit -qm i; cd ..
            git add inner 2> /dev/null; git commit -qm two
            git update-index --skip-worktree src/lib.rs src/deep/er.rs; rm src/lib.rs";
        git(project, more);
    };
    let mut chat = Recorded::of("project", make).await;
    let copy = chat.copied("copy");
    fs::remove_dir_all(copy.join("inner/.git")).unwrap();
    let event = chat.works("c1", "printf 'x\\n' > a.txt; rm b.txt").await;
    let (into, missing) = chat.written_out(event).await;
    assert_eq!(missing, [""; 0]);
    assert_same(&copy, &into, "without what makes it a repository");
}

/// Several branches can be made at once, and another dashboard can have the same project open.
#[tokio::test]
async fn moments_that_are_written_out_at_the_same_time_are_not_mixed_up() {
    let mut chat = Recorded::new().await;
    let mut steps = Vec::new();
    for step in ["1", "2", "3", "4"] {
        let copy = chat.copied(step);
        let event = chat
            .works(step, &format!("printf '{step}\\n' > a.txt"))
            .await;
        steps.push((event, copy));
    }
    let chat = &chat;
    let all = steps.iter().map(|(event, _)| chat.written_out(*event));
    let all = futures_util::future::join_all(all).await;
    for ((event, copy), (into, missing)) in steps.iter().zip(all) {
        assert_eq!(missing, [""; 0]);
        assert_same(copy, &into, &format!("before {event}"));
    }
}

/// The folder has to be empty, and is empty again when something cannot be written.
#[tokio::test]
async fn a_moment_is_only_written_into_an_empty_folder() {
    let mut chat = Recorded::new().await;
    let event = chat.works("c1", "rm b.txt").await;
    let into = chat.project.parent().unwrap().join("into");
    fs::create_dir(&into).unwrap();
    fs::write(into.join("a.txt"), "mine\n").unwrap();
    let refused = write_out(&chat.state, chat.take.as_str(), event, &into).await;
    let (_, said) = refused.unwrap_err();
    assert!(
        said["message"].as_str().unwrap().contains("not empty"),
        "{said}"
    );
    assert_eq!(listed(&into).lines().count(), 1, "nothing was added");

    fs::remove_file(into.join("a.txt")).unwrap();
    let mut writes = 0;
    act(move |moment, _| {
        writes += usize::from(moment == Moment::Writing);
        let is_full = moment == Moment::Writing && writes == 2;
        match is_full {
            true => Err(std::io::Error::other("no space")),
            false => Ok(()),
        }
    });
    let refused = write_out(&chat.state, chat.take.as_str(), event, &into).await;
    let (_, said) = refused.unwrap_err();
    assert!(
        said["message"].as_str().unwrap().contains("no space"),
        "{said}"
    );
    assert_eq!(listed(&into), "", "nothing stays");
}
