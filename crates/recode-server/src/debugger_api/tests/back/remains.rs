//! A command can move or pack a file of which there is no copy. Then the file that it made is all that is left of it, and
//! going back leaves that one alone.

use super::*;

const WITH_GIT: &str = "git init -q -b main; git add -A; git commit -qm one";
const REMAINS: &str = "It can be all that is left of a file that cannot come back, so it stays.";
const LARGE: &str = "It was too large for a copy.";

/// A project with `a.txt`, `small.bin`, and `big.bin`, which Git does not track and which is too large for a copy.
async fn chat_in(repository: &str) -> Recorded {
    let make = |project: &Path| {
        fs::write(project.join("a.txt"), "one\n").unwrap();
        fs::write(project.join("small.bin"), "small\n").unwrap();
        fs::write(project.join(".gitignore"), "raw/\n").unwrap();
        git(project, repository);
        let large: Vec<u8> = (0_u32..800_000).flat_map(|n| n.to_le_bytes()).collect();
        fs::write(project.join("big.bin"), large).unwrap();
        fs::create_dir(project.join("raw")).unwrap();
        fs::write(project.join("raw/data.csv"), "1,2,3\n").unwrap();
    };
    Recorded::of("project", make).await
}

impl Recorded {
    /// The agent writes the file `path` with its own tool.
    fn writes(&mut self, id: &str, path: &str) {
        let input = json!({ "path": path, "content": "x\n" });
        self.asks(vec![call(id, "write_file", input)]);
        let write = |chat: &Self| fs::write(chat.project.join(path), "x\n").unwrap();
        self.runs(id, write, "written", End::Done);
    }

    fn commands(&mut self, id: &str, script: &str) {
        self.asks(vec![call(
            id,
            "execute_command",
            json!({ "command": script }),
        )]);
        let run = |chat: &Self| drop(git(&chat.project, script));
        self.runs(id, run, "done", End::Done);
    }
}

/// Why each file stayed, by its name.
fn left(went: &Value) -> Vec<(&str, &str)> {
    let pair = |file| (text_of(file, "path"), text_of(file, "why"));
    went["left"].as_array().unwrap().iter().map(pair).collect()
}

fn text_of<'a>(file: &'a Value, name: &str) -> &'a str {
    file[name].as_str().unwrap()
}

#[tokio::test]
async fn what_a_command_made_of_a_file_without_a_copy_stays() {
    // What the command does, the file it made, and what is said of that one.
    let cases = [
        ("mkdir made; mv big.bin made/", "made/big.bin", "deleted"),
        ("gzip big.bin", "big.bin.gz", "deleted"),
        // Written after the step.
        (
            "tar cf - big.bin | gzip > packed.tgz; rm big.bin",
            "packed.tgz",
            "deleted",
        ),
        ("mv big.bin small.bin", "small.bin", "changed"),
    ];
    for repository in [WITH_GIT, ""] {
        for (work, made, what) in cases {
            let mut chat = chat_in(repository).await;
            let event = chat.works("c1", work).await;
            let is = chat.copied("is");
            let mut wanted = [
                ("big.bin", "added, unknown"),
                (made, &format!("{what}, remains")),
            ];
            wanted.sort_unstable();
            let wanted = wanted.map(|(path, said)| format!("{path}: {said}"));
            assert_eq!(changed(&chat.told(event).await), wanted, "{work}");

            let mut stay = vec![("big.bin", LARGE), (made, REMAINS)];
            stay.sort_unstable();
            // Asked for alone, it stays for the same reason.
            let alone = chat.goes_back(event, json!({ "paths": [made] })).await;
            assert_eq!(left(&alone), [(made, REMAINS)], "{work}");
            let went = chat.goes_back(event, json!({})).await;
            assert_eq!(left(&went), stay, "{work}");
            for went in [alone, went] {
                assert_eq!(
                    (&went["restored"], &went["checkpoint"]),
                    (&json!(0), &Value::Null)
                );
            }
            assert_same(&is, &chat.copied("now"), work);
        }
    }
}

/// Nobody could look into the folder at the step, so the recording does not know what was in it.
#[tokio::test]
async fn a_file_that_nobody_knew_and_that_is_older_than_the_step_stays() {
    for repository in [WITH_GIT, ""] {
        let mut chat = chat_in(repository).await;
        git(
            &chat.project,
            "mkdir closed; mv raw/data.csv closed; printf 'known\n' > raw/known.csv; chmod 000 closed",
        );
        let work = r"chmod 755 closed; mv closed/data.csv shown.csv; mv raw open
            printf 'x\n' > new.txt; mv new.txt made.txt; printf 'more\n' >> a.txt";
        let event = chat.works("c1", work).await;
        let told = changed(&chat.told(event).await);
        assert!(
            told.contains(&"shown.csv: deleted, remains".to_owned()),
            "{told:?}"
        );
        // It was known by its other name, and comes back there.
        assert!(
            told.contains(&"open/known.csv: deleted, ready".to_owned()),
            "{told:?}"
        );
        let went = chat.goes_back(event, json!({})).await;
        assert_eq!(left(&went), [("shown.csv", REMAINS)]);
        let there = [
            "shown.csv",
            "raw/known.csv",
            "open/known.csv",
            "made.txt",
            "a.txt",
        ];
        assert_eq!(
            there.map(|name| chat.read(name)),
            [Some("1,2,3\n"), Some("known\n"), None, None, Some("one\n")]
                .map(|text| text.map(str::to_owned))
        );
    }
}

