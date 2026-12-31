//! What a look finds to be different from the look before it.

use super::{LINK, MOST_AFTER_A_CALL, Now, Seen, Side, State, folder_of, is_private};
use crate::checkout::{Checkout, List, blob_id};
use crate::trace::{Change, Held, Why};
use recode_ext::turn_undo::{Changes, FileSeen, View};
use recode_tape::redact::is_clean_str;
use std::collections::{BTreeMap, BTreeSet};

/// When a look finds more changed files than this, those that Git has are not copied, as after a `git checkout`.
const MANY: usize = 64;

/// A file that is not as the turn began, as it was told last.
pub(super) struct Told {
    key: Key,
    first: Side,
    now: Side,
}

/// Tells one version of a file from another.
#[derive(PartialEq, Eq)]
enum Key {
    Content(Option<String>),
    Seen(Option<Seen>),
}

#[derive(Default)]
pub(super) struct Found {
    pub commit: Option<String>,
    pub changed: Vec<Change<'static>>,
    pub doubt: Vec<String>,
}

/// A file that has changed since it was told last, if it ever was.
struct New<'a> {
    path: &'a str,
    key: Key,
    last: Option<Told>,
    /// As the turn began.
    first: Side,
    now: Side,
}

/// Files that are as Git lists them, with the ids that it has for them.
type Ids = BTreeMap<String, Side>;

pub(super) fn tell(state: &mut State, now: &mut Now, changes: &Changes<'_>) -> Found {
    let mut found = Found {
        commit: now.other_commit(),
        ..Found::default()
    };
    let missed = changes.missed.iter().filter(|name| !name.ends_with('/'));
    let missed: Vec<&str> = missed.map(String::as_str).collect();
    let captured = changes.files.iter().map(|file| &*file.path);
    let is_much = changes.files.len() + missed.len() > MANY;
    let asked = captured.filter(|_| is_much).chain(missed.iter().copied());
    let (mut before_ids, mut now_ids) = now.listed(&asked.collect(), changes);

    let mode = |view: &View<'_>, path: &str| view.file(path).and_then(|file| file.mode);
    let captured = changes.files.iter().map(|file| {
        let key = Key::Content(file.after_blob.clone());
        (&*file.path, key, (file.before_mode, file.after_mode))
    });
    let missed = missed.iter().map(|path| {
        let key = Key::Seen(changes.now.file(path).as_ref().map(Seen::of));
        let modes = (mode(&changes.before, path), mode(&changes.now, path));
        (*path, key, modes)
    });
    let mut told = BTreeMap::new();
    let mut new = Vec::new();
    let mut room = MOST_AFTER_A_CALL;
    for (path, key, modes) in captured.chain(missed) {
        if !is_clean_str(path) {
            now.doubts(folder_of(path), &mut found);
            continue;
        }
        let last = match now.told.remove(path) {
            Some(last) if last.key == key => {
                told.insert(path.to_owned(), last);
                continue;
            }
            last => last,
        };
        let first = last.as_ref().map(|last| last.first.clone());
        let first = first
            .or_else(|| before_ids.remove(path))
            .unwrap_or_else(|| state.side(&changes.before, path, modes.0, None, &mut room));
        let like = changes.before.content(path);
        let side = now_ids.remove(path);
        let side = side.unwrap_or_else(|| state.side(&changes.now, path, modes.1, like, &mut room));
        new.push(New {
            path,
            key,
            last,
            first,
            now: side,
        });
    }
    now.found_in_git(&mut new, changes);
    for New {
        path,
        key,
        last,
        first,
        now,
    } in new
    {
        let before = last.map_or_else(|| first.clone(), |last| last.now);
        found.change(path, before, now.clone());
        told.insert(path.to_owned(), Told { key, first, now });
    }
    // What is no longer different is as the turn began.
    for (path, last) in std::mem::take(&mut now.told) {
        found.change(&path, last.now, last.first);
    }
    now.told = told;

    let doubt = changes.missed.iter().filter(|name| name.ends_with('/'));
    for folder in doubt {
        let is_named = is_clean_str(folder);
        let folder = if is_named {
            folder.clone()
        } else {
            folder_of(folder)
        };
        now.doubts(folder, &mut found);
    }
    found
}

impl Now {
    /// The commit that is checked out, when it is another one than was told last.
    fn other_commit(&mut self) -> Option<String> {
        let commit = self.checkout.as_ref()?.commit_now();
        if commit == self.commit {
            return None;
        }
        self.commit.clone_from(&commit);
        // One that cannot be told is not another one.
        commit
    }

