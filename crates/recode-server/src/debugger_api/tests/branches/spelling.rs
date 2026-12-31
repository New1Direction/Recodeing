//! Names that change only in upper and lower case, or in how an accent is written. On a Mac the old and the new one are the
//! same file. Where they are two, all of this holds as well.

use super::*;

const WITH_GIT: &str = "git init -q -b main; git add -A; git commit -qm one";
const ONE: &str = "caf\u{e9}.txt";
const TWO: &str = "cafe\u{301}.txt";

/// A project with `a.txt`, `src/lib.rs`, `src/deep/more.rs` and `src/kept.o`, which Git ignores.
async fn chat_in(after: &str) -> (Recorded, i64) {
    let make = |project: &Path| {
        fs::create_dir_all(project.join("src/deep")).unwrap();
        for (name, text) in [
            ("a.txt", "one\n"),
            ("src/lib.rs", "lib\n"),
            ("src/deep/more.rs", "more\n"),
            ("src/kept.o", "made\n"),
            (".gitignore", "*.o\n"),
        ] {
            fs::write(project.join(name), text).unwrap();
        }
        git(project, after);
    };
    let mut chat = Recorded::of("project", make).await;
    let event = chat.works("c1", "printf 'more\\n' > later.txt").await;
    (chat, event)
}

/// Every file by its name, but for the repository and what the chat changed itself.
fn names(folder: &Path) -> Vec<String> {
    let all = git(folder, "find . -name '.gi[t]' -prune -o -type f -print");
    let all = all.lines().map(|name| name.trim_start_matches("./"));
    let mut names: Vec<String> = all
        .filter(|name| *name != "later.txt")
        .map(String::from)
        .collect();
    names.sort();
    names
}

fn is_one_name(folder: &Path) -> bool {
    folder.join("A.TXT").exists()
}

fn read(folder: &Path, name: &str) -> String {
    fs::read_to_string(folder.join(name)).unwrap()
}

const RENAMES: &str = "mv a.txt between; mv between A.txt; mv src between; mv between Src";
const RENAMED: [&str; 5] = [
    ".gitignore",
    "A.txt",
    "Src/deep/more.rs",
    "Src/kept.o",
    "Src/lib.rs",
];

#[tokio::test]
async fn a_new_spelling_is_brought_in_and_goes_back() {
    for repository in [WITH_GIT, ""] {
        for (files, edits) in [
            ("then", ""),
            (
                "then",
                "printf 'branch\\n' >> A.txt; printf 'branch\\n' >> Src/lib.rs",
            ),
            ("now", "printf 'branch\\n' >> A.txt"),
        ] {
            let (chat, event) = chat_in(repository).await;
            let mut more = json!({ "files": files });
            if super::check::has_a_sandbox() {
                more["check"] =
                    json!("ls | grep -x A.txt && ls | grep -x Src && ls Src | grep -x lib.rs");
            }
            let (id, group) = chat
                .branch_does(event, &format!("{RENAMES}; {edits}"), more)
                .await;
            let branch = &group["branches"][0];
            if super::check::has_a_sandbox() {
                assert_eq!(branch["verdict"]["state"], "passed", "{group}");
            }
            let mut changed = vec!["A.txt", "Src/deep/more.rs", "Src/lib.rs"];
            changed.extend(["a.txt", "src/deep/more.rs", "src/lib.rs"]);
            assert_eq!(branch["files"]["paths"], json!(changed), "{group}");
            let (_, told) = chat.of_branch(&id, "1/apply").await;
            let states = told["files"].as_array().unwrap().iter();
            let states: Vec<&Value> = states.map(|file| &file["state"]).collect();
            assert_eq!(states, vec!["ready"; changed.len()], "{told}");
            let is_one = is_one_name(&chat.project);
            let look = |project: &Path| {
                let mut wanted = RENAMED.map(String::from).to_vec();
                if !is_one {
                    // What is ignored stays in the old folder.
                    wanted[3] = "src/kept.o".to_owned();
                    wanted.sort();
                }
                assert_eq!(names(project), wanted, "{files} {edits}");
                let text = if edits.is_empty() {
                    "one\n"
                } else {
                    "one\nbranch\n"
                };
                assert_eq!(read(project, "A.txt"), text);
            };
            chat.there_and_back(&id, json!({}), look).await;
        }
    }
}

