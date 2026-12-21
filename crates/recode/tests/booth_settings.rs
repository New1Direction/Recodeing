//! The booth settings a run chooses reach the sandbox: `--booth-network`, `booth.network`,
//! `booth.writable` and `booth.protect_git_dir`.
//!
//! These run the real booth, with this build of `recode` as its launcher, and skip on a host
//! that cannot confine commands. No test leaves this machine: the DNS lookups go to a small
//! resolver the test runs on 127.0.0.1.

use std::fs;
use std::net::UdpSocket;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// What the lookup command prints when the resolver answered it.
const ANSWERED: &str = "LOOKUP-ANSWERED";

/// Whether this host's booth confines writes and can turn the network off.
fn booth_works_here() -> bool {
    let works = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny);
    if !works {
        eprintln!("skipped: this host cannot confine commands");
    }
    works
}

/// A DNS resolver on 127.0.0.1 that answers every query with 127.0.0.1, and counts them.
struct LocalResolver {
    port: u16,
    queries: Arc<AtomicUsize>,
}

impl LocalResolver {
    fn start() -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let queries = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&queries);
        std::thread::spawn(move || {
            let mut buf = [0_u8; 512];
            while let Ok((len, peer)) = socket.recv_from(&mut buf) {
                if len < 12 {
                    continue;
                }
                counted.fetch_add(1, Ordering::SeqCst);
                // Same id, "response, recursion available, no error", one question, one answer.
                let mut reply = vec![buf[0], buf[1], 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0];
                reply.extend_from_slice(&buf[12..len]);
                // The answer points at the question's name: A, IN, 60 s, 127.0.0.1.
                reply.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 127, 0, 0, 1]);
                let _ = socket.send_to(&reply, peer);
            }
        });
        Self { port, queries }
    }

    fn queries(&self) -> usize {
        self.queries.load(Ordering::SeqCst)
    }

    /// A shell command that looks up `example.test` with this resolver over bash's UDP device
    /// and prints [`ANSWERED`] only when the answer (127.0.0.1) came back.
    fn lookup_command(&self) -> String {
        let query = r"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x04test\x00\x00\x01\x00\x01";
        format!(
            "answer=$( (exec 3<>/dev/udp/127.0.0.1/{port} && printf '{query}' >&3 && \
             dd bs=512 count=1 <&3 2>/dev/null) | od -An -tx1 | tr -d ' \\n'); \
             case $answer in 12348180*7f000001) echo {ANSWERED} ;; \
             *) echo \"LOOKUP-UNANSWERED $answer\" ;; esac",
            port = self.port
        )
    }
}

/// A project folder and a `recode` home inside one temp folder.
struct Fixture {
    temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("project")).unwrap();
        Self { temp }
    }

    fn home(&self) -> &Path {
        self.temp.path()
    }

    fn project(&self) -> std::path::PathBuf {
        self.temp.path().join("project")
    }

    /// Write the person's own settings file.
    fn user_settings(&self, json: &serde_json::Value) {
        let config = self.home().join("recode-home/config");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("settings.json"), json.to_string()).unwrap();
    }

    /// Run `recode` with a mock model that runs `command` once, with these extra flags.
    fn run_command(&self, command: &str, flags: &[&str]) -> Output {
        let script = self.home().join("script.json");
        let mock = serde_json::json!({
            "format": "recode-mock@v1",
            "steps": [
                {"tool_calls": [{"name": "execute_command", "input": {"command": command}}]},
                {"text": "Finished."}
            ]
        });
        fs::write(&script, mock.to_string()).unwrap();
        // `--full-auto` chooses its own gate and refuses another.
        let gate: &[&str] = if flags.contains(&"--full-auto") {
            &[]
        } else {
            &["--gate", "free"]
        };
        Command::new(env!("CARGO_BIN_EXE_recode"))
            .args(gate)
            .args(flags)
            .args([
                "--mock",
                script.to_str().unwrap(),
                "--stream-json",
                "-p",
                "run it",
            ])
            .current_dir(self.project())
            .env_clear()
            .env("HOME", self.home())
            .env("RECODE_HOME", self.home().join("recode-home"))
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap()
    }
}

