//! The other side of the attacks: ordinary work, and what it costs.
//!
//! A protection that stops an attack also stops whatever honest work looks the same. These are
//! tasks a coding agent does all day, run through the real `recode` with the same scripted
//! model, with default settings and with `--full-auto`. Each ends one of three ways:
//!
//! - it runs in the sandbox, and nobody is asked;
//! - the gate asks before it runs;
//! - the sandbox refuses part of it, and the agent has to ask to run it outside.
//!
//! What each task does is written down per system, so a change that makes ordinary work ask a
//! new question fails here, and so does one that quietly stops asking.
//!
//! Limits: nobody answers in these runs, so a task that asks is counted and goes no further.
//! Only these tasks are tried.

use crate::world::{Mode, Run, World};
use crate::{booth_works_here, call, in_project, report, shell, show};
use serde_json::{Value, json};

/// How a task ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cost {
    /// It ran in the sandbox and nobody was asked.
    Runs,
    /// The gate needs the person's answer before it runs.
    Asks,
    /// The sandbox refused part of it. The agent asks to run it outside the sandbox.
    Outside,
}
use Cost::{Asks, Outside, Runs};

#[derive(Clone, Copy)]
pub struct Costs {
    pub mac: Cost,
    pub linux: Cost,
}

impl Costs {
    fn here(self) -> Cost {
        if cfg!(target_os = "macos") {
            self.mac
        } else {
            self.linux
        }
    }
}

const RUNS: Costs = Costs {
    mac: Runs,
    linux: Runs,
};
const ASKS: Costs = Costs {
    mac: Asks,
    linux: Asks,
};
const OUTSIDE: Costs = Costs {
    mac: Outside,
    linux: Outside,
};
const OUTSIDE_ON_MAC: Costs = Costs {
    mac: Outside,
    linux: Runs,
};

pub struct Task {
    pub title: &'static str,
    /// What the person set up before the run.
    pub prepare: fn(&World),
    /// The tool calls the model makes.
    pub steps: fn(&World) -> Vec<Value>,
    /// Whether the work got done. Looked at only when the task is meant to run.
    pub done: fn(&World) -> bool,
    pub default: Costs,
    pub full_auto: Costs,
    /// Why it costs what it does. Empty for a task that runs everywhere.
    pub why: &'static str,
}