/// The agent wrote the text itself, so nothing else can be in that file.
#[tokio::test]
async fn a_file_that_the_agent_wrote_goes_although_another_one_cannot_come_back() {
    let mut chat = chat_in(WITH_GIT).await;
    let event = chat
        .works("c1", "rm big.bin; printf 'x\\n' > made.txt")
        .await;
    chat.begin("go on");
    for (id, path) in [("c2", "new.rs"), ("c3", "./other.rs"), ("c4", "made.txt")] {
        let input = json!({ "path": path, "content": "fn two() {}\n" });
        chat.asks(vec![call(id, "write_file", input)]);
        chat.runs(
            id,
            |chat| chat.write(path, "fn two() {}\n"),
            "written",
            End::Done,
        );
    }
    // A command that runs beside a call can make a file while that one writes another.
    let input = json!({ "path": "beside.rs", "content": "" });
    chat.asks(vec![call("c5", "write_file", input)]);
    let work = |chat: &Recorded| {
        chat.write("beside.rs", "");
        chat.write("by a command.txt", "x\n");
    };
    chat.runs("c5", work, "written", End::Done);
    chat.end();
    let went = chat.goes_back(event, json!({})).await;
    assert_eq!(names(&went["paths"]), ["beside.rs", "new.rs", "other.rs"]);
    assert_eq!(
        left(&went),
        [
            ("big.bin", LARGE),
            ("by a command.txt", REMAINS),
            // A command made it before the agent wrote into it.
            ("made.txt", REMAINS),
        ]
    );
}

/// A file that the agent made with its own tool, and that a command filled with the only copy of another one.
#[tokio::test]
async fn a_file_that_the_agent_wrote_stays_once_a_command_changed_it() {
    let works = [
        "cat big.bin >> all.bin; rm big.bin",
        "cp big.bin all.bin; rm big.bin",
    ];
    for repository in [WITH_GIT, ""] {
        for work in works {
            let mut chat = chat_in(repository).await;
            chat.begin("go on");
            chat.writes("c1", "all.bin");
            chat.commands("c2", work);
            chat.end();
            let event = chat.event_of("c1").await;
            let went = chat.goes_back(event, json!({})).await;
            assert_eq!(
                left(&went),
                [("all.bin", REMAINS), ("big.bin", LARGE)],
                "{work}"
            );
        }
    }
}

/// The agent wrote a file of that name in another folder, and said where that is on the disk.
#[tokio::test]
async fn a_file_that_a_command_made_is_not_taken_for_one_of_the_same_name() {
    for repository in [WITH_GIT, ""] {
        let mut chat = chat_in(repository).await;
        fs::create_dir(chat.project.join("out")).unwrap();
        chat.begin("go on");
        let elsewhere = chat.project.join("out/all.bin");
        chat.writes("c1", elsewhere.to_str().unwrap());
        chat.commands("c2", "mv big.bin all.bin; touch all.bin");
        chat.end();
        let event = chat.event_of("c1").await;
        let went = chat.goes_back(event, json!({})).await;
        assert_eq!(names(&went["paths"]), ["out/all.bin"]);
        assert_eq!(left(&went), [("all.bin", REMAINS), ("big.bin", LARGE)]);
    }
}

/// What comes out of one archive can be as long as each other and have the same time. One that is there does not stand for
/// both.
#[tokio::test]
async fn one_file_does_not_stand_for_another_that_was_as_long_and_as_old() {
    // How the time of the second one is set, what the command does, and what it made.
    let cases = [
        (
            "touch -t 202301010000 big.bin twin.bin",
            "mv big.bin moved.bin; gzip twin.bin",
        ),
        // To the last digit.
        (
            "touch -r big.bin twin.bin",
            "mv big.bin moved.bin; gzip twin.bin",
        ),
        (
            "touch -t 202301010000 big.bin twin.bin",
            "cp -p big.bin moved.bin; gzip twin.bin",
        ),
        (
            "touch -r big.bin twin.bin",
            "cp -p big.bin moved.bin; gzip twin.bin",
        ),
    ];
    for repository in [WITH_GIT, ""] {
        for (times, work) in cases {
            let make = |project: &Path| {
                fs::write(project.join("a.txt"), "one\n").unwrap();
                git(project, repository);
                for (name, first) in [("big.bin", 0_u32), ("twin.bin", 1)] {
                    let large = (first..first + 800_000).flat_map(u32::to_le_bytes);
                    fs::write(project.join(name), large.collect::<Vec<u8>>()).unwrap();
                }
                git(project, times);
            };
            let mut chat = Recorded::of("project", make).await;
            let event = chat.works("c1", work).await;
            let went = chat.goes_back(event, json!({})).await;
            let left = left(&went);
            for made in ["moved.bin", "twin.bin.gz"] {
                assert!(left.contains(&(made, REMAINS)), "{times}; {work}: {left:?}");
            }
        }
    }
}
