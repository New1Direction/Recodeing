//! Who may open a file once a branch was brought in. `stat` says it.

use super::*;

const WITH_GIT: &str = "git init -q -b main; git add -A; git commit -qm one";

/// Each file is a case: its permission bits as the branch begins, what the branch and then the person do with it, and those
/// that it has afterwards. The branch writes into all of them.
const FILES: [(&str, &str, &str, &str, &str); 10] = [
    ("closed since.txt", "644", "", "chmod 600", "600"),
    ("opened since.txt", "600", "", "chmod 644", "644"),
    // A program that writes a file anew gives it the bits of a new one.
    ("written anew.txt", "600", "again", "", "600"),
    ("closed there.txt", "644", "chmod 600", "", "600"),
    ("opened there.txt", "640", "chmod 666", "", "640"),
    ("usual.txt", "664", "", "", "664"),
    ("runs now", "600", "chmod 755", "", "700"),
    ("runs for the group", "640", "chmod 755", "", "750"),
    ("runs no more", "750", "chmod 644", "", "640"),
    // What a branch wrote does not run as somebody else.
    ("runs as its owner", "4755", "", "", "755"),
];

fn bits(folder: &Path, name: &str) -> String {
    let file = fs::symlink_metadata(folder.join(name)).unwrap();
    format!("{:o}", file.permissions().mode() & 0o7777)
}

fn text(folder: &Path, name: &str) -> String {
    fs::read_to_string(folder.join(name)).unwrap()
}

/// A project with those files, and the step that its branches begin before.
async fn chat_in(repository: &str) -> (Recorded, i64) {
    let make = |project: &Path| {
        fs::write(project.join("both.txt"), "one\n").unwrap();
        for (name, begins, ..) in FILES {
            fs::write(project.join(name), "one\n").unwrap();
            git(project, &format!("chmod {begins} '{name}'"));
        }
        git(project, repository);
    };
    let mut chat = Recorded::of("project", make).await;
    let event = chat.works("c1", "printf 'more\\n' > later.txt").await;
    (chat, event)
}

/// The person closes one file, and a branch opens another one. Nobody can read more of either than before.
#[tokio::test]
async fn a_file_is_not_open_to_more_people_than_before() {
    for repository in [WITH_GIT, ""] {
        let (chat, event) = chat_in(repository).await;
        let mut work = String::from(
            "again() { cp \"$1\" new; chmod 644 new; mv new \"$1\"; }
            printf 'two\\n' > both.txt; printf 'x\\n' > theirs.txt
            printf 'x\\n' > made.txt; chmod 640 made.txt; printf 'x\\n' > private.txt; chmod 600 private.txt
            printf 'x\\n' > program; chmod 4755 program\n",
        );
        for (name, _, does, ..) in FILES {
            work += &format!("printf 'two\\n' >> '{name}'\n");
            if !does.is_empty() {
                work += &format!("{does} '{name}'\n");
            }
        }
        let (id, _) = chat.branch_does(event, &work, json!({})).await;
        for (name, .., since, _) in FILES {
            if !since.is_empty() {
                git(&chat.project, &format!("{since} '{name}'"));
            }
        }
        // The person did the same in one file, and has one by the name of a new one.
        git(
            &chat.project,
            "printf 'two\\n' > both.txt; printf 'mine\\n' > theirs.txt; chmod 600 both.txt theirs.txt",
        );
        let (status, refused) = chat.brings(&id, json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert_eq!(refused["files"], json!(["theirs.txt"]), "{repository:?}");

        let look = |project: &Path| {
            for (name, .., wanted) in FILES {
                assert_eq!(text(project, name), "one\ntwo\n", "{name}, {repository:?}");
                assert_eq!(bits(project, name), wanted, "{name}, {repository:?}");
            }
            for (name, is, wanted) in [
                ("both.txt", "two\n", "600"),
                ("theirs.txt", "x\n", "600"),
                ("made.txt", "x\n", "640"),
                ("private.txt", "x\n", "600"),
                ("program", "x\n", "755"),
            ] {
                assert_eq!(text(project, name), is, "{name}, {repository:?}");
                assert_eq!(bits(project, name), wanted, "{name}, {repository:?}");
            }
        };
        let more = json!({ "anyway": refused["anyway"] });
        chat.there_and_back(&id, more.clone(), look).await;

        // What is already there as the branch has it is left alone, whoever may open it.
        let (_, brought) = chat.brings(&id, more).await;
        let paths = brought["paths"].as_array().unwrap();
        assert_eq!(paths.len(), FILES.len() + 4, "{brought}");
        assert!(!paths.contains(&json!("both.txt")), "{brought}");
    }
}

/// On a disk where the two names are one file, it stays closed by the new one as well.
#[tokio::test]
async fn a_file_that_was_closed_stays_so_by_its_new_spelling() {
    let (chat, event) = chat_in(WITH_GIT).await;
    let work = "mv usual.txt between; mv between Usual.txt; printf 'two\\n' >> Usual.txt";
    let (id, _) = chat.branch_does(event, work, json!({})).await;
    if !chat.project.join("USUAL.TXT").exists() {
        return;
    }
    git(&chat.project, "chmod 600 usual.txt");
    let look = |project: &Path| {
        assert_eq!(text(project, "Usual.txt"), "one\ntwo\n");
        assert_eq!(bits(project, "Usual.txt"), "600");
    };
    chat.there_and_back(&id, json!({}), look).await;
}

/// What the chat did after the step goes back as when nothing but that goes back: with the permissions of that time.
#[tokio::test]
async fn what_goes_back_has_the_permissions_that_it_had() {
    for repository in [WITH_GIT, ""] {
        let (mut chat, _) = chat_in(repository).await;
        let work = "printf 'more\\n' >> 'written anew.txt'; chmod 644 'written anew.txt'
            printf 'more\\n' >> usual.txt; chmod 600 usual.txt; rm 'runs no more'";
        let event = chat.works("c2", work).await;
        let (id, _) = chat
            .branch_does(event, "printf 'two\\n' > both.txt", json!({}))
            .await;
        let look = |project: &Path| {
            for (name, wanted) in [
                ("written anew.txt", "600"),
                ("usual.txt", "664"),
                ("runs no more", "750"),
            ] {
                assert_eq!(text(project, name), "one\n", "{name}, {repository:?}");
                assert_eq!(bits(project, name), wanted, "{name}, {repository:?}");
            }
        };
        chat.there_and_back(&id, json!({ "with_back": true }), look)
            .await;
    }
}