    fn doubts(&mut self, folder: String, found: &mut Found) {
        if self.doubt.insert(folder.clone()) {
            found.doubt.push(folder);
        }
    }

    /// What Git has of the files `asked`: as the turn began, and now.
    fn listed(&self, asked: &BTreeSet<&str>, changes: &Changes<'_>) -> (Ids, Ids) {
        let Some(checkout) = self.checkout.as_ref().filter(|_| !asked.is_empty()) else {
            return Default::default();
        };
        let later = checkout
            .is_written_again()
            .then(|| Checkout::open(changes.now.root()));
        let now = later.flatten();
        let now = now.map(|later| ids(&later, asked, &changes.now));
        (
            ids(checkout, asked, &changes.before),
            now.unwrap_or_default(),
        )
    }

    /// Git can have what may not be copied here.
    fn found_in_git(&self, new: &mut [New<'_>], changes: &Changes<'_>) {
        let is_bare = |side: &Side| matches!(side.0, Held::Without { .. });
        let bare = new
            .iter()
            .filter(|new| is_bare(&new.now) || new.last.is_none() && is_bare(&new.first));
        let bare: BTreeSet<&str> = bare.map(|new| new.path).collect();
        let (mut before, mut now) = self.listed(&bare, changes);
        for new in new {
            if new.last.is_none()
                && is_bare(&new.first)
                && let Some(id) = before.remove(new.path)
            {
                new.first = id;
            }
            if is_bare(&new.now)
                && let Some(id) = now.remove(new.path)
            {
                new.now = id;
            }
        }
    }
}

impl Found {
    pub fn is_nothing(&self) -> bool {
        self.commit.is_none() && self.changed.is_empty() && self.doubt.is_empty()
    }

    fn change(&mut self, path: &str, before: Side, now: Side) {
        if before != now {
            let path = path.to_owned().into();
            self.changed
                .push(Change(path, before.0, now.0, before.1, now.1));
        }
    }
}

impl State {
    /// What was in the file `path` when `view` was taken. `like` is another version of it.
    fn side(
        &mut self,
        view: &View<'_>,
        path: &str,
        mode: Option<u32>,
        like: Option<&[u8]>,
        room: &mut u64,
    ) -> Side {
        let file = view.file(path);
        let Some(bytes) = view.content(path) else {
            return match file {
                Some(file) => self.held(view.root(), &file, room),
                None if view.lacks(path) => (Held::Gone, None),
                None => {
                    let nothing = Seen {
                        bytes: 0,
                        time: None,
                    };
                    (nothing.without(Why::Unread), None)
                }
            };
        };
        let seen = file.as_ref().map(Seen::of).unwrap_or(Seen {
            bytes: bytes.len() as u64,
            time: None,
        });
        if is_private(path) {
            return (seen.without(Why::Private), mode);
        }
        (self.copy(bytes, like, seen), mode)
    }
}

/// The files `asked` that are in `view` as `checkout` lists them.
fn ids(checkout: &Checkout, asked: &BTreeSet<&str>, view: &View<'_>) -> Ids {
    let listed = |list: &List| {
        let (mut entries, mut ids) = (list.entries(), Ids::new());
        while let Some(entry) = entries.next_entry() {
            let path = entry.path.strip_prefix(checkout.within.as_bytes());
            let path = path.and_then(|path| std::str::from_utf8(path).ok());
            let Some(path) = path.filter(|path| asked.contains(path) && !entry.is_undecided) else {
                continue;
            };
            let is_same = |file: &FileSeen<'_>| {
                let time = file.modified.and_then(super::nanos);
                match time.and_then(|time| entry.compare(file.size, time)) {
                    Some(is_same) => is_same,
                    // Git writes the files right before its list.
                    None => view
                        .content(path)
                        .is_some_and(|bytes| blob_id(bytes, entry.id.len()) == entry.id),
                }
            };
            if let Some(file) = view.file(path).filter(is_same) {
                let link = if entry.is_link() { LINK } else { 0 };
                let mode = file.mode.map(|mode| mode | link);
                let id = hex::encode(entry.id);
                ids.insert(path.to_owned(), (Held::Git(id.into()), mode));
            }
        }
        ids
    };
    checkout.list.as_ref().map(listed).unwrap_or_default()
}
