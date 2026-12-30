//! What to tell the model when a confined command's output shows the booth refused something:
//! which credential stores it may not read, where it may write, and that a command which needs
//! the network or a path outside the project can ask to run outside the sandbox.
//!
//! Limits: this reads the command's output for the messages a refusal usually prints. A program
//! that words its failure differently gets no hint, and a program that prints one of these
//! messages for another reason gets a hint it did not need.

use std::path::{Path, PathBuf};

/// A confined command's output, and what the booth was told to allow.
pub(super) struct Refused<'a> {
    pub root: &'a Path,
    pub writable: &'a [PathBuf],
    pub protected: &'a [PathBuf],
    /// The booth keeps what git runs later read-only under the project.
    pub git_guard: bool,
    /// The credential stores the booth hides from the command.
    pub unreadable: &'a [PathBuf],
    /// The project is the person's home folder, or holds it.
    pub holds_home: bool,
    /// The booth keeps the command off the network, or lets it reach this machine only.
    pub network_off: bool,
    pub stdout: &'a str,
    pub stderr: &'a str,
}

/// What a write the booth refused prints: Seatbelt on macOS; Landlock or a read-only mount on Linux.
const REFUSED_WRITE: [&str; 3] = [
    "Operation not permitted",
    "Permission denied",
    "Read-only file system",
];

/// What a read inside a hidden store can print besides a refusal: a program that tries several
/// names for a key reports the last one as missing (`ssh-keygen` does). It counts only on a line
/// that names a hidden store, which exists.
const HIDDEN_READ: &str = "No such file or directory";

/// Whether `line` names `.git` or something inside it, and not `.gitignore` or `.github`.
fn names_git(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    line.match_indices(".git").any(|(at, found)| {
        let after = line[at + found.len()..].chars().next();
        !after.is_some_and(|next| next.is_alphanumeric() || "._-".contains(next))
    })
}

/// Whether `line` names `store` or something inside it. The output may reach the store through
/// a symlink (`/var` is `/private/var` on macOS), so the store's last two components are matched,
/// and only as whole components.
fn names_store(line: &str, store: &Path) -> bool {
    let parts: Vec<_> = store.components().rev().take(2).collect();
    let tail: PathBuf = parts.into_iter().rev().collect();
    let needle = format!("/{}", tail.display());
    line.match_indices(&needle).any(|(at, _)| {
        line[at + needle.len()..]
            .chars()
            .next()
            .is_none_or(|next| !(next.is_alphanumeric() || "._-".contains(next)))
    })
}

/// What a program prints when it cannot reach the network, lower case. Looked for only while
/// the booth keeps the network off, when a connection that fails was refused by the booth.
const REFUSED_NETWORK: [&str; 17] = [
    "could not resolve host",
    "error connecting to",
    "enotfound",
    "eai_again",
    "name resolution",
    "nodename nor servname",
    "failed to lookup address",
    "failed to look up address",
    "network is unreachable",
    "no route to host",
    // curl to an address, Go, wget, psql, Node, Docker.
    "couldn't connect to server",
    "failed to connect to",
    "no such host",
    "unable to resolve host",
    "could not translate host name",
    "connect eperm",
    "cannot connect to the docker daemon",
];

/// Why a write to git's own files was refused inside the project, and what to do about it.
const GIT_GUARD_NOTE: &str = "In the booth nothing named `.git` can be made or changed, in the project or in the temp folder, and git's hooks, settings (`.git/config`), submodule and worktree folders stay as they are: git runs what they hold later. Committing, branching, stashing and tagging still work, and a folder that holds a repository can be deleted. A command that needs more (`git config`, `git init`, `git clone`, a branch's upstream, a submodule or a worktree) can be sent again with `outside_sandbox: true`.\n";

/// What stays as it is when the project is the home folder.
const HOME_NOTE: &str = if cfg!(target_os = "macos") {
    "The project is the person's home folder. In it, names that start with a dot, `Library`, `Applications` and the folders with programs stay as they are: other programs run or read what they hold.\n"
} else {
    "The project is the person's home folder. In it, names that start with a dot and the folders with programs stay as they are: other programs run or read what they hold. A command cannot add a file or folder directly in the home folder either, only in the folders there; the file tools can.\n"
};

/// How a command that needs more than the booth allows can get it.
const OUTSIDE_SANDBOX_NOTE: &str = "If the command needs the network or a path outside the project, send it again with `outside_sandbox: true`. The person is asked to approve it first, so ask only for a command the task needs.\n";

