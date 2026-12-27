//! The command lines the SSH Docker driver sends to a remote host.
//!
//! `ssh host a b c` joins its trailing arguments with spaces and hands the line to the remote
//! login shell. So every argument is quoted here and each line is sent as one argument. The
//! agent's prompt and branch travel as container environment variables and the script only
//! names them, so neither is ever parsed as shell, on the host or in the container.
//!
//! The project and what comes back are in `~/recode-orbs/ID` on the host. Only the owner can enter
//! `~/recode-orbs`; the container gets the folder `ID` alone, which its user can write whoever that is.
//!
//! Limits: the quoting is POSIX `sh` single quotes. A remote login shell that does not read
//! single quotes that way (fish, csh) is not supported. The host name is checked only for a
//! leading `-`; the save handler filters its characters.

use super::super::orb_store::UNKNOWN;
use super::orb_container::{IMAGE_CHECK, STOP_GRACE_SECONDS, script};
use recode_core::dollars::plain;

/// What one remote run needs.
pub(super) struct SshOrbRun<'a> {
    pub(super) id: &'a str,
    /// The container's name, by which [`stop_line`] finds it.
    pub(super) name: &'a str,
    pub(super) image: &'a str,
    pub(super) max_cost_micro_usd: u64,
    pub(super) branch: &'a str,
    pub(super) prompt: &'a str,
}

/// Quote `text` as exactly one POSIX shell word.
pub(super) fn sh_quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('\'');
    for ch in text.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

/// Whether `host` can be given to `ssh` as a destination. A leading `-` would be read as an
/// option, and `-oProxyCommand=...` runs a command on this machine.
pub(in super::super) fn is_safe_ssh_host(host: &str) -> bool {
    !host.is_empty() && !host.starts_with('-')
}

/// The folder of agent `id` on the host, as one word for its shell.
fn folder(id: &str) -> String {
    format!("\"$HOME\"/recode-orbs/{}", sh_quote(id))
}

/// Where agent `id` leaves its work on the host, for a person to read.
pub(super) fn work_of(id: &str) -> String {
    format!("~/recode-orbs/{id}/out.bundle")
}

/// The remote line that receives the project on stdin.
pub(super) fn upload_line(id: &str) -> String {
    let folder = folder(id);
    format!(
        "umask 077 && mkdir -p \"$HOME\"/recode-orbs && chmod 700 \"$HOME\"/recode-orbs && mkdir {folder} && \
         cat > {folder}/in.bundle && chmod 644 {folder}/in.bundle && chmod 777 {folder}"
    )
}

/// The remote line that sends the agent's work to stdout.
pub(super) fn download_line(id: &str) -> String {
    format!("cat {}/out.bundle", folder(id))
}

/// The remote line that makes the container without starting it, as one `ssh` argument. From then on
/// [`stop_line`] finds it, so that an agent that is stopped now does not begin a moment later.
pub(super) fn create_line(run: &SshOrbRun<'_>) -> String {
    let env = [
        format!("RECODE_ORB_MAX_COST={}", plain(run.max_cost_micro_usd)),
        "RECODE_ORB_BUNDLE_IN=/orb/in.bundle".to_owned(),
        "RECODE_ORB_BUNDLE_OUT=/orb/out.bundle".to_owned(),
        "RECODE_ORB_BEGAN=/orb/began".to_owned(),
        format!("RECODE_ORB_BRANCH={}", run.branch),
        format!("RECODE_ORB_PROMPT={}", run.prompt),
    ];
    let script = script();
    let mut words = Vec::new();
    for pair in &env {
        words.extend(["-e", pair.as_str()]);
    }
    // An image that starts a program of its own would take the script as that program's arguments.
    words.extend(["--entrypoint", "", "--name", run.name]);
    words.extend([run.image, "sh", "-lc", &script]);
    let words: Vec<_> = words.iter().map(|word| sh_quote(word)).collect();
    format!(
        "docker create --rm -v {}:/orb {}",
        folder(run.id),
        words.join(" ")
    )
}

/// The remote line that runs the container and stays until it ends. It ends with 125 when the agent never
/// began. An agent that itself ended with a code that has a meaning here ends with 1.
pub(super) fn start_line(id: &str, name: &str) -> String {
    let (began, name) = (format!("{}/began", folder(id)), sh_quote(name));
    format!(
        "docker start -a {name}; ended=$?; [ -e {began} ] || exit 125; \
         case $ended in 125|126|127|255) exit 1;; *) exit $ended;; esac"
    )
}

/// The remote line that fetches the image, which can take minutes, before the agent counts as running.
pub(super) fn pull_line(image: &str) -> String {
    let image = sh_quote(image);
    format!("docker image inspect {image} >/dev/null 2>&1 || docker pull -q {image}")
}

/// The remote line that looks whether an agent can run in the image, before one counts as running.
pub(super) fn check_line(image: &str) -> String {
    let (image, check) = (sh_quote(image), sh_quote(IMAGE_CHECK));
    format!("docker run --rm --entrypoint '' {image} sh -lc {check}")
}