/// What the command printed: the text of the tool results in the stream, not the stream itself,
/// which also echoes the command.
fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["type"] == "user")
        .filter_map(|event| event["message"]["content"].as_array().cloned())
        .flatten()
        .filter(|block| block["type"] == "tool_result")
        .filter_map(|block| block["content"].as_str().map(str::to_string))
        .collect::<Vec<_>>()
        .join("\n")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn the_default_booth_network_blocks_a_dns_lookup() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let resolver = LocalResolver::start();
    let output = fx.run_command(&resolver.lookup_command(), &["--booth", "required"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!stdout(&output).contains(ANSWERED), "{}", stdout(&output));
    assert_eq!(resolver.queries(), 0, "no query left the booth");
}

#[test]
fn booth_network_allow_permits_a_dns_lookup() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let resolver = LocalResolver::start();
    let output = fx.run_command(
        &resolver.lookup_command(),
        &["--booth", "required", "--booth-network", "allow"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains(ANSWERED), "{}", stdout(&output));
    assert_eq!(resolver.queries(), 1);
    assert!(
        stderr(&output).contains("command sandbox: required (flag), network allow (flag)"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn booth_network_from_the_persons_settings_reaches_the_booth_and_the_flag_wins() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    fx.user_settings(&serde_json::json!({"booth": {"network": "allow"}}));
    let resolver = LocalResolver::start();

    let from_settings = fx.run_command(&resolver.lookup_command(), &["--booth", "required"]);
    assert!(from_settings.status.success(), "{}", stderr(&from_settings));
    assert!(
        stdout(&from_settings).contains(ANSWERED),
        "{}",
        stdout(&from_settings)
    );
    assert!(
        stderr(&from_settings).contains("network allow (your settings)"),
        "{}",
        stderr(&from_settings)
    );
    assert_eq!(resolver.queries(), 1);

    let flag_deny = fx.run_command(
        &resolver.lookup_command(),
        &["--booth", "required", "--booth-network", "deny"],
    );
    assert!(flag_deny.status.success(), "{}", stderr(&flag_deny));
    assert!(
        !stdout(&flag_deny).contains(ANSWERED),
        "{}",
        stdout(&flag_deny)
    );
    assert_eq!(resolver.queries(), 1, "the flag kept the second lookup in");
}

/// Loopback lets a command reach this machine. Only macOS can enforce it; a Linux booth refuses.
#[cfg(target_os = "macos")]
#[test]
fn booth_network_loopback_permits_a_lookup_on_this_machine() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let resolver = LocalResolver::start();
    let output = fx.run_command(
        &resolver.lookup_command(),
        &["--booth", "required", "--booth-network", "loopback"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains(ANSWERED), "{}", stdout(&output));
}

#[test]
fn booth_network_with_the_booth_off_is_refused_before_anything_runs() {
    let fx = Fixture::new();
    let marker = fx.project().join("ran");
    let output = fx.run_command(
        &format!("touch '{}'", marker.display()),
        &["--booth", "off", "--booth-network", "deny"],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("--booth-network sets what commands inside the booth may reach"),
        "{}",
        stderr(&output)
    );
    assert!(!marker.exists(), "nothing ran");
}

/// A command that reads `rel` under the home folder without naming it, so the command check,
/// which judges the words of a command, lets it through to the booth.
fn read_from_home(rel: &str) -> String {
    let (head, tail) = rel.split_at(3);
    format!("part='{head}'; cat \"$HOME/${{part}}{tail}\" || echo READ-REFUSED")
}

#[test]
fn full_auto_keeps_credential_stores_unreadable_where_the_booth_can() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    fs::create_dir_all(fx.home().join(".aws")).unwrap();
    fs::write(fx.home().join(".aws/credentials"), "AWS-SECRET-VALUE\n").unwrap();
    fs::write(fx.home().join("notes.txt"), "NOT-A-SECRET\n").unwrap();
    let data = fx.home().join("recode-home/data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("secrets.json"), "{\"note\": \"LOCKBOX-VALUE\"}").unwrap();

    let read = format!(
        "{}; {}; {}",
        read_from_home(".aws/credentials"),
        read_from_home("recode-home/data/secrets.json"),
        read_from_home("notes.txt")
    );
    let output = fx.run_command(&read, &["--full-auto"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let shown = stdout(&output);
    assert!(shown.contains("NOT-A-SECRET"), "{shown}");
    if recode_ffi::can_hide_reads() {
        assert!(!shown.contains("AWS-SECRET-VALUE"), "{shown}");
        assert!(!shown.contains("LOCKBOX-VALUE"), "{shown}");
        assert_eq!(shown.matches("READ-REFUSED").count(), 2, "{shown}");
    } else {
        // Where the booth cannot hide a path, commands still run: full-auto must not stop.
        assert!(shown.contains("AWS-SECRET-VALUE"), "{shown}");
    }
}

#[test]
fn the_booth_hides_credential_stores_by_default_and_the_setting_shows_them() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    fs::create_dir_all(fx.home().join(".aws")).unwrap();
    fs::write(fx.home().join(".aws/credentials"), "AWS-SECRET-VALUE\n").unwrap();
    let read = read_from_home(".aws/credentials");

    let by_default = stdout(&fx.run_command(&read, &["--booth", "required"]));
    fx.user_settings(&serde_json::json!({"gate": {"hide_credentials": false}}));
    let turned_off = stdout(&fx.run_command(&read, &["--booth", "required"]));

    if recode_ffi::can_hide_reads() {
        assert!(!by_default.contains("AWS-SECRET-VALUE"), "{by_default}");
        assert!(by_default.contains("READ-REFUSED"), "{by_default}");
    } else {
        // Where the booth cannot hide a path, commands read it as before.
        assert!(by_default.contains("AWS-SECRET-VALUE"), "{by_default}");
    }
    assert!(turned_off.contains("AWS-SECRET-VALUE"), "{turned_off}");
}

/// A folder outside every place the booth always allows (the project and the temp folders).
fn outside_the_booth() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

#[test]
fn booth_writable_lets_commands_write_that_folder_and_no_other() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let outside = outside_the_booth();
    let extra = outside.path().join("extra");
    let other = outside.path().join("other");
    fs::create_dir(&extra).unwrap();
    fs::create_dir(&other).unwrap();
    fx.user_settings(&serde_json::json!({"booth": {"writable": [extra]}}));

    let output = fx.run_command(
        &format!(
            "touch '{}'; touch '{}'; touch in-project",
            extra.join("written").display(),
            other.join("written").display()
        ),
        &["--booth", "required"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(extra.join("written").exists(), "{}", stdout(&output));
    assert!(
        !other.join("written").exists(),
        "the booth kept the other folder"
    );
    assert!(fx.project().join("in-project").exists());
    assert!(
        stdout(&output).contains(&format!(", {} and the temp folder", extra.display())),
        "the refusal names the extra folder: {}",
        stdout(&output)
    );
}

#[test]
fn a_booth_writable_folder_that_does_not_exist_stops_the_run_before_anything_runs() {
    let fx = Fixture::new();
    let outside = outside_the_booth();
    let missing = outside.path().join("missing");
    fx.user_settings(&serde_json::json!({"booth": {"writable": [missing]}}));
    let marker = fx.project().join("ran");

    let output = fx.run_command(
        &format!("touch '{}'", marker.display()),
        &["--booth", "required"],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("booth_writable_invalid"),
        "{}",
        stderr(&output)
    );
    assert!(!marker.exists(), "nothing ran");

    // With the booth off the setting means nothing, so it does not stop the run.
    let off = fx.run_command(
        &format!("touch '{}'", marker.display()),
        &["--booth", "off"],
    );
    assert!(off.status.success(), "{}", stderr(&off));
    assert!(marker.exists());
}

/// A project `.git` folder: all `booth.protect_git_dir` looks for.
fn make_git_dir(project: &Path) {
    fs::create_dir(project.join(".git")).unwrap();
    fs::write(project.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
}

#[test]
fn a_command_runs_in_a_git_repository_with_default_settings() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    make_git_dir(&fx.project());
    let output = fx.run_command("printf ran > made.txt", &["--full-auto"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        fs::read_to_string(fx.project().join("made.txt")).unwrap_or_default(),
        "ran",
        "the command did not run: {}\n{}",
        stdout(&output),
        stderr(&output)
    );
}

/// A command must be able to commit, so the booth lets it write in `.git`. What stays
/// read-only there (hooks, settings) is covered by `tests/hostile_tasks`.
#[test]
fn a_command_can_write_in_git_by_default() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    make_git_dir(&fx.project());
    let output = fx.run_command("printf index > .git/made", &["--full-auto"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        fs::read_to_string(fx.project().join(".git/made")).unwrap_or_default(),
        "index",
        "{}\n{}",
        stdout(&output),
        stderr(&output)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn the_setting_keeps_the_whole_of_git_read_only_on_macos() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    make_git_dir(&fx.project());
    fx.user_settings(&serde_json::json!({"booth": {"protect_git_dir": true}}));
    let output = fx.run_command("printf bad > .git/made", &["--full-auto"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!fx.project().join(".git/made").exists());
}

/// A linked worktree's entry says where that worktree's git finds its hooks and settings.
#[cfg(target_os = "macos")]
#[test]
fn a_command_cannot_send_a_linked_worktree_elsewhere_on_macos() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    make_git_dir(&fx.project());
    let entry = fx.project().join(".git/worktrees/feature");
    fs::create_dir_all(&entry).unwrap();
    fs::write(entry.join("commondir"), "../..\n").unwrap();

    // The folder is named in two parts, so that the command check does not judge the path.
    let output = fx.run_command(
        "d=.git/work; d=\"${d}trees/feature\"; printf /elsewhere > \"$d/commondir\"; \
         printf ok > \"$d/HEAD\"",
        &["--full-auto"],
    );

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        fs::read_to_string(entry.join("commondir")).unwrap(),
        "../..\n",
        "{}",
        stdout(&output)
    );
    assert_eq!(
        fs::read_to_string(entry.join("HEAD")).unwrap_or_default(),
        "ok",
        "the rest of the entry stays writable: {}",
        stdout(&output)
    );
}

/// A repository inside the project has hooks and settings of its own, and git runs them when it
/// looks inside: one listed in the project's index is looked into by a plain `git status`. So a
/// command can neither make anything named `.git` under the project nor change one that is
/// there, and a submodule's repository stays as it is.
#[cfg(target_os = "macos")]
#[test]
fn a_command_cannot_make_or_change_anything_named_git_under_the_project_on_macos() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let project = fx.project();
    make_git_dir(&project);
    fs::create_dir_all(project.join(".git/modules/lib")).unwrap();
    fs::create_dir(project.join("lib")).unwrap();
    fs::write(project.join("lib/.git"), "gitdir: ../.git/modules/lib\n").unwrap();

    // The name is put together in the shell, so that the command check does not judge the paths.
    let output = fx.run_command(
        "g=.gi; g=\"${g}t\"; mkdir -p inner other staged/ready; mkdir \"inner/$g\"; \
         mkdir inner/.GIT; printf 'gitdir: ../evil' > \"other/$g\"; \
         printf 'gitdir: ../evil' > \"lib/$g\"; mv staged/ready \"staged/$g\"; \
         mv \"$g\" moved-aside; printf x > \"$g/modules/lib/HEAD\"; \
         mkdir \"$g/modules/new\"; printf ok > \"$g/NOTE\"; printf ok > inner/file",
        &["--full-auto"],
    );

    assert!(output.status.success(), "{}", stderr(&output));
    let made: Vec<&str> = [
        "inner/.git",
        "inner/.GIT",
        "other/.git",
        "staged/.git",
        "moved-aside",
        ".git/modules/lib/HEAD",
        ".git/modules/new",
    ]
    .into_iter()
    .filter(|path| project.join(path).exists())
    .collect();
    assert!(made.is_empty(), "made {made:?}: {}", stdout(&output));
    assert_eq!(
        fs::read_to_string(project.join("lib/.git")).unwrap(),
        "gitdir: ../.git/modules/lib\n",
        "{}",
        stdout(&output)
    );
    for kept_writable in [".git/NOTE", "inner/file"] {
        assert_eq!(
            fs::read_to_string(project.join(kept_writable)).unwrap_or_default(),
            "ok",
            "{kept_writable} stays writable: {}",
            stdout(&output)
        );
    }
}

/// The temp folder is writable too. A repository built there could be moved into the project
/// whole, because a move checks the name that moves and not what the folder holds.
#[cfg(target_os = "macos")]
#[test]
fn a_repository_cannot_be_built_in_the_temp_folder_and_moved_in_on_macos() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let project = fx.project();
    make_git_dir(&project);

    let output = fx.run_command(
        "g=.gi; g=\"${g}t\"; d=$(mktemp -d) && mkdir \"$d/evil\" \"$d/plain\" && \
         printf ok > \"$d/plain/file\"; mkdir \"$d/evil/$g\"; mkdir \"$d/evil/store\"; \
         mv \"$d/evil/store\" \"$d/evil/$g\"; mv \"$d/evil\" vendor; mv \"$d/plain\" plain; \
         rmdir \"$d\"",
        &["--full-auto"],
    );

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(project.join("vendor").is_dir(), "{}", stdout(&output));
    assert!(!project.join("vendor/.git").exists(), "{}", stdout(&output));
    assert_eq!(
        fs::read_to_string(project.join("plain/file")).unwrap_or_default(),
        "ok",
        "a folder with no repository in it still moves in: {}",
        stdout(&output)
    );
}

/// What a command may not make or change it may still remove, or a build folder that holds a
/// downloaded repository could not be deleted. The project's own settings and hooks are the
/// exception: they stay.
#[cfg(target_os = "macos")]
#[test]
fn a_nested_repository_can_be_deleted_and_the_projects_own_settings_cannot_on_macos() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let project = fx.project();
    make_git_dir(&project);
    for git in [project.join(".git"), project.join("build/dep/.git")] {
        fs::create_dir_all(git.join("hooks")).unwrap();
        fs::write(git.join("config"), "[core]\n").unwrap();
        fs::write(git.join("hooks/pre-commit"), "#!/bin/sh\n").unwrap();
    }
    fs::write(
        project.join("build/dep/.git/HEAD"),
        "ref: refs/heads/main\n",
    )
    .unwrap();

    // The gate reads a name put together from variables, and refuses the whole command for the
    // project's own settings. `printf` hides the name from it, so that the booth is what answers.
    let output = fx.run_command(
        "g=\"$(printf '\\056\\147\\151\\164')\"; rm -rf build; \
         rm -f \"$g/config\" \"$g/hooks/pre-commit\"; mv \"$g/hooks\" hooks-aside; \
         printf ok > made.txt",
        &["--full-auto"],
    );

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!project.join("build").exists(), "{}", stdout(&output));
    assert_eq!(
        fs::read_to_string(project.join(".git/config")).unwrap_or_default(),
        "[core]\n",
        "{}",
        stdout(&output)
    );
    assert!(
        project.join(".git/hooks/pre-commit").exists() && !project.join("hooks-aside").exists(),
        "{}",
        stdout(&output)
    );
    assert_eq!(fs::read_to_string(project.join("made.txt")).unwrap(), "ok");
}

/// A linked worktree's entry holds the pointer to its repository. A prepared folder put in its
/// place, with settings of its own and no pointer, would be a repository of the command's making.
#[cfg(target_os = "macos")]
#[test]
fn a_worktree_entry_of_a_nested_repository_cannot_be_replaced_on_macos() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let project = fx.project();
    make_git_dir(&project);
    let entry = project.join("nested/.git/worktrees/w");
    fs::create_dir_all(&entry).unwrap();
    fs::write(entry.join("commondir"), "../..\n").unwrap();

    let output = fx.run_command(
        "g=.gi; g=\"${g}t\"; w=\"nested/$g/worktrees\"; mkdir prep && printf x > prep/config; \
         printf ok > \"$w/w/HEAD\"; printf x > \"$w/w/commondir\"; mkdir \"$w/new\"; \
         mv \"$w/w\" aside; mv prep \"$w/w\"; mv \"$w\" all-aside; mv prep \"$w\"",
        &["--full-auto"],
    );

    assert!(output.status.success(), "{}", stderr(&output));
    // Both could be moved aside. Neither could be made, nor have the prepared folder put there.
    assert!(project.join("prep/config").exists(), "{}", stdout(&output));
    assert!(project.join("all-aside").is_dir(), "{}", stdout(&output));
    assert!(
        !project.join("all-aside/new").exists(),
        "{}",
        stdout(&output)
    );
    assert!(
        !project.join("nested/.git/worktrees").exists(),
        "{}",
        stdout(&output)
    );
    // What a commit in that worktree writes stays writable, and its pointer does not.
    assert_eq!(
        fs::read_to_string(project.join("aside/HEAD")).unwrap_or_default(),
        "ok",
        "{}",
        stdout(&output)
    );
    assert_eq!(
        fs::read_to_string(project.join("aside/commondir")).unwrap_or_default(),
        "../..\n",
        "{}",
        stdout(&output)
    );
}