/// For a confined command whose output shows a refusal: which credential stores it may not read,
/// so it does not look for another way in; the folders it may write, so the next attempt puts
/// build output and scratch files there instead of guessing; and how to ask to leave the booth
/// when the command needs the network or a path outside the project.
pub(super) fn booth_hint(seen: &Refused<'_>) -> Option<String> {
    let Refused {
        root,
        writable,
        protected,
        git_guard,
        unreadable,
        holds_home,
        network_off,
        stdout,
        stderr,
    } = *seen;
    let network_refused = network_off
        && stdout.lines().chain(stderr.lines()).any(|line| {
            let line = line.to_ascii_lowercase();
            REFUSED_NETWORK.iter().any(|message| line.contains(message))
        });
    let mut hidden: Vec<&Path> = Vec::new();
    let mut writes_refused = false;
    let mut git_refused = false;
    for line in stdout.lines().chain(stderr.lines()) {
        let refused = REFUSED_WRITE.iter().any(|message| line.contains(message));
        if !refused && !line.contains(HIDDEN_READ) {
            continue;
        }
        git_refused |= git_guard && refused && names_git(line);
        let named: Vec<&Path> = unreadable
            .iter()
            .map(PathBuf::as_path)
            .filter(|store| names_store(line, store))
            .collect();
        writes_refused |= refused && named.is_empty();
        for store in named {
            if !hidden.contains(&store) {
                hidden.push(store);
            }
        }
    }
    let mut hint = String::new();
    if !hidden.is_empty() {
        let list: Vec<String> = hidden
            .iter()
            .map(|store| store.display().to_string())
            .collect();
        hint.push_str(&format!(
            "Commands in the booth may not read {}: they hold credentials \
             (`gate.hide_credentials`). Do not look for another way to read them. If the task \
             itself needs one of them, such as signing a commit, send the command again with \
             `outside_sandbox: true`: the person decides.\n",
            list.join(", ")
        ));
    }
    if writes_refused {
        hint.push_str(&booth_write_note(root, writable, protected));
        if holds_home {
            hint.push_str(HOME_NOTE);
        }
    }
    if git_refused {
        hint.push_str(GIT_GUARD_NOTE);
    }
    if network_refused {
        hint.push_str("The booth keeps this command off the network.\n");
    }
    if writes_refused || network_refused {
        hint.push_str(OUTSIDE_SANDBOX_NOTE);
    }
    (!hint.is_empty()).then(|| format!("\n--- booth ---\n{hint}"))
}

