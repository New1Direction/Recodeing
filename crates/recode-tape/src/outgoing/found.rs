//! Which of the texts in some files are new to the other side.

use super::content::{find, text_of};
use super::git::{Git, MISSING, not_checked};
use super::sent::Sent;
use super::{OutgoingError, TIME_LIMIT, in_place, shown_path};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

/// What is found is held to be compared. Beyond this it is not, and counts as new.
const MAX_HELD_BYTES: usize = 64 * 1024 * 1024;
/// How many files one `git` is asked for. A longer command may be refused.
const FILES_AT_ONCE: usize = 100;

/// The texts of each file that no version of it at the remote was seen to have.
type New = BTreeMap<String, HashSet<String>>;

/// `text` is a version of `files`.
fn leave_out(new: &mut New, files: &[String], text: &str) {
    find(text, &mut |_, text| {
        for file in files {
            if let Some(new) = new.get_mut(file) {
                new.remove(text);
            }
        }
    });
}

/// What has the shape of a credential in some files, by the path of each in its repository.
#[derive(Clone, Debug, Default)]
pub struct Found {
    /// The rules and the texts that they found.
    files: BTreeMap<String, BTreeSet<(&'static str, String)>>,
    held: usize,
    /// Some versions of these files at the remote are not on this computer, and were not compared.
    is_partly_compared: bool,
}

impl Found {
    /// Look at `text`, which is what the file at `path` has.
    pub fn look_at(&mut self, path: &str, text: &str) {
        let mut found = BTreeSet::new();
        find(text, &mut |rule, text| {
            let mut text = text.to_owned();
            if self.held + text.len() > MAX_HELD_BYTES {
                // No text is empty, so this one is on no other side.
                text.clear();
            }
            let bytes = text.len();
            if found.insert((rule, text)) {
                self.held += bytes;
            }
        });
        if !found.is_empty() {
            self.files.entry(path.to_owned()).or_default().extend(found);
        }
    }

    /// Leave out every text that `remote` of the repository at `folder` had in one of these files, in any
    /// version of it, when Git last saw it. This is for a look, not for a push: it does not reach the
    /// network and runs nothing that the project names. The paths here are those from `folder`.
    pub fn leave_out_sent(&mut self, folder: &Path, remote: &str) -> Result<(), OutgoingError> {
        if self.files.is_empty() {
            return Ok(());
        }
        let git = Git::new(folder, TIME_LIMIT).local();
        let sent = git.seen(remote)?;
        let within = git.within()?;
        let from_top = |(path, found)| (format!("{within}{path}"), found);
        let from_folder = |(path, found): (String, _)| {
            let path = path.strip_prefix(&within).unwrap_or(&path).to_owned();
            (path, found)
        };
        self.files = std::mem::take(&mut self.files)
            .into_iter()
            .map(from_top)
            .collect();
        let compared = self.compare(&git, &sent);
        self.files = std::mem::take(&mut self.files)
            .into_iter()
            .map(from_folder)
            .collect();
        compared
    }

    pub(super) fn add(&mut self, other: Self) {
        for (path, found) in other.files {
            self.files.entry(path).or_default().extend(found);
        }
        self.held += other.held;
        self.is_partly_compared |= other.is_partly_compared;
    }

    /// Why a text can be named here that the remote has: it is in a version that is only there.
    pub(super) fn not_compared(&self) -> Option<&'static str> {
        (self.is_partly_compared && !self.files.is_empty()).then_some(
            "The remote has earlier versions of these files that are not on this computer (a partial clone). They were not fetched, so a text that only they have counts as new. `git fetch --refetch --no-filter` gets them",
        )
    }

    /// [`Self::leave_out_sent`], for a repository that has `sent`.
    pub(super) fn compare(&mut self, git: &Git, sent: &Sent) -> Result<(), OutgoingError> {
        if self.files.is_empty() || matches!(sent, Sent::Nothing(_)) {
            return Ok(());
        }
        // Nothing is fetched for this, neither for a push.
        let git = &git.local();
        let texts =
            |found: &BTreeSet<(_, String)>| found.iter().map(|(_, text)| text.clone()).collect();
        let files = self.files.iter();
        let mut new: New = files
            .map(|(path, found)| (path.clone(), texts(found)))
            .collect();
        let paths: Vec<_> = self.files.keys().map(String::as_str).collect();
        let is_partial = git.is_partial()?;
        for paths in paths.chunks(FILES_AT_ONCE) {
            let versions = match git.versions(sent, paths) {
                Ok(versions) => versions,
                // Without the folders Git cannot say which versions there are.
                Err(OutgoingError::NotChecked(_)) if is_partial => {
                    self.is_partly_compared = true;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let missing = match is_partial {
                true => git.missing(sent, paths)?,
                false => HashSet::new(),
            };
            let (elsewhere, here): (Vec<_>, Vec<_>) =
                versions.keys().partition(|id| missing.contains(*id));
            self.is_partly_compared |= !elsewhere.is_empty();
            let ids = here.iter().map(|id| format!("{id}\n")).collect();
            let found = (new, None);
            let (left, missing) = git.objects(ids, found, move |(new, missing), object| {
                let files = versions.get(&object.id).map_or(&[][..], Vec::as_slice);
                if object.kind == MISSING {
                    *missing = Some(object.id);
                } else if let Some(content) = object.content {
                    leave_out(new, files, &text_of(&content));
                }
            })?;
            new = left;
            if let Some(id) = missing {
                if !is_partial {
                    return Err(not_checked(&format!("git cat-file: {id} missing")));
                }
                self.is_partly_compared = true;
            }
        }
        self.files.retain(|path, found| {
            found.retain(|(_, text)| new.get(path).is_some_and(|new| new.contains(text)));
            !found.is_empty()
        });
        Ok(())
    }

    /// One line for each file, without the credential.
    pub fn lines(&self) -> Vec<String> {
        let lines = self.files.iter().map(|(path, found)| {
            let rules: BTreeSet<_> = found.iter().map(|(rule, _)| rule).collect();
            in_place(&shown_path(path), rules.len())
        });
        lines.collect()
    }
}