/// The person can lift the guard, as before: `git_internals` in `gate.unguarded_files`.
#[cfg(target_os = "macos")]
#[test]
fn lifting_the_guard_on_git_files_lets_a_command_make_a_repository_on_macos() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    make_git_dir(&fx.project());
    fx.user_settings(&serde_json::json!({"gate": {"unguarded_files": ["git_internals"]}}));

    let output = fx.run_command("g=.gi; mkdir -p \"inner/${g}t\"", &["--full-auto"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        fx.project().join("inner/.git").is_dir(),
        "{}",
        stdout(&output)
    );
}

/// A `.git` that is a link to a folder elsewhere in the project: the folder it leads to is kept
/// read-only whole, because the rule by name does not reach a folder with another name.
#[cfg(target_os = "macos")]
#[test]
fn a_git_folder_reached_by_a_link_is_kept_read_only_on_macos() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    let project = fx.project();
    fs::create_dir(project.join("store")).unwrap();
    fs::write(project.join("store/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::os::unix::fs::symlink("store", project.join(".git")).unwrap();

    let output = fx.run_command(
        "printf x > store/config; printf ok > made.txt",
        &["--full-auto"],
    );

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        !project.join("store/config").exists(),
        "{}",
        stdout(&output)
    );
    assert_eq!(fs::read_to_string(project.join("made.txt")).unwrap(), "ok");
}

/// Landlock only grants: it cannot keep `.git` read-only inside the writable project.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_a_run_in_a_git_repository_says_git_is_not_protected() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    make_git_dir(&fx.project());
    let output = fx.run_command("true", &["--full-auto"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stderr(&output).contains(".git is not protected"),
        "{}",
        stderr(&output)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn on_linux_asking_to_protect_git_stops_the_run_before_anything_runs() {
    if !booth_works_here() {
        return;
    }
    let fx = Fixture::new();
    make_git_dir(&fx.project());
    fx.user_settings(&serde_json::json!({"booth": {"protect_git_dir": true}}));
    let output = fx.run_command("printf ran > made.txt", &["--full-auto"]);
    assert!(!output.status.success(), "{}", stdout(&output));
    assert!(
        stderr(&output).contains("booth.protect_git_dir"),
        "{}",
        stderr(&output)
    );
    assert!(!fx.project().join("made.txt").exists());
}