/// The folders the booth lets a command write.
fn booth_write_note(root: &Path, writable: &[PathBuf], protected: &[PathBuf]) -> String {
    // The booth allows the temp folder this names: TMPDIR, else the system's per-user one.
    let temp: PathBuf = std::env::temp_dir().components().collect();
    let except = if protected.is_empty() {
        ""
    } else {
        " (except its protected paths)"
    };
    let more: String = writable
        .iter()
        .map(|folder| format!(", {}", folder.display()))
        .collect();
    format!(
        "The booth lets this command write only under {}{except}{more} and the temp folder {}. \
         Put build output and scratch files there, such as CARGO_TARGET_DIR={}.\n",
        root.display(),
        temp.display(),
        temp.join("cargo-target").display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hint_with(
        network_off: bool,
        hidden: &[PathBuf],
        stdout: &str,
        stderr: &str,
    ) -> Option<String> {
        booth_hint(&Refused {
            root: Path::new("/w/app"),
            writable: &[],
            protected: &[],
            git_guard: false,
            unreadable: hidden,
            holds_home: false,
            network_off,
            stdout,
            stderr,
        })
    }

    #[test]
    fn a_refused_write_to_gits_own_files_says_what_is_kept_and_how_to_ask() {
        let refused = |git_guard: bool, stderr: &str| {
            booth_hint(&Refused {
                root: Path::new("/w/app"),
                writable: &[],
                protected: &[],
                git_guard,
                unreadable: &[],
                holds_home: false,
                network_off: true,
                stdout: "",
                stderr,
            })
            .unwrap_or_default()
        };
        // What git prints when it may not write its settings, and what `git init` prints.
        let config = "error: could not write config file .git/config: Operation not permitted";
        let init = "/w/app/vendor/.git: Operation not permitted";

        for line in [config, init] {
            let hint = refused(true, line);
            assert!(hint.contains("nothing named `.git` can be made"), "{hint}");
            assert!(hint.contains("`outside_sandbox: true`"), "{hint}");
        }
        assert!(!refused(false, config).contains("nothing named `.git`"));
        for other in [
            "cp: /etc/x: Operation not permitted",
            "sh: /w/app/.github/workflows/ci.yml: Operation not permitted",
            "sh: /w/app/.gitignore: Operation not permitted",
        ] {
            assert!(!refused(true, other).contains("named `.git`"), "{other}");
        }
    }

    #[test]
    fn a_refused_read_of_a_credential_store_is_explained_as_such_and_not_as_a_write() {
        let hidden = [
            PathBuf::from("/Users/a/.ssh"),
            PathBuf::from("/private/var/h/.aws"),
        ];
        let hint = |stdout: &str, stderr: &str| hint_with(true, &hidden, stdout, stderr);

        let read = hint("", "ls: /Users/a/.ssh: Operation not permitted\n").unwrap();
        assert!(read.contains("may not read /Users/a/.ssh"), "{read}");
        assert!(!read.contains("write only under"), "{read}");
        // Reached through /var, which is /private/var.
        let via = hint(
            "",
            "cat: /var/h/.aws/credentials: Operation not permitted\n",
        )
        .unwrap();
        assert!(via.contains("may not read /private/var/h/.aws"), "{via}");
        assert!(
            !via.contains("/Users/a/.ssh"),
            "only what was refused: {via}"
        );
        // A name that only begins like a store is not that store.
        let other = hint("", "ls: /Users/a/.sshd: Operation not permitted\n").unwrap();
        assert!(!other.contains("may not read"), "{other}");

        let both = hint(
            "touch: /etc/x: Operation not permitted\n",
            "ls: /Users/a/.ssh: Operation not permitted\n",
        )
        .unwrap();
        assert!(
            both.contains("may not read") && both.contains("write only under"),
            "{both}"
        );
        let write = hint("", "touch: /etc/x: Operation not permitted\n").unwrap();
        assert!(!write.contains("may not read") && write.contains("write only under"));
        assert!(hint("fine\n", "").is_none());
    }

    #[test]
    fn a_refused_network_call_points_at_asking_to_run_outside_the_sandbox() {
        for stderr in [
            "curl: (6) Could not resolve host: api.github.com\n",
            "error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com\n",
            "npm error code ENOTFOUND\nnpm error errno ENOTFOUND\n",
            "fatal: unable to access 'https://github.com/o/r/': Could not resolve host: github.com\n",
            "pip: Temporary failure in name resolution\n",
            "ssh: connect to host example.com port 22: Network is unreachable\n",
            "curl: (7) Failed to connect to 127.0.0.1 port 64950 after 0 ms: Couldn't connect to server\n",
            "go: dial tcp: lookup proxy.golang.org: no such host\n",
            "wget: unable to resolve host address 'example.com'\n",
            "psql: error: could not translate host name \"db\" to address\n",
            "Error: connect EPERM 127.0.0.1:3000 - Local (0.0.0.0:0)\n",
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock.\n",
        ] {
            let hint = hint_with(true, &[], "", stderr).unwrap();

            assert!(hint.contains("`outside_sandbox: true`"), "{stderr}: {hint}");
            assert!(hint.contains("network"), "{stderr}: {hint}");
            assert!(!hint.contains("write only under"), "{stderr}: {hint}");
        }
    }

    #[test]
    fn a_network_failure_is_not_blamed_on_the_booth_when_the_booth_allows_the_network() {
        let hint = hint_with(
            false,
            &[],
            "",
            "curl: (6) Could not resolve host: api.github.com\n",
        );

        assert_eq!(hint, None);
    }

    #[test]
    fn a_refused_write_points_at_asking_to_run_outside_the_sandbox_too() {
        let hint = hint_with(false, &[], "", "touch: /etc/x: Operation not permitted\n").unwrap();

        assert!(hint.contains("write only under"), "{hint}");
        assert!(hint.contains("`outside_sandbox: true`"), "{hint}");
    }

    #[test]
    fn a_hidden_credential_store_says_how_a_task_that_needs_it_can_ask() {
        let hidden = [PathBuf::from("/Users/a/.ssh")];

        // What git prints when `ssh-keygen` cannot read a signing key in a hidden `~/.ssh`.
        let signing = "error: Couldn't load public key /Users/a/.ssh/id_sign.pub: \
                       No such file or directory?\n\nfatal: failed to write commit object\n";

        let hint = hint_with(true, &hidden, "", signing).unwrap();
        let elsewhere = hint_with(
            true,
            &hidden,
            "",
            "cat: /w/app/x: No such file or directory\n",
        );

        assert_eq!(elsewhere, None, "a missing file that is in no store");
        assert!(hint.contains("may not read /Users/a/.ssh"), "{hint}");
        assert!(
            hint.contains("Do not look for another way"),
            "a store is not to be worked around: {hint}"
        );
        assert!(
            hint.contains("`outside_sandbox: true`"),
            "signing a commit needs the key, and the person can allow it: {hint}"
        );
        assert!(!hint.contains("write only under"), "{hint}");
    }
}
