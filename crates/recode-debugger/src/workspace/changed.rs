//! What a look finds to be different from the look before it.

use super::{LINK, MOST_AFTER_A_CALL, Now, Seen, State, is_private};
use crate::checkout::{Checkout, List, blob_id};
use crate::trace::{Change, Held, Why};
use recode_ext::turn_undo::{Changes, FileSeen, View};
use std::collections::{BTreeMap, BTreeSet};

/// When a look finds more changed files than this, those that Git has are not copied, as after a `git checkout`.
const MANY: usize = 64;

/// A file that is not as the turn began, as it was told last.
pub(super) struct Told {
    key: Key,
    first: (Held<'static>, Option<u32>),
    now: (Held<'static>, Option<u32>),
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

impl Found {
    pub fn is_nothing(&self) -> bool {
        self.commit.is_none() && self.changed.is_empty() && self.doubt.is_empty()
    }
}

/// Files that are as Git lists them, with the ids that it has for them.
type Ids = BTreeMap<String, (Held<'static>, Option<u32>)>;

pub(super) fn tell(state: &mut State, now: &mut Now, changes: &Changes<'_>) -> Found {
    let mut found = Found::default();
    let mut before_ids = Ids::new();
    let mut now_ids = Ids::new();
    let missed = changes.missed.iter().filter(|name| !name.ends_with('/'));
    let missed: Vec<&str> = missed.map(String::as_str).collect();
    let is_much = changes.files.len() + missed.len() > MANY;
    if let Some(checkout) = &now.checkout {
        let commit = checkout.commit_now();
        if commit != now.commit {
            now.commit.clone_from(&commit);
            // One that cannot be told is not another one.
            found.commit = commit;
        }
        let captured = changes.files.iter().map(|file| &*file.path);
        let asked = captured.filter(|_| is_much).chain(missed.iter().copied());
        let asked: BTreeSet<&str> = asked.collect();
        if !asked.is_empty() {
            before_ids = ids(checkout, &asked, &changes.before);
            if checkout.is_written_again()
                && let Some(later) = Checkout::open(changes.now.root())
            {
                now_ids = ids(&later, &asked, &changes.now);
            }
        }
    }

    let mut told = BTreeMap::new();
    let mut room = MOST_AFTER_A_CALL;
    let captured = changes.files.iter().map(|file| {
        let modes = (file.before_mode, file.after_mode);
        (&*file.path, Key::Content(file.after_blob.clone()), modes)
    });
    let mode = |view: &View<'_>, path: &str| view.file(path).and_then(|file| file.mode);
    let missed = missed.iter().map(|path| {
        let key = Key::Seen(changes.now.file(path).as_ref().map(Seen::of));
        (
            *path,
            key,
            (mode(&changes.before, path), mode(&changes.now, path)),
        )
    });
    for (path, key, modes) in captured.chain(missed) {
        let last = now.told.remove(path);
        if let Some(last) = last.as_ref().filter(|last| last.key == key) {
            let (first, now) = (last.first.clone(), last.now.clone());
            told.insert(path.to_owned(), Told { key, first, now });
            continue;
        }
        let first = match &last {
            Some(last) => last.first.clone(),
            None => {
                let id = before_ids.remove(path);
                id.unwrap_or_else(|| state.side(&changes.before, path, modes.0, None, &mut room))
            }
        };
        let id = now_ids.remove(path);
        let like = changes.before.content(path);
        let side = id.unwrap_or_else(|| state.side(&changes.now, path, modes.1, like, &mut room));
        let before = last.map_or_else(|| first.clone(), |last| last.now);
        found.change(path, before, side.clone());
        told.insert(
            path.to_owned(),
            Told {
                key,
                first,
                now: side,
            },
        );
    }
    // What is no longer different is as the turn began.
    for (path, last) in std::mem::take(&mut now.told) {
        found.change(&path, last.now, last.first);
    }
    now.told = told;

    let doubt = changes.missed.iter().filter(|name| name.ends_with('/'));
    for folder in doubt {
        if now.doubt.insert(folder.clone()) {
            found.doubt.push(folder.clone());
        }
    }
    found
}

impl Found {
    fn change(
        &mut self,
        path: &str,
        before: (Held<'static>, Option<u32>),
        now: (Held<'static>, Option<u32>),
    ) {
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
    ) -> (Held<'static>, Option<u32>) {
        let file = view.file(path);
        let Some(bytes) = view.content(path) else {
            return match file {
                Some(file) => self.read(view.root(), &file, room),
                None if view.lacks(path) => (Held::Gone, None),
                None => (
                    Seen {
                        bytes: 0,
                        time: None,
                    }
                    .without(Why::Unread),
                    None,
                ),
            };
        };
        let seen = file.as_ref().map(Seen::of);
        let without = |why| {
            let bytes = bytes.len() as u64;
            seen.unwrap_or(Seen { bytes, time: None }).without(why)
        };
        if is_private(path) {
            return (without(Why::Private), mode);
        }
        let copy = self.copy(bytes, like);
        (copy.unwrap_or_else(|| without(Why::Many)), mode)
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
                ids.insert(
                    path.to_owned(),
                    (Held::Git(hex::encode(entry.id).into()), mode),
                );
            }
        }
        ids
    };
    checkout.list.as_ref().map(listed).unwrap_or_default()
}
