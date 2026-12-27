//! The look at a config folder for secrets, before anything in it is committed.
//!
//! It is of what Git would take now. What earlier commits have is looked at before a push
//! ([`recode_tape::outgoing`]).

use super::{SecretBlock, run_git_checked_raw};
use anyhow::Result;
use recode_tape::outgoing::{MAX_SCANNED_BYTES, credentials, shown_path, text_of};
use recode_tape::redact::redact_string;
use std::io::ErrorKind;
use std::path::Path;

#[derive(Debug, Default)]
pub(super) struct Scan {
    pub(super) findings: Vec<SecretBlock>,
    /// What was not looked at: the file, and why.
    pub(super) not_scanned: Vec<String>,
}

/// Look at every file in `dir` that Git tracks or would add. A list that Git cannot give is an error.
pub(super) fn scan(dir: &Path) -> Result<Scan> {
    let listed = run_git_checked_raw(
        dir,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    )?;
    let mut scan = Scan::default();
    for name in listed.split(|byte| *byte == 0) {
        if !name.is_empty() {
            scan.look_at(dir, &String::from_utf8_lossy(name));
        }
    }
    scan.findings.sort_by(|a, b| a.path.cmp(&b.path));
    scan.not_scanned.sort();
    scan.not_scanned.dedup();
    Ok(scan)
}

impl Scan {
    fn look_at(&mut self, dir: &Path, name: &str) {
        let mut finding = |reason: &str, kinds: Vec<&str>| {
            self.findings.push(SecretBlock {
                path: shown_path(name),
                reason: reason.to_string(),
                kinds: kinds.into_iter().map(str::to_string).collect(),
            });
        };
        if super::is_forbidden_filename(name) {
            return finding("forbidden credential or key filename", vec!["filename"]);
        }
        if credentials(name) > 0 {
            return finding("the name may be a credential", vec!["filename"]);
        }
        let bytes = match what_git_takes(&dir.join(name)) {
            Ok(bytes) => bytes,
            // It was removed since the last commit, so the next one does not have it.
            Err(Unread::Gone) => return,
            Err(Unread::Because(why)) => {
                self.not_scanned
                    .push(format!("{}: {why}", shown_path(name)));
                return;
            }
        };
        let text = text_of(&bytes);
        let mut kinds: Vec<_> = redact_string(&text).1;
        if kinds.is_empty() && credentials(&text) > 0 {
            kinds.push("credential");
        }
        kinds.sort_unstable();
        kinds.dedup();
        if !kinds.is_empty() {
            finding("file content matches secret pattern", kinds);
        }
    }
}

enum Unread {
    Gone,
    Because(String),
}

/// What Git stores of the file at `path`. Of a link that is where it leads, and not what is there.
fn what_git_takes(path: &Path) -> Result<Vec<u8>, Unread> {
    let unread = |error: std::io::Error| match error.kind() {
        ErrorKind::NotFound => Unread::Gone,
        _ => Unread::Because(format!("it could not be read ({error})")),
    };
    let about = std::fs::symlink_metadata(path).map_err(unread)?;
    if about.is_symlink() {
        let to = std::fs::read_link(path).map_err(unread)?;
        return Ok(to.to_string_lossy().into_owned().into_bytes());
    }
    if about.is_dir() {
        let why = "it is a repository of its own, and only the ID of its commit is sent";
        return Err(Unread::Because(why.to_owned()));
    }
    if !about.is_file() {
        return Err(Unread::Because("it is no file".to_owned()));
    }
    if about.len() > MAX_SCANNED_BYTES {
        return Err(Unread::Because("it is larger than 100 MB".to_owned()));
    }
    std::fs::read(path).map_err(unread)
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::MAX_SCANNED_BYTES;
    use std::fs;

    fn key() -> String {
        format!("sk-ant-api03-{}", "A".repeat(48))
    }

    #[test]
    fn a_folder_whose_files_git_cannot_list_is_not_called_clean() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        init_config_repo(dir, None).unwrap();
        fs::write(dir.join("notes.json"), key()).unwrap();
        fs::write(dir.join(".git/index"), "no index").unwrap();
        for looked in [
            collect_status(dir).map(|_| ()),
            push_config_repo(dir, None, true).map(|_| ()),
            push_config_repo(dir, None, false).map(|_| ()),
        ] {
            let error = looked.unwrap_err().to_string();
            assert!(error.contains("git ls-files"), "{error}");
        }
    }

    #[test]
    fn a_folder_without_a_repository_was_not_checked() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("notes.json"), key()).unwrap();
        let status = collect_status(folder.path()).unwrap();
        assert!(!status.initialized);
        assert_eq!(status.secret_check, SecretCheck::NotRun);
        let shown = status_text(&status);
        assert!(shown.contains("Secret check: not run"), "{shown}");
        assert!(!shown.contains("clean"), "{shown}");
    }

    #[test]
    fn a_key_is_found_in_a_large_file() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        init_config_repo(dir, None).unwrap();
        let large = "some words\n".repeat(200_000) + &key();
        fs::write(dir.join("notes.txt"), large).unwrap();
        let status = collect_status(dir).unwrap();
        assert_eq!(status.secret_check, SecretCheck::Found);
        assert_eq!(status.secret_findings[0].path, "notes.txt");
        let error = push_config_repo(dir, None, true).unwrap_err().to_string();
        assert!(error.contains("notes.txt"), "{error}");
        assert!(!error.contains(&key()), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_looked_at_as_what_git_sends_of_it() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        init_config_repo(dir, None).unwrap();
        // What is behind it stays here.
        let behind = tempfile::tempdir().unwrap();
        fs::write(behind.path().join("notes"), key()).unwrap();
        std::os::unix::fs::symlink(behind.path().join("notes"), dir.join("notes")).unwrap();
        let status = collect_status(dir).unwrap();
        assert_eq!(status.secret_check, SecretCheck::Clean, "{status:?}");

        std::os::unix::fs::symlink(format!("https://x/{}", key()), dir.join("other")).unwrap();
        let status = collect_status(dir).unwrap();
        assert_eq!(status.secret_check, SecretCheck::Found);
        assert_eq!(status.secret_findings[0].path, "other");
    }

    #[test]
    fn what_was_not_looked_at_is_named() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        init_config_repo(dir, None).unwrap();
        let large = fs::File::create(dir.join("large.bin")).unwrap();
        // It has no content on the disk.
        large.set_len(MAX_SCANNED_BYTES + 1).unwrap();
        let status = push_config_repo(dir, None, true).unwrap();
        assert_eq!(status.secret_check, SecretCheck::Incomplete);
        assert_eq!(status.not_scanned, ["large.bin: it is larger than 100 MB"]);
        let shown = status_text(&status) + &dry_run_text(&status);
        assert!(shown.contains("large.bin"), "{shown}");
        for wrong in ["check: clean", "passed"] {
            assert!(!shown.contains(wrong), "{shown}");
        }

        fs::remove_file(dir.join("large.bin")).unwrap();
        let status = push_config_repo(dir, None, true).unwrap();
        assert_eq!(status.secret_check, SecretCheck::Clean);
        assert!(status_text(&status).contains("Secret check: clean"));
    }
}