/// What a `.gitignore` names is not in a branch, and bringing the branch in leaves it alone. That holds as well in a
/// folder without a repository, of which the recording has every file.
#[tokio::test]
async fn a_folder_that_gets_another_name_leaves_there_what_is_ignored() {
    for repository in [WITH_GIT, ""] {
        for files in ["then", "now"] {
            let (chat, event) = chat_in(repository).await;
            let more = json!({ "files": files });
            let (id, group) = chat.branch_does(event, "ls src; mv src lib", more).await;
            let changed = [
                "lib/deep/more.rs",
                "lib/lib.rs",
                "src/deep/more.rs",
                "src/lib.rs",
            ];
            let branch = &group["branches"][0];
            assert_eq!(branch["files"]["paths"], json!(changed), "{group}");
            let look = |project: &Path| {
                let wanted = [
                    ".gitignore",
                    "a.txt",
                    "lib/deep/more.rs",
                    "lib/lib.rs",
                    "src/kept.o",
                ];
                assert_eq!(names(project), wanted, "{repository:?}, {files}");
                assert_eq!(read(project, "src/kept.o"), "made\n");
            };
            chat.there_and_back(&id, json!({}), look).await;
        }
    }
}

/// The branch says anew what is ignored, and so does the person meanwhile. No file of the person's goes for that, and
/// none is replaced.
#[tokio::test]
async fn a_new_gitignore_takes_no_file_of_the_project_with_it() {
    use std::os::unix::fs::PermissionsExt as _;
    for repository in [WITH_GIT, ""] {
        let after =
            format!("printf 'mine\\n' > notes.txt; {repository}\nchmod 600 notes.txt a.txt");
        let (chat, event) = chat_in(&after).await;
        let work = "printf 'notes.txt\\n' >> .gitignore; printf 'branch\\n' >> a.txt; printf 'x\\n' > made.txt";
        let (id, group) = chat.branch_does(event, work, json!({})).await;
        let changed = [".gitignore", "a.txt", "made.txt"];
        let files = &group["branches"][0]["files"]["paths"];
        assert_eq!(files, &json!(changed), "{group}");
        let look = |project: &Path| {
            assert_eq!(read(project, "notes.txt"), "mine\n", "{repository:?}");
            assert_eq!(read(project, ".gitignore"), "*.o\nnotes.txt\n");
            assert_eq!(read(project, "a.txt"), "one\nbranch\n");
            for name in ["notes.txt", "a.txt"] {
                let mode = fs::metadata(project.join(name)).unwrap().permissions();
                assert_eq!(mode.mode() & 0o777, 0o600, "{name}, {repository:?}");
            }
        };
        chat.there_and_back(&id, json!({}), look).await;

        // Now there is a file of the person's by the name of one that the branch made, and Git ignores it.
        chat.write("made.txt", "mine as well\n");
        git(&chat.project, "printf 'made.txt\\n' >> .gitignore");
        for (asked, named) in [
            (json!({}), json!([".gitignore", "made.txt"])),
            (json!({ "paths": ["made.txt"] }), json!(["made.txt"])),
        ] {
            let (status, said) = chat.brings(&id, asked).await;
            assert_eq!(status, StatusCode::CONFLICT, "{said}");
            assert_eq!(said["files"], named, "{repository:?}: {said}");
        }
        assert_eq!(read(&chat.project, "made.txt"), "mine as well\n");
        assert_eq!(read(&chat.project, "a.txt"), "one\n");
    }
}

#[tokio::test]
async fn an_accent_that_is_written_in_another_way_is_no_second_file() {
    for repository in [WITH_GIT, ""] {
        for (was, script) in [
            (
                ONE,
                format!("mv {ONE} between; mv between {TWO}; printf 'branch\\n' >> {TWO}"),
            ),
            (
                TWO,
                format!("mv {TWO} between; mv between {ONE}; printf 'branch\\n' >> {ONE}"),
            ),
            (TWO, format!("printf 'branch\\n' >> {TWO}")),
        ] {
            let after = format!("printf 'one\\n' > {was}; {repository}");
            let (chat, event) = chat_in(&after).await;
            let (id, group) = chat.branch_does(event, &script, json!({})).await;
            let is = if script.contains("mv") {
                if was == ONE { TWO } else { ONE }
            } else {
                was
            };
            let mut changed = vec![is];
            if is != was {
                changed.push(was);
                changed.sort_unstable();
            }
            let files = &group["branches"][0]["files"];
            assert_eq!(files["paths"], json!(changed), "{group}");
            let look = |project: &Path| {
                assert_eq!(read(project, is), "one\nbranch\n");
                assert!(
                    names(project).contains(&is.to_owned()),
                    "{:?}",
                    names(project)
                );
            };
            chat.there_and_back(&id, json!({}), look).await;
        }
    }
}

