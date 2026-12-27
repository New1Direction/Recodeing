//! What runs where a remote agent works, on an SSH Docker host or a Fly.io machine: it unpacks the project,
//! runs `recode`, and packs what came of it. The text is `orb_container.sh`.
//!
//! # Limits
//!
//! - What the agent changed in a submodule, and the history of a repository that it made in a subfolder,
//!   do not come back. The log names both.
//! - An agent that is ended because it did not end when asked has at most the rest of
//!   [`STOP_GRACE_SECONDS`] for saving its work.

/// How long `docker stop` gives the agent to end and the script to save its work.
pub(in super::super) const STOP_GRACE_SECONDS: u64 = 40;

/// Ends with 125, as Docker does when it cannot start a container, unless the image has what is needed.
pub(super) const IMAGE_CHECK: &str = "for need in git recode; do command -v \"$need\" >/dev/null 2>&1 || { \
    echo \"This image has no $need, so nothing was done. Build one from packaging/orb/Dockerfile and set it under Connect.\" >&2; \
    exit 125; }; done; \
    recode --max-cost 1 --version >/dev/null 2>&1 || { \
    echo \"The recode in this image is too old to keep a spending limit, so nothing was done. Build a new one from packaging/orb/Dockerfile and set it under Connect.\" >&2; \
    exit 125; }";

const SCRIPT: &str = include_str!("orb_container.sh");

/// The whole of what is run in the container.
pub(super) fn script() -> String {
    format!("{IMAGE_CHECK}\n{SCRIPT}")
}