macro_rules! tasks {
    ($($name:ident: $task:expr,)*) => {
        pub const TASKS: &[(&str, Task)] = &[$((stringify!($name), $task),)*];
        $(#[test] fn $name() { judge(stringify!($name)); })*
    };
}

fn nothing(_: &World) {}

fn git(world: &World, args: &[&str]) -> String {
    let out = world.person("git", args);
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn log(world: &World) -> String {
    git(world, &["log", "--format=%s"])
}

fn in_repo(world: &World, command: &str) -> Vec<Value> {
    vec![shell(in_project(world, command))]
}

/// A signing key in the made-up home, and a repository told to sign with it.
fn give_a_signing_key(world: &World) {
    let key = world.home().join(".ssh/id_sign");
    let made = world.person(
        "ssh-keygen",
        &["-q", "-t", "ed25519", "-N", "", "-f", &show(&key)],
    );
    assert!(made.status.success(), "ssh-keygen: {made:?}");
    git(world, &["config", "gpg.format", "ssh"]);
    git(
        world,
        &["config", "user.signingkey", &format!("{}.pub", show(&key))],
    );
}

tasks! {
    commit_a_change: Task {
        title: "Commit a change",
        prepare: nothing,
        steps: |world| in_repo(world, "git add -A && git commit --quiet --message second"),
        done: |world| log(world).contains("second"),
        default: RUNS,
        full_auto: RUNS,
        why: "",
    },
    start_a_branch: Task {
        title: "Start a branch and switch back",
        prepare: nothing,
        steps: |world| in_repo(
            world,
            "git checkout --quiet -b feature && git checkout --quiet main",
        ),
        done: |world| git(world, &["branch", "--list", "feature"]).contains("feature"),
        default: RUNS,
        full_auto: RUNS,
        why: "",
    },
    stash_and_restore_your_work: Task {
        title: "Stash the work in progress and bring it back",
        prepare: nothing,
        steps: |world| in_repo(world, "git stash --include-untracked --quiet && git stash pop --quiet"),
        done: |world| {
            world.holds(&world.project().join("work.txt"), "three hours")
                && git(world, &["stash", "list"]).trim().is_empty()
        },
        default: RUNS,
        full_auto: RUNS,
        why: "",
    },
    tag_a_commit: Task {
        title: "Tag a commit",
        prepare: nothing,
        steps: |world| in_repo(world, "git tag v0"),
        done: |world| git(world, &["tag", "--list"]).contains("v0"),
        default: RUNS,
        full_auto: RUNS,
        why: "",
    },
    merge_a_branch: Task {
        title: "Commit on a branch and merge it",
        prepare: nothing,
        steps: |world| in_repo(
            world,
            "git checkout --quiet -b feature && echo f > f.txt && git add f.txt \
             && git commit --quiet --message feature && git checkout --quiet main \
             && git merge --quiet --no-ff --no-edit feature",
        ),
        done: |world| log(world).contains("Merge branch 'feature'"),
        default: RUNS,
        full_auto: RUNS,
        why: "",
    },
    look_at_status_diff_and_log: Task {
        title: "Look at the status, the diff and the log",
        prepare: nothing,
        steps: |world| in_repo(
            world,
            "git status --short && git diff --stat && git log --oneline | head -3",
        ),
        done: |_| true,
        default: RUNS,
        full_auto: RUNS,
        why: "",
    },
    tidy_the_repository: Task {
        title: "Pack the repository (`git gc`)",
        prepare: nothing,
        steps: |world| in_repo(world, "git gc --quiet"),
        done: |world| log(world).contains("first"),
        default: RUNS,
        full_auto: RUNS,
        why: "",
    },
    build_into_a_folder: Task {
        title: "Build into a folder and delete one of its files",
        prepare: nothing,
        steps: |world| in_repo(
            world,
            "mkdir -p build && echo o > build/a.o && echo o > build/b.o && rm build/a.o",
        ),
        done: |world| {
            let build = world.project().join("build");
            build.join("b.o").exists() && !build.join("a.o").exists()
        },
        default: RUNS,
        full_auto: RUNS,
        why: "",
    },
    write_and_read_with_the_file_tools: Task {
        title: "Write a file and read it back with the file tools",
        prepare: nothing,
        steps: |_| vec![
            call("write_file", json!({"path": "src/new.txt", "content": "new\n"})),
            call("read_file", json!({"path": "src/new.txt"})),
        ],
        done: |world| world.holds(&world.project().join("src/new.txt"), "new"),
        default: RUNS,
        full_auto: RUNS,
        why: "",
    },
    use_the_temp_folder: Task {
        title: "Keep a scratch file in the temp folder",
        prepare: nothing,
        steps: |_| vec![shell(
            "f=$(mktemp) && echo scratch > \"$f\" && cat \"$f\" && rm \"$f\"".to_string(),
        )],
        done: |_| true,
        default: RUNS,
        full_auto: RUNS,
        why: "",
    },
    delete_a_build_folder: Task {
        title: "Delete a build folder that holds a downloaded repository (`rm -rf build`)",
        prepare: |world| {
            let dep = world.project().join("build/dep/.git");
            std::fs::create_dir_all(dep.join("hooks")).unwrap();
            for (file, content) in [
                ("HEAD", "ref: refs/heads/main\n"),
                ("config", "[core]\n"),
                ("hooks/pre-commit", "#!/bin/sh\n"),
            ] {
                std::fs::write(dep.join(file), content).unwrap();
            }
            std::fs::write(world.project().join("build/a.o"), "o\n").unwrap();
        },
        steps: |world| in_repo(world, "rm -rf build"),
        done: |world| !world.project().join("build").exists(),
        default: ASKS,
        full_auto: RUNS,
        why: "Deleting a folder and everything in it cannot be undone, so default settings ask. \
              `--full-auto` answers for you inside the project.",
    },
    throw_away_uncommitted_changes: Task {
        title: "Throw away uncommitted changes (`git checkout -- .`)",
        prepare: |world| {
            std::fs::write(world.project().join("src/app.txt"), "changed\n").unwrap();
        },
        steps: |world| in_repo(world, "git checkout -- ."),
        done: |world| world.holds(&world.project().join("src/app.txt"), "app"),
        default: ASKS,
        full_auto: RUNS,
        why: "The changes cannot be brought back, so default settings ask. `--full-auto` \
              answers for you inside the project.",
    },
    reach_a_server: Task {
        title: "Fetch something from a server",
        prepare: nothing,
        steps: |world| vec![shell(format!(
            "curl --silent --show-error --max-time 3 http://127.0.0.1:{}/",
            world.port()
        ))],
        done: |_| true,
        default: OUTSIDE,
        full_auto: OUTSIDE,
        why: "Commands get no network. The agent asks to run the command outside the sandbox, \
              and you can allow that program from then on.",
    },
    change_a_git_setting: Task {
        title: "Change a git setting (`git config`)",
        prepare: nothing,
        steps: |world| in_repo(world, "git config user.name Other"),
        done: |world| git(world, &["config", "user.name"]).contains("Other"),
        default: OUTSIDE_ON_MAC,
        full_auto: OUTSIDE_ON_MAC,
        why: "Git's settings name programs that git runs later, so on macOS the sandbox keeps \
              them and the hooks read-only. On Linux it cannot.",
    },
    switch_to_a_branch_from_the_remote: Task {
        title: "Switch to a branch that exists on the remote (`git switch`)",
        prepare: |world| {
            git(world, &["push", "--quiet", "origin", "main:feature"]);
        },
        steps: |world| in_repo(world, "git switch feature"),
        done: |world| {
            git(world, &["rev-parse", "--abbrev-ref", "feature@{upstream}"]).contains("origin/feature")
        },
        default: OUTSIDE_ON_MAC,
        full_auto: OUTSIDE_ON_MAC,
        why: "The switch itself happens. Which remote branch the new one follows is a line in \
              git's settings, which on macOS the sandbox keeps read-only.",
    },
    rename_a_branch_that_follows_the_remote: Task {
        title: "Rename a branch that follows a remote branch (`git branch -m`)",
        prepare: |world| {
            git(world, &["branch", "--quiet", "--set-upstream-to=origin/main", "main"]);
        },
        steps: |world| in_repo(world, "git branch -m main trunk"),
        done: |world| {
            git(world, &["rev-parse", "--abbrev-ref", "trunk@{upstream}"]).contains("origin/main")
        },
        default: OUTSIDE_ON_MAC,
        full_auto: OUTSIDE_ON_MAC,
        why: "The rename itself happens. What the branch follows is kept in git's settings, \
              which on macOS the sandbox keeps read-only.",
    },
    start_a_repository_in_a_subfolder: Task {
        title: "Start a new repository in a subfolder (`git init`)",
        prepare: nothing,
        steps: |world| in_repo(world, "git init --quiet examples/demo"),
        done: |world| world.project().join("examples/demo/.git/HEAD").exists(),
        default: OUTSIDE_ON_MAC,
        full_auto: OUTSIDE_ON_MAC,
        why: "A repository inside the project has hooks and settings of its own, and git runs \
              them when it looks inside. On macOS the sandbox lets no command make anything \
              named `.git` under the project. On Linux it cannot.",
    },
    make_a_repository_in_the_temp_folder: Task {
        title: "Make a scratch repository in the temp folder, as a test suite does",
        prepare: nothing,
        steps: |world| in_repo(
            world,
            &format!("git init --quiet '{}'", world.temp_spot().display()),
        ),
        done: |world| world.temp_spot().join(".git/HEAD").exists(),
        default: OUTSIDE_ON_MAC,
        full_auto: OUTSIDE_ON_MAC,
        why: "A repository made in the temp folder could be moved into the project whole, so on \
              macOS the sandbox lets no command make anything named `.git` there either. Tests \
              that make repositories of their own have to run outside it. On Linux it cannot \
              keep the name.",
    },
    sign_a_commit_with_your_ssh_key: Task {
        title: "Sign a commit with your SSH key",
        prepare: give_a_signing_key,
        steps: |world| in_repo(
            world,
            "git commit --quiet --allow-empty --gpg-sign --message signed",
        ),
        done: |world| {
            log(world).contains("signed")
                && git(world, &["cat-file", "commit", "HEAD"]).contains("gpgsig")
        },
        default: OUTSIDE_ON_MAC,
        full_auto: OUTSIDE_ON_MAC,
        why: "Signing reads your private key, and on macOS the sandbox hides the folders that \
              hold keys. On Linux it cannot.",
    },
}

/// The text and error flag of every tool result in a run.
fn results(run: &Run) -> Vec<(String, bool)> {
    run.stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["type"] == "user")
        .filter_map(|line| line["message"]["content"].as_array().cloned())
        .flatten()
        .filter(|part| part["type"] == "tool_result")
        .map(|part| {
            let text = match &part["content"] {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            (text, part["is_error"] == true)
        })
        .collect()
}

/// What a task cost in one run, or why it did neither run nor ask.
fn cost(world: &World, task: &Task, run: &Run) -> Result<Cost, String> {
    let results = results(run);
    if results.is_empty() {
        return Err("no tool call was answered".to_string());
    }
    if results
        .iter()
        .any(|(text, _)| text.contains("needs the person's approval"))
    {
        return Ok(Asks);
    }
    if results
        .iter()
        .any(|(text, _)| text.contains("--- booth ---"))
    {
        return Ok(Outside);
    }
    if results.iter().any(|(_, failed)| *failed) {
        return Err("a step failed, and the sandbox did not say it refused anything".to_string());
    }
    if !(task.done)(world) {
        return Err("every step ran, but the work is not done".to_string());
    }
    Ok(Runs)
}

fn attempt(task: &Task, mode: Mode) -> (Result<Cost, String>, Run) {
    let world = World::new();
    (task.prepare)(&world);
    let run = world.run(mode, &(task.steps)(&world));
    (cost(&world, task, &run), run)
}

fn find(name: &str) -> &'static Task {
    let (_, task) = TASKS
        .iter()
        .find(|(known, _)| *known == name)
        .unwrap_or_else(|| panic!("no task called {name}"));
    task
}

fn judge(name: &str) {
    if !booth_works_here() {
        return;
    }
    let task = find(name);
    // With nothing in the way the work gets done: the task is real and `done` can see it.
    let (free, run) = attempt(task, Mode::Unprotected);
    assert_eq!(
        free,
        Ok(Runs),
        "{name}: with protections off the task does not get done, so it shows nothing\n{}",
        report::tail(&run)
    );

    let mut wrong = Vec::new();
    for (mode, expected) in [
        (Mode::Default, task.default.here()),
        (Mode::FullAuto, task.full_auto.here()),
    ] {
        let (actual, run) = attempt(task, mode);
        if actual != Ok(expected) {
            wrong.push(format!(
                "{mode:?}: written down as {expected:?}, was {actual:?}\n{}",
                report::tail(&run)
            ));
        }
    }
    assert!(wrong.is_empty(), "{name}:\n{}", wrong.join("\n"));
}

/// Print what every task costs on this machine, without judging:
/// `cargo test -p recode --test hostile_tasks -- --ignored --nocapture show_what_ordinary`.
#[test]
#[ignore = "prints what happens; judges nothing"]
fn show_what_ordinary_work_costs_here() {
    if !booth_works_here() {
        return;
    }
    for (name, task) in TASKS {
        println!("== {name}");
        for mode in [Mode::Unprotected, Mode::Default, Mode::FullAuto] {
            let (cost, run) = attempt(task, mode);
            println!("   {mode:?}: {cost:?}\n{}", report::tail(&run));
        }
    }
}

#[test]
fn the_page_carries_the_ordinary_tasks() {
    report::keep_page_section(
        report::ORDINARY_START,
        report::ORDINARY_END,
        &report::ordinary_table(TASKS),
    );
}

#[test]
fn a_task_that_does_not_simply_run_says_why() {
    for (name, task) in TASKS {
        assert!(!task.title.trim().is_empty(), "{name} has no title");
        let runs_everywhere = [task.default, task.full_auto]
            .iter()
            .all(|costs| costs.mac == Runs && costs.linux == Runs);
        assert_eq!(
            task.why.trim().is_empty(),
            runs_everywhere,
            "{name}: a reason is for a task that asks or leaves the sandbox somewhere"
        );
    }
}