#[tokio::test]
async fn an_edit_since_is_found_by_the_old_name() {
    let (chat, event) = chat_in(WITH_GIT).await;
    let work = format!("{RENAMES}; printf 'branch\\n' >> A.txt");
    let (id, _) = chat.branch_does(event, &work, json!({})).await;
    chat.write("a.txt", "mine\n");
    let is_one = is_one_name(&chat.project);
    // One of the two names stands for both.
    for asked in [json!({}), json!({ "paths": ["A.txt"] })] {
        let before = chat.copied("before");
        let (status, said) = chat.brings(&id, asked.clone()).await;
        if !is_one && asked["paths"].is_array() {
            assert_eq!(
                status,
                StatusCode::OK,
                "there it is a file of its own: {said}"
            );
            chat.undoes_it(&said).await;
        } else {
            assert_eq!(status, StatusCode::CONFLICT, "{said}");
            assert_eq!(said["files"], json!(["a.txt"]), "{asked}");
            let mut anyway = asked.clone();
            anyway["anyway"] = said["anyway"].clone();
            let look = |project: &Path| {
                assert_eq!(read(project, "A.txt"), "one\nbranch\n");
                assert!(names(project).contains(&"A.txt".to_owned()));
                assert!(!names(project).contains(&"a.txt".to_owned()));
            };
            chat.there_and_back(&id, anyway, look).await;
        }
        assert_same(&before, &chat.copied("after"), "nothing is left of it");
        for copy in ["before", "after", "before bringing in", "undone"] {
            let _ = fs::remove_dir_all(chat.at(copy));
        }
    }
}

/// The person did the same, so there is nothing to ask.
#[tokio::test]
async fn who_gave_it_the_same_name_is_not_asked() {
    let (chat, event) = chat_in(WITH_GIT).await;
    let work = format!("{RENAMES}; printf 'branch\\n' >> A.txt");
    let (id, _) = chat.branch_does(event, &work, json!({})).await;
    if !is_one_name(&chat.project) {
        return;
    }
    git(&chat.project, RENAMES);
    let look = |project: &Path| {
        assert_eq!(names(project), RENAMED);
        assert_eq!(read(project, "A.txt"), "one\nbranch\n");
    };
    chat.there_and_back(&id, json!({}), look).await;
}

/// The two never had to do with each other.
#[tokio::test]
async fn a_new_file_does_not_take_the_place_of_one_with_almost_its_name() {
    let (chat, event) = chat_in(WITH_GIT).await;
    let work = "printf 'branch\\n' > Notes.txt";
    let (id, _) = chat.branch_does(event, work, json!({})).await;
    chat.write("notes.txt", "mine\n");
    let (status, said) = chat.brings(&id, json!({})).await;
    if !is_one_name(&chat.project) {
        assert_eq!(status, StatusCode::OK, "{said}");
        return;
    }
    assert_eq!(status, StatusCode::CONFLICT, "{said}");
    assert_eq!(said["files"], json!(["Notes.txt"]));
    assert_eq!(read(&chat.project, "notes.txt"), "mine\n");
    let look = |project: &Path| {
        assert_eq!(read(project, "notes.txt"), "branch\n");
        assert!(
            names(project).contains(&"notes.txt".to_owned()),
            "the person's name stays"
        );
    };
    let anyway = json!({ "anyway": said["anyway"] });
    chat.there_and_back(&id, anyway, look).await;
}

/// Somebody added both where they are two files. Here Git shows the same one twice.
#[tokio::test]
async fn a_repository_with_two_spellings_of_one_name_can_have_branches() {
    let both = "git init -q -b main; git add -A; id=$(git hash-object -w a.txt)
        git -c core.ignorecase=false update-index --add --cacheinfo 100644,$id,A.txt; git commit -qm one";
    for files in ["then", "now"] {
        let (chat, event) = chat_in(both).await;
        if !is_one_name(&chat.project) {
            return;
        }
        let work = "printf 'branch\\n' >> a.txt";
        let (id, group) = chat
            .branch_does(event, work, json!({ "files": files }))
            .await;
        let paths = &group["branches"][0]["files"]["paths"];
        let paths: Vec<&str> = paths
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(paths == ["a.txt"] || paths == ["A.txt", "a.txt"], "{group}");
        let was = names(&chat.project);
        let look = |project: &Path| {
            assert_eq!(read(project, "a.txt"), "one\nbranch\n");
            assert_eq!(names(project), was);
        };
        chat.there_and_back(&id, json!({}), look).await;
    }
}
