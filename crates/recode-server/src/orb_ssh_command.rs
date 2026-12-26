//! The command lines the SSH Docker driver sends to a remote host.
//!
//! `ssh host a b c` joins its trailing arguments with spaces and hands the line to the remote
//! login shell. So every argument is quoted here and each line is sent as one argument. The
//! agent's prompt and branch travel as container environment variables and the script only
//! names them, so neither is ever parsed as shell, on the host or in the container.
//!
//! Limits: the quoting is POSIX `sh` single quotes. A remote login shell that does not read
//! single quotes that way (fish, csh) is not supported. The host name is checked only for a
//! leading `-`; the save handler filters its characters.

/// The script the container runs. It is a constant: nothing from a request is formatted into it.
const CONTAINER_SCRIPT: &str = "set -e; \
    git clone \"$RECODE_ORB_BUNDLE_IN\" /work 2>/dev/null || mkdir -p /work; cd /work; \
    git checkout -B \"$RECODE_ORB_BRANCH\" 2>/dev/null || true; \
    if command -v recode >/dev/null 2>&1; then recode --full-auto --no-push --max-cost \"$RECODE_ORB_MAX_COST\" -p \"$RECODE_ORB_PROMPT\"; fi; \
    if [ -d .git ]; then git bundle create \"$RECODE_ORB_BUNDLE_OUT\" HEAD; fi";

/// What one remote run needs.
pub(super) struct SshOrbRun<'a> {
    pub(super) image: &'a str,
    /// In dollars.
    pub(super) max_cost: &'a str,
    pub(super) bundle_in: &'a str,
    pub(super) bundle_out: &'a str,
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
pub(super) fn is_safe_ssh_host(host: &str) -> bool {
    !host.is_empty() && !host.starts_with('-')
}

/// The remote line that starts the container, as one `ssh` argument.
pub(super) fn docker_run_line(run: &SshOrbRun<'_>) -> String {
    let env = [
        format!("RECODE_ORB_MAX_COST={}", run.max_cost),
        format!("RECODE_ORB_BUNDLE_IN={}", run.bundle_in),
        format!("RECODE_ORB_BUNDLE_OUT={}", run.bundle_out),
        format!("RECODE_ORB_BRANCH={}", run.branch),
        format!("RECODE_ORB_PROMPT={}", run.prompt),
    ];
    let mut words = vec!["docker", "run", "--rm", "-v", "/tmp:/tmp"];
    for pair in &env {
        words.extend(["-e", pair.as_str()]);
    }
    words.extend([run.image, "sh", "-lc", CONTAINER_SCRIPT]);
    words
        .iter()
        .map(|word| sh_quote(word))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The remote line that receives the bundle on stdin.
pub(super) fn upload_line(bundle_in: &str) -> String {
    format!("cat > {}", sh_quote(bundle_in))
}

/// The remote line that sends the result bundle to stdout.
pub(super) fn download_line(bundle_out: &str) -> String {
    format!("cat {}", sh_quote(bundle_out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};

    /// A prompt made of the things a shell would act on. The canary is made by a redirect,
    /// which the shell does itself, because the test shell has no programs to run.
    const HOSTILE: &str =
        "fix it\"; : > CANARY; echo \"$(: > CANARY) `: > CANARY` 'q' \\ && : > CANARY\nnext line";

    /// Stand-ins for the programs a remote line names. `docker` prints each argument it was
    /// given, ended by a unit separator.
    const STAND_INS: &str = "docker() { for a in \"$@\"; do printf '%s\\037' \"$a\"; done; }; \
        recode() { :; }; cat() { :; }";

    fn run<'a>(prompt: &'a str, branch: &'a str) -> SshOrbRun<'a> {
        SshOrbRun {
            image: "ghcr.io/example/recode-orb:latest",
            max_cost: "2.500000",
            bundle_in: "/tmp/orb-1-in.bundle",
            bundle_out: "/tmp/orb-1-out.bundle",
            branch,
            prompt,
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("recode-ssh-line-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Runs `script` in a shell that has an empty environment and no programs on its path.
    /// If a line ever stops being quoted, what leaks out of it can create the canary file and
    /// do nothing else. A first version of this harness kept the caller's path, found an
    /// installed `recode` there, and started it.
    fn bare_shell(script: &str, dir: &Path) -> Output {
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("{STAND_INS}; {script}"))
            .current_dir(dir)
            .env_clear()
            .env("PATH", dir.join("no-programs-here"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!dir.join("no-programs-here").exists());
        out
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

        let seen = docker_arguments_seen_by_a_shell(&docker_run_line(&run(HOSTILE, "orb/1")), &dir);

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

        let seen =
            docker_arguments_seen_by_a_shell(&docker_run_line(&run("tidy up", branch)), &dir);

        assert!(
            !dir.join("CANARY").exists(),
            "the branch ran a command on the host"
        );
        assert!(seen.contains(&format!("RECODE_ORB_BRANCH={branch}")));
    }

    #[test]
    fn the_remote_shell_sees_one_docker_command_that_ends_with_the_whole_script() {
        let dir = temp_dir("argv");

        let seen =
            docker_arguments_seen_by_a_shell(&docker_run_line(&run("tidy up", "orb/1")), &dir);

        assert_eq!(&seen[..5], ["run", "--rm", "-v", "/tmp:/tmp", "-e"]);
        assert!(seen.contains(&"RECODE_ORB_MAX_COST=2.500000".to_owned()));
        assert!(seen.contains(&"RECODE_ORB_BRANCH=orb/1".to_owned()));
        let tail = &seen[seen.len() - 4..];
        assert_eq!(tail[0], "ghcr.io/example/recode-orb:latest");
        assert_eq!(&tail[1..3], ["sh", "-lc"]);
        assert_eq!(tail[3], CONTAINER_SCRIPT);
    }

    #[test]
    fn the_container_script_names_the_prompt_and_branch_only_inside_double_quotes() {
        for name in [
            "RECODE_ORB_PROMPT",
            "RECODE_ORB_BRANCH",
            "RECODE_ORB_BUNDLE_IN",
            "RECODE_ORB_BUNDLE_OUT",
        ] {
            let quoted = CONTAINER_SCRIPT.matches(&format!("\"${name}\"")).count();
            let any = CONTAINER_SCRIPT.matches(&format!("${name}")).count();

            assert!(quoted >= 1, "{name} is not used");
            assert_eq!(quoted, any, "{name} is used outside double quotes");
        }
    }

    #[test]
    fn a_bundle_path_with_shell_syntax_stays_one_path() {
        let dir = temp_dir("paths");
        let path = "x; : > CANARY";

        let upload = bare_shell(&upload_line(path), &dir);
        let download = bare_shell(&download_line(path), &dir);

        assert!(upload.status.success() && download.status.success());
        assert!(
            dir.join(path).exists(),
            "the upload did not write to the path it was given"
        );
        assert!(!dir.join("CANARY").exists());
    }

    #[test]
    fn a_host_that_starts_with_a_dash_is_refused() {
        assert!(!is_safe_ssh_host("-oProxyCommand=touch_x"));
        assert!(!is_safe_ssh_host(""));
        assert!(is_safe_ssh_host("deploy@build-box.example:22"));
    }
}