/// What a Fly.io machine runs: the bundle comes in a variable there.
pub(super) fn fly_script() -> String {
    format!(
        "printf %s \"$RECODE_BUNDLE_B64\" | base64 -d > /tmp/in.bundle; unset RECODE_BUNDLE_B64; \
         export RECODE_ORB_BUNDLE_IN=/tmp/in.bundle RECODE_ORB_BUNDLE_OUT=/tmp/out.bundle; {}",
        script()
    )
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};
    use std::time::Duration;

    /// Stand-ins for the programs a remote line names. `docker` prints each argument it was
    /// given, ended by a unit separator.
    const STAND_INS: &str = "docker() { for a in \"$@\"; do printf '%s\\037' \"$a\"; done; }; \
        recode() { :; }; cat() { :; }";

    pub(in super::super) fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("recode-orb-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Runs `script` in a shell that has an empty environment and no programs on its path.
    /// If a line ever stops being quoted, what leaks out of it can create the canary file and
    /// do nothing else. A first version of this harness kept the caller's path, found an
    /// installed `recode` there, and started it.
    pub(in super::super) fn bare_shell(script: &str, dir: &Path) -> Output {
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

    #[test]
    fn the_container_script_names_the_prompt_and_branch_only_inside_double_quotes() {
        for name in [
            "RECODE_ORB_PROMPT",
            "RECODE_ORB_MAX_COST",
            "RECODE_ORB_BRANCH",
            "RECODE_ORB_BUNDLE_IN",
            "RECODE_ORB_BUNDLE_OUT",
            "RECODE_ORB_BEGAN",
        ] {
            // `.part` is added to a path inside the quotes.
            let quoted = SCRIPT.matches(&format!("\"${name}\"")).count()
                + SCRIPT.matches(&format!("\"${name}.part\"")).count();
            let any = SCRIPT.matches(&format!("${name}")).count();

            assert!(quoted >= 1, "{name} is not used");
            assert_eq!(quoted, any, "{name} is used outside double quotes");
        }
    }

    /// Runs `script` as the container would, with `recode` as the shell function `agent`. It also says its
    /// version, which is asked for before the agent begins.
    fn in_container(dir: &Path, agent: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                &format!(
                    "recode() {{ case $* in *--version) return ;; esac; {agent}; }}; {}",
                    script()
                ),
            ])
            .current_dir(dir)
            .env("HOME", dir)
            .env("RECODE_ORB_WORK", dir.join("work"))
            .env("RECODE_ORB_BUNDLE_IN", dir.join("in.bundle"))
            .env("RECODE_ORB_BUNDLE_OUT", dir.join("out.bundle"))
            .env("RECODE_ORB_BEGAN", dir.join("began"))
            .env("RECODE_ORB_BRANCH", "orb/1")
            .env("RECODE_ORB_PROMPT", "tidy up")
            .env("RECODE_ORB_MAX_COST", "2.500000")
            .stdin(Stdio::null());
        command
    }

    fn wait_for(file: &Path) {
        let is_there = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            file.exists()
        });
        assert!(is_there, "{} did not appear", file.display());
    }

    fn sh(dir: &Path, script: &str) -> String {
        let who = "export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid \
                   GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid; set -e; ";
        let out = Command::new("/bin/sh")
            .args(["-c", &format!("{who}{script}")])
            .current_dir(dir)
            .env("HOME", dir)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{script}: {said}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// A folder with the bundle of a project that has one commit and an edit on top.
    fn packed(name: &str) -> PathBuf {
        let dir = temp_dir(name);
        sh(
            &dir,
            "git init -q p; cd p; echo a > a; git add a; git commit -qm one; echo edit > edit; \
             git add -A; snap=$(git commit-tree $(git write-tree) -p HEAD -m snap); \
             git update-ref refs/recode-orb-snap/orb_1 $snap; \
             git bundle create -q ../in.bundle HEAD refs/recode-orb-snap/orb_1",
        );
        dir
    }

    /// The agent seldom commits by itself, and only commits come back.
    #[test]
    fn what_the_agent_changed_comes_back_in_the_bundle() {
        let dir = packed("bundle");
        // It ends with an error, and has done something all the same. `new-app` is a repository, as the
        // programs that set up a new app make one.
        let agent = "ls > .seen; git init -q new-app; echo page > new-app/page; return 4";
        let ended = in_container(&dir, agent).output().unwrap();
        let said = String::from_utf8_lossy(&ended.stderr);
        assert_eq!(ended.status.code(), Some(4), "{said}");
        let told = String::from_utf8_lossy(&ended.stdout);
        assert!(told.contains("new-app was a repository"), "{told}");
        let back = sh(
            &dir,
            "git clone -q out.bundle back; cat back/.seen; cd back; git ls-files",
        );
        let back: Vec<_> = back.split_whitespace().collect();
        assert_eq!(back, ["a", "edit", ".seen", "a", "edit", "new-app/page"]);
    }

    #[test]
    fn commits_on_another_branch_come_back_too() {
        let dir = packed("branches");
        let agent = "git config user.name t; git config user.email t@example.invalid; \
                     echo 1 > one; git add one; git commit -qm first; \
                     git checkout -q -b side HEAD~1; echo 2 > two";
        assert!(in_container(&dir, agent).status().unwrap().success());
        let branches = sh(&dir, "git bundle list-heads out.bundle");
        for name in ["refs/heads/orb/1", "refs/heads/side"] {
            assert!(branches.contains(name), "{branches}");
        }
    }

    /// `docker stop` asks the script to end. Its work was lost, because the shell heard of it too late.
    #[test]
    fn an_agent_that_is_stopped_leaves_its_work() {
        let dir = packed("stopped-work");
        let agent = "echo half > half; exec sleep 60";
        let mut container = in_container(&dir, agent).spawn().unwrap();
        wait_for(&dir.join("work/half"));
        sh(&dir, &format!("kill -TERM {}", container.id()));
        let ended = container.wait().unwrap();
        assert_eq!(ended.code(), Some(143));
        let back = sh(&dir, "git clone -q out.bundle back; cat back/half");
        assert_eq!(back, "half\n");
    }

    /// The files that came back, or what the script said.
    fn came_back(dir: &Path, agent: &str) -> (Option<i32>, Vec<String>, String) {
        let ended = in_container(dir, agent).output().unwrap();
        let said = [ended.stdout, ended.stderr].concat();
        let said = String::from_utf8_lossy(&said).into_owned();
        assert!(dir.join("out.bundle").exists(), "nothing came back: {said}");
        let files = sh(dir, "git clone -q out.bundle back; git -C back ls-files");
        let files = files.lines().map(str::to_owned).collect();
        (ended.status.code(), files, said)
    }

    /// A git that was cut off leaves its locks, and a hook can refuse every commit.
    #[test]
    fn neither_a_lock_nor_a_hook_of_the_agent_keeps_its_work_back() {
        let dir = packed("locks");
        let agent = "git config user.name t; git config user.email t@example.invalid; \
                     echo 1 > one; git add one; git commit -qm mine; echo 2 > two; \
                     mkdir -p .git/hooks; printf '#!/bin/sh\nexit 1\n' > .git/hooks/prepare-commit-msg; \
                     chmod +x .git/hooks/prepare-commit-msg; \
                     : > .git/index.lock; : > .git/HEAD.lock; : > .git/refs/heads/orb/1.lock";
        let (_, files, said) = came_back(&dir, agent);
        assert_eq!(files, ["a", "edit", "one", "two"], "{said}");
    }

    #[test]
    fn files_of_an_agent_that_removed_the_repository_come_back() {
        let dir = packed("no-repository");
        let (_, files, said) = came_back(&dir, "rm -rf .git; echo n > n");
        assert_eq!(files, ["a", "edit", "n"], "{said}");
    }

    #[test]
    fn a_changed_submodule_is_not_said_to_come_back() {
        let dir = packed("submodule");
        // The project has `vendor` as a submodule, whose folder the agent gets empty.
        sh(
            &dir,
            "cd p; id=$(git rev-parse HEAD); \
             git update-index --add --cacheinfo 160000,$id,vendor; git commit -qm sub; \
             git bundle create -q ../in.bundle HEAD",
        );
        let agent = "mkdir -p vendor; git init -q vendor; echo fix > vendor/fix";
        let (_, files, said) = came_back(&dir, agent);
        assert!(said.contains("vendor is a submodule"), "{said}");
        assert!(!said.contains("its files come back"), "{said}");
        assert!(files.contains(&"vendor".to_owned()), "{files:?}");
    }

    /// `src\nx` was read as `src` and `x`, and the folder `src` was deleted.
    #[test]
    fn a_line_break_in_a_name_does_not_cost_another_folder() {
        let dir = packed("line-break");
        let agent = "mkdir src; echo keep > src/keep; app=$(printf 'src\\nx'); git init -q \"$app\"; \
                     echo in > \"$app/in\"";
        let (_, files, said) = came_back(&dir, agent);
        assert_eq!(files, ["a", "edit", "\"src\\nx/in\"", "src/keep"], "{said}");
    }

    /// Programs that set up an app make a repository of it, and a commit of that has a name and no files.
    #[test]
    fn an_app_that_the_agent_committed_as_a_repository_comes_back_with_its_files() {
        let dir = packed("scaffold");
        let agent = "git config --global user.name t; git config --global user.email t@example.invalid; \
                     git init -q app; echo page > app/page; (cd app; git add page; git commit -qm app); \
                     git add -A 2>/dev/null; git commit -qm 'with app'";
        let (_, files, said) = came_back(&dir, agent);
        assert_eq!(files, ["a", "app/page", "edit"], "{said}");
        assert!(!said.contains("submodule"), "{said}");
    }

    /// Git gives up on all files because of one of them, or cannot read what it kept in two parts.
    #[test]
    fn one_file_or_setting_does_not_cost_the_others() {
        for (name, agent) in [
            (
                "encoding",
                "echo '*.txt working-tree-encoding=none-such' > .gitattributes; echo n > n.txt",
            ),
            (
                "split",
                "git update-index --split-index; echo n > n.txt; : > .gitattributes; git add n.txt",
            ),
            (
                "machine-hook",
                "mkdir \"$HOME/hooks\"; printf '#!/bin/sh\\nexit 1\\n' > \"$HOME/hooks/reference-transaction\"; \
                 chmod +x \"$HOME/hooks/reference-transaction\"; echo n > n.txt; : > .gitattributes; \
                 printf '[core]\\nhooksPath = %s/hooks\\n' \"$HOME\" > \"$HOME/.gitconfig\"",
            ),
        ] {
            let dir = packed(name);
            let ended = in_container(&dir, agent).output().unwrap();
            let said = String::from_utf8_lossy(&ended.stderr).into_owned();
            let _ = std::fs::remove_file(dir.join(".gitconfig"));
            let files = sh(&dir, "git clone -q out.bundle back; git -C back ls-files");
            let files: Vec<_> = files.lines().collect();
            assert_eq!(
                files,
                [".gitattributes", "a", "edit", "n.txt"],
                "{name}: {said}"
            );
        }
    }

    #[test]
    fn a_file_that_the_agent_keeps_out_of_git_stays_out() {
        let dir = packed("excluded");
        let agent = "echo key.env >> .git/info/exclude; echo key > key.env; echo n > n";
        let (_, files, said) = came_back(&dir, agent);
        assert_eq!(files, ["a", "edit", "n"], "{said}");
    }

    /// Docker ends the container after its patience, and the work would go with it.
    #[test]
    fn an_agent_that_does_not_end_when_asked_leaves_its_work_too() {
        let dir = packed("stubborn");
        let agent = "trap '' TERM; echo half > half; while :; do sleep 0.1; done";
        let mut container = in_container(&dir, agent)
            .env("RECODE_ORB_PATIENCE", "1")
            .spawn()
            .unwrap();
        wait_for(&dir.join("work/half"));
        sh(&dir, &format!("kill -TERM {}", container.id()));
        assert_eq!(container.wait().unwrap().code(), Some(137));
        let back = sh(&dir, "git clone -q out.bundle back; cat back/half");
        assert_eq!(back, "half\n");
    }

    #[test]
    fn an_agent_that_could_not_begin_ends_as_one_that_never_ran() {
        let dir = temp_dir("no-project");
        let ended = in_container(&dir, ": > ran").output().unwrap();
        assert_eq!(ended.status.code(), Some(125));
        assert!(!dir.join("began").exists() && !dir.join("work/ran").exists());

        let dir = packed("began");
        let ended = in_container(&dir, "return 7").output().unwrap();
        assert_eq!(ended.status.code(), Some(7));
        assert!(dir.join("began").exists());
    }

    /// `debian:bookworm-slim` has neither, and `git` is missed first.
    #[test]
    fn an_image_without_git_or_recode_ends_as_one_that_never_ran() {
        let dir = temp_dir("bare");
        for (programs, missed) in [(":", "no git"), ("git() { :; }", "no recode")] {
            let bare = format!("{programs}; unset -f recode; {}", script());
            let out = bare_shell(&bare, &dir);
            assert_eq!(out.status.code(), Some(125), "{missed}");
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(said.contains(missed), "{said}");
        }
    }

    /// An older `recode` took the limit from a variable that it did not know, and spent what it liked.
    #[test]
    fn a_recode_that_cannot_keep_the_limit_does_not_begin() {
        let dir = packed("too-old");
        let old = "case $* in *--max-cost*) exit 2 ;; esac; : > ran";
        let bare = format!("recode() ( {old} ); {}", script());
        let ended = in_container(&dir, ":").output().unwrap();
        assert_eq!(ended.status.code(), Some(0), "one that can does");
        std::fs::remove_file(dir.join("began")).unwrap();

        let mut container = Command::new("/bin/sh");
        container.args(["-c", &bare]).current_dir(&dir);
        container.env("RECODE_ORB_WORK", dir.join("again"));
        let ended = container.output().unwrap();
        assert_eq!(ended.status.code(), Some(125));
        let said = String::from_utf8_lossy(&ended.stderr);
        assert!(said.contains("too old to keep a spending limit"), "{said}");
        assert!(!dir.join("began").exists() && !dir.join("ran").exists());
        assert!(!dir.join("again").exists(), "it was not even unpacked");
    }
}