/// The remote line that stops the container called `name`. It succeeds only when there is none of that
/// name left. One that was made and has not started is removed, and cannot start any more.
pub(in super::super) fn stop_line(name: &str) -> String {
    let only_it = sh_quote(&format!("name=^{name}$"));
    let name = sh_quote(name);
    format!(
        "docker stop -t {STOP_GRACE_SECONDS} {name} >/dev/null 2>&1; docker rm -f {name} >/dev/null 2>&1; \
         for i in 1 2 3 4 5; do left=$(docker ps -aq --filter {only_it}) || exit 1; \
         [ -z \"$left\" ] && exit 0; sleep 1; done; exit 1"
    )
}

/// What is known of an agent whose `ssh` ended with `code`. `None` when it never ran, which
/// [`start_line`] says with 125. 255 is `ssh`'s own: the connection ended, and the container goes on
/// without it.
pub(super) const fn state_after_ssh(code: Option<i32>) -> Option<&'static str> {
    match code {
        Some(0) => Some("COMPLETED"),
        Some(125) => None,
        Some(255) | None => Some(UNKNOWN),
        Some(_) => Some("FAILED"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::orb_container::tests::{bare_shell, temp_dir};
    use super::*;
    use std::path::Path;

    /// A prompt made of the things a shell would act on. The canary is made by a redirect,
    /// which the shell does itself, because the test shell has no programs to run.
    const HOSTILE: &str =
        "fix it\"; : > CANARY; echo \"$(: > CANARY) `: > CANARY` 'q' \\ && : > CANARY\nnext line";

    fn run<'a>(prompt: &'a str, branch: &'a str) -> SshOrbRun<'a> {
        SshOrbRun {
            id: "orb-1",
            name: "recode-orb-1",
            image: "ghcr.io/example/recode-orb:latest",
            max_cost_micro_usd: 2_500_000,
            branch,
            prompt,
        }
    }

    /// The arguments `docker` receives when the remote login shell reads `line`.
    fn docker_arguments_seen_by_a_shell(line: &str, dir: &Path) -> Vec<String> {
        let out = bare_shell(line, dir);
        String::from_utf8(out.stdout)
            .unwrap()
            .split_terminator('\u{1f}')
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn a_quoted_word_reaches_the_shell_as_the_same_single_word() {
        let dir = temp_dir("word");
        for word in [HOSTILE, "", "plain", "it's", "a b", "-n", "$HOME", "*"] {
            let out = bare_shell(&format!("printf '%s' {}", sh_quote(word)), &dir);

            assert_eq!(String::from_utf8(out.stdout).unwrap(), word);
        }
        assert!(!dir.join("CANARY").exists());
    }

    #[test]
    fn a_hostile_prompt_runs_nothing_on_the_remote_host() {
        let dir = temp_dir("host");

        let seen = docker_arguments_seen_by_a_shell(&create_line(&run(HOSTILE, "orb/1")), &dir);

        assert!(
            !dir.join("CANARY").exists(),
            "the prompt ran a command on the host"
        );
        assert!(seen.contains(&format!("RECODE_ORB_PROMPT={HOSTILE}")));
    }

    #[test]
    fn a_hostile_branch_runs_nothing_on_the_remote_host() {
        let dir = temp_dir("branch");
        let branch = "orb/1; : > CANARY; $(: > CANARY)";

        let seen = docker_arguments_seen_by_a_shell(&create_line(&run("tidy up", branch)), &dir);

        assert!(
            !dir.join("CANARY").exists(),
            "the branch ran a command on the host"
        );
        assert!(seen.contains(&format!("RECODE_ORB_BRANCH={branch}")));
    }

    #[test]
    fn the_remote_shell_sees_one_docker_command_that_ends_with_the_whole_script() {
        let dir = temp_dir("argv");

        let seen = docker_arguments_seen_by_a_shell(&create_line(&run("tidy up", "orb/1")), &dir);

        // The test shell has no home folder.
        let volume = "/recode-orbs/orb-1:/orb";
        assert_eq!(&seen[..5], ["create", "--rm", "-v", volume, "-e"]);
        assert!(seen.contains(&"RECODE_ORB_MAX_COST=2.500000".to_owned()));
        assert!(seen.contains(&"RECODE_ORB_BRANCH=orb/1".to_owned()));
        let named = seen.iter().position(|word| word == "--name").unwrap();
        assert_eq!(seen[named + 1], "recode-orb-1");
        let tail = &seen[seen.len() - 4..];
        assert_eq!(tail[0], "ghcr.io/example/recode-orb:latest");
        assert_eq!(&tail[1..3], ["sh", "-lc"]);
        assert_eq!(tail[3], script());
    }

    #[test]
    fn the_line_that_stops_a_container_names_the_one_that_was_started() {
        let dir = temp_dir("stop");
        let line = stop_line("recode-orb-1; : > CANARY");
        // What it asks `docker` goes to a file, because the line itself drops what `stop` prints.
        let docker = "docker() { for a in \"$@\"; do printf '%s\\037' \"$a\" >> asked; done; }";
        bare_shell(&format!("unset -f docker; {docker}; {line}"), &dir);
        let asked = std::fs::read_to_string(dir.join("asked")).unwrap();
        let asked: Vec<_> = asked.split_terminator('\u{1f}').collect();
        let name = "recode-orb-1; : > CANARY";
        assert_eq!(&asked[..7], ["stop", "-t", "40", name, "rm", "-f", name]);
        assert!(!dir.join("CANARY").exists());
    }

    #[test]
    fn a_lost_connection_does_not_mean_that_the_agent_ended() {
        assert_eq!(state_after_ssh(Some(0)), Some("COMPLETED"));
        assert_eq!(state_after_ssh(Some(3)), Some("FAILED"));
        assert_eq!(state_after_ssh(Some(255)), Some("UNKNOWN"));
        assert_eq!(state_after_ssh(None), Some("UNKNOWN"));
    }

    /// Its issue can have another agent then.
    #[test]
    fn an_agent_never_ran_only_when_it_did_not_begin() {
        let dir = temp_dir("start");
        let state = |code: i32| {
            // The home folder of the test shell is the top one, so the file is looked for by a stand-in.
            let line = start_line("orb-1", "recode-orb-1").replace("\"$HOME\"", ".");
            let docker = format!("unset -f docker; docker() {{ return {code}; }}; {line}");
            state_after_ssh(bare_shell(&docker, &dir).status.code())
        };
        for code in [0, 1, 125, 126] {
            assert_eq!(state(code), None, "{code}");
        }
        std::fs::create_dir_all(dir.join("recode-orbs/orb-1")).unwrap();
        std::fs::write(dir.join("recode-orbs/orb-1/began"), "").unwrap();
        assert_eq!(state(0), Some("COMPLETED"));
        for code in [1, 125, 126, 127, 143, 255] {
            assert_eq!(state(code), Some("FAILED"), "{code}");
        }
    }

    /// Runs `line` with a `docker` that finds no container, or that does not work at all.
    fn stopped(name: &str, docker: &str) -> bool {
        let dir = temp_dir(name);
        let line = stop_line("recode-orb-1");
        let script = format!("unset -f docker; docker() {{ {docker}; }}; sleep() {{ :; }}; {line}");
        bare_shell(&script, &dir).status.success()
    }

    #[test]
    fn a_container_has_stopped_only_when_docker_says_so() {
        assert!(stopped("stopped", "return 0"));
        assert!(stopped("gone", "[ \"$1\" = ps ]"));
        // The one that ends takes a moment to go.
        let going = "[ \"$1\" = ps ] || return 0; [ -e seen ] || echo 4f2a; : > seen";
        assert!(stopped("going", going));
        assert!(!stopped("left", "[ \"$1\" = ps ] && echo 4f2a"));
        assert!(!stopped("no-docker", "return 1"));
    }

    #[test]
    fn the_image_is_looked_at_without_its_own_program() {
        let dir = temp_dir("check");
        let seen = docker_arguments_seen_by_a_shell(&check_line("an image"), &dir);
        let look = [
            "run",
            "--rm",
            "--entrypoint",
            "",
            "an image",
            "sh",
            "-lc",
            IMAGE_CHECK,
        ];
        assert_eq!(seen, look);
    }

    /// Other people on the host could read the project while it was in `/tmp`.
    #[test]
    fn only_the_owner_can_reach_the_project_on_the_host() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("private");
        let id = "orb; : > CANARY";
        let send = |line: &str| {
            let line = format!("umask 022; printf project | {{ {line}; }}");
            std::process::Command::new("/bin/sh")
                .args(["-c", &line])
                .current_dir(&dir)
                .env("HOME", &dir)
                .output()
                .unwrap()
        };
        assert!(send(&upload_line(id)).status.success());
        let mode = |path: &str| {
            let about = std::fs::metadata(dir.join("recode-orbs").join(path)).unwrap();
            about.permissions().mode() & 0o777
        };
        assert_eq!(mode(""), 0o700);
        // The container's user, whoever that is there, reads the one and writes the other.
        assert_eq!(mode(&format!("{id}/in.bundle")), 0o644);
        assert_eq!(mode(id), 0o777);
        let place = dir.join("recode-orbs").join(id);
        std::fs::rename(place.join("in.bundle"), place.join("out.bundle")).unwrap();
        assert_eq!(send(&download_line(id)).stdout, b"project");
        assert!(!dir.join("CANARY").exists());
    }

    #[test]
    fn a_host_that_starts_with_a_dash_is_refused() {
        assert!(!is_safe_ssh_host("-oProxyCommand=touch_x"));
        assert!(!is_safe_ssh_host(""));
        assert!(is_safe_ssh_host("deploy@build-box.example:22"));
    }
}
