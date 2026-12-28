//! The check of a folder that a program uploads.

use super::git::{Git, not_checked};
use super::sent::Sent;
use super::{
    MAX_SCANNED_BYTES, OutgoingError, Places, TIME_LIMIT, credentials, shown_path, text_of,
};
use crate::checkout::Checkout;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Refuse unless every file in `folder`, which is the checkout of a commit, was looked at and has no
/// credential. This is for a program that uploads the folder: nobody here knows which files it takes, so all
/// of them count, those that Git ignores or does not know too. Only Git's own `.git` stays out, and a link
/// that leads there or out of the folder is refused, since the program can follow it. In a file of the
/// commit, what `remote` has in the same file already does not count.
pub fn check_folder(folder: &Path, remote: Option<&str>) -> Result<(), OutgoingError> {
    check_within(&Git::new(folder, TIME_LIMIT), remote, text_at)
}

/// Project-anchored [`check_folder`] for a verified [`Checkout`] (never reads `<worktree>/.git`).
pub fn check_folder_checkout(
    checkout: &Checkout,
    remote: Option<&str>,
) -> Result<(), OutgoingError> {
    check_within(&Git::for_checkout(checkout, TIME_LIMIT), remote, text_at)
}

/// [`check_folder`], with what gives the text of a file at a path below a folder.
fn check_within(git: &Git, remote: Option<&str>, text_at: TextAt) -> Result<(), OutgoingError> {
    let listed = git.output(&["ls-files", "-z"])?;
    let listed =
        listed.ok_or_else(|| not_checked("Git cannot say which files are in the commit"))?;
    let root_source = git.real_folder.unwrap_or(git.folder);
    let root = fs::canonicalize(root_source).map_err(|error| not_checked(&error.to_string()))?;
    let up_to = git.ends();
    // Aside, so that one file that takes long does not take longer than there is time.
    let looked = git.aside(move || look_through(&root, &listed, up_to, text_at))?;
    git.left()?;
    let (in_commit, mut places) = looked?;

    let sent = match remote {
        Some(remote) => {
            let head = git.answer(&["rev-parse", "--verify", "--quiet", "HEAD"])?;
            git.sent(remote, &head)?
        }
        None => vec![Sent::Nothing(None)],
    };
    for sent in &sent {
        places.add(in_commit.clone().beyond(git, sent)?);
        let remote = remote.unwrap_or_default();
        if let Some(why) = sent.doubt(remote, "What it has already counts too") {
            places.whole = Some(why);
        }
    }
    places.result().map_err(OutgoingError::in_another_way)
}

type TextAt = fn(&Path, &Path) -> Result<String, String>;

/// What is in the files below `root`: first in those that `listed` has, which are in the commit, and then in
/// all others. It stops before a file that would be read after `up_to`: by then nobody waits for it.
fn look_through(
    root: &Path,
    listed: &[u8],
    up_to: Instant,
    text_at: TextAt,
) -> Result<(Places, Places), OutgoingError> {
    let committed: HashSet<_> = listed.split(|byte| *byte == 0).collect();
    let (mut in_commit, mut beside) = (Places::default(), Places::default());
    let mut folders = vec![PathBuf::new()];
    while let Some(below) = folders.pop() {
        let entries = fs::read_dir(root.join(&below));
        let entries = entries.map_err(|error| unread(&below, &error))?;
        for entry in entries {
            if Instant::now() >= up_to {
                return Err(not_checked("there was no time left"));
            }
            let entry = entry.map_err(|error| unread(&below, &error))?;
            let path = below.join(entry.file_name());
            if path.as_os_str() == ".git" {
                continue;
            }
            let kind = entry.file_type().map_err(|error| unread(&path, &error))?;
            let is_known = committed.contains(path.as_os_str().as_encoded_bytes());
            let places = if is_known || kind.is_dir() {
                &mut in_commit
            } else {
                &mut beside
            };
            let name = path.to_string_lossy().into_owned();
            if credentials(&entry.file_name().to_string_lossy()) > 0 {
                places.named.insert(name.clone());
            }
            if kind.is_dir() {
                folders.push(path);
                continue;
            }
            match text_at(root, &path) {
                Ok(text) => places.files.look_at(&name, &text),
                Err(problem) => {
                    let line = format!("{}: not checked, {problem}", shown_path(&name));
                    places.unchecked.insert(line);
                }
            }
        }
    }
    Ok((in_commit, beside))
}

fn unread(path: &Path, error: &std::io::Error) -> OutgoingError {
    let path = shown_path(&path.to_string_lossy());
    not_checked(&format!("`{path}` could not be read ({error})"))
}

/// What would be sent of the file at `path` below `root`. An error says why that is not known.
fn text_at(root: &Path, path: &Path) -> Result<String, String> {
    let full = root.join(path);
    let unread = |error: std::io::Error| format!("it could not be read ({error})");
    let meta = fs::symlink_metadata(&full).map_err(unread)?;
    if meta.is_symlink() {
        // A program can take what is behind it. Below the folder that is looked at under its own name, except
        // for Git's own files: they have the login in the address of a remote.
        if let Ok(target) = fs::canonicalize(&full) {
            let Ok(below) = target.strip_prefix(root) else {
                return Err("it is a link to something outside the folder".to_owned());
            };
            if below.starts_with(".git") {
                return Err("it is a link to the own files of Git".to_owned());
            }
        }
        let target = fs::read_link(&full).map_err(unread)?;
        return Ok(target.to_string_lossy().into_owned());
    }
    if !meta.is_file() {
        return Err("it is not a file".to_owned());
    }
    if meta.len() > MAX_SCANNED_BYTES {
        return Err("it is larger than 100 MB".to_owned());
    }
    let bytes = fs::read(&full).map_err(unread)?;
    Ok(text_of(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn one_file_does_not_take_longer_than_there_is_time() {
        let folder = tempfile::tempdir().unwrap();
        let git = Git::new(folder.path(), Duration::from_secs(2));
        assert!(git.output(&["init", "-q"]).unwrap().is_some());
        fs::write(folder.path().join("app.js"), "start()").unwrap();
        let slow: TextAt = |_, _| {
            thread::sleep(Duration::from_secs(30));
            Ok(String::new())
        };
        let started = Instant::now();
        let looked = check_within(&git, None, slow);
        assert!(started.elapsed() < Duration::from_secs(15));
        assert!(
            matches!(looked, Err(OutgoingError::TooLong(2))),
            "{looked:?}"
        );
        let quick = Git::new(folder.path(), Duration::from_secs(20));
        check_within(&quick, None, text_at).unwrap();
    }
}
