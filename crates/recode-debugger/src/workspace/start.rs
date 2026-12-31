//! How the project is as a turn begins.

use super::{
    LINK, MOST_AT_A_START, MOST_FILES, MOST_OF_A_PLAIN_FOLDER, PART, State, as_seen, digest,
    folder_of, nanos,
};
use crate::checkout::{Checkout, Cover, Entry, List, blob_id};
use crate::trace::{At, Held, Kept, Text};
use recode_ext::turn_undo::{FileSeen, View};
use recode_tape::redact::is_clean_str;
use std::collections::BTreeSet;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash as _, Hasher as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::Arc;

/// A list as long as this waits for the first call that may change something.
const LONG: usize = 2_000;

pub(super) struct Started {
    pub checkout: Option<Checkout>,
    pub trees: Vec<(Text<'static>, Text<'static>)>,
    pub files: Vec<Kept<'static>>,
    pub doubt: BTreeSet<String>,
    pub more: u64,
}

/// `None` when it would take too long now and there is another time for it.
pub(super) fn tell(
    state: &mut State,
    folder: &Path,
    project: &View<'_>,
    is_last: bool,
) -> Option<Started> {
    let checkout = Checkout::open(project.root());
    let list = checkout
        .as_ref()
        .and_then(|checkout| Some((checkout, checkout.list.as_ref()?)));
    if !is_last && list.is_none() && project.files().nth(LONG).is_some() {
        return None;
    }
    let cover = match &list {
        Some((checkout, _)) => state.cover(checkout, folder),
        None => Arc::default(),
    };
    let mut start = Start {
        room: match checkout {
            Some(_) => MOST_AT_A_START,
            None => MOST_OF_A_PLAIN_FOLDER,
        },
        state,
        project,
        top: checkout.as_ref().map(Checkout::top),
        files: Vec::new(),
        doubt: project.unseen().into_iter().collect(),
        more: 0,
    };
    // Nobody looked at a home folder, and then what Git lists there is not known either.
    if !start.doubt.contains("./") {
        match list {
            Some((checkout, list)) => start.listed(checkout, list, &cover),
            None => project.files().for_each(|file| start.unlisted(&file)),
        }
    }
    let files = start.kept();
    let (mut doubt, more) = (start.doubt, start.more);
    let mut trees = Vec::new();
    for (folder, tree) in &cover.trees {
        if is_clean_str(folder) {
            trees.push((folder.clone().into(), tree.clone().into()));
        } else {
            doubt.insert(folder_of(folder));
        }
    }
    Some(Started {
        trees,
        files,
        doubt,
        more,
        checkout,
    })
}

impl State {
    /// What Git has of the list of `checkout`. It is only looked up again when the list or the commit is another one.
    fn cover(&mut self, checkout: &Checkout, folder: &Path) -> Arc<Cover> {
        if let Some((stamp, commit, cover)) = &self.cover
            && checkout.stamp.is_some()
            && (*stamp, commit) == (checkout.stamp, &checkout.commit)
        {
            return Arc::clone(cover);
        }
        let cover = Arc::new(checkout.cover(folder));
        self.cover = Some((checkout.stamp, checkout.commit.clone(), Arc::clone(&cover)));
        cover
    }
}

struct Start<'a, 'v> {
    state: &'a mut State,
    project: &'a View<'v>,
    /// Where the repository is.
    top: Option<&'a Path>,
    /// How many bytes can still be copied.
    room: u64,
    files: Vec<At<'static>>,
    doubt: BTreeSet<String>,
    more: u64,
}

impl Start<'_, '_> {
    fn tell(&mut self, path: &str, held: Held<'static>, mode: Option<u32>) {
        if self.files.len() < MOST_FILES {
            self.files.push(At(path.to_owned().into(), held, mode));
        } else {
            self.more += 1;
        }
    }

    /// Goes through Git's list and what is there side by side. Both are in the order of the names.
    fn listed(&mut self, checkout: &Checkout, list: &List, cover: &Cover) {
        let mut files = self.project.files().peekable();
        let mut entries = list.entries();
        let mut undecided = String::new();
        while let Some(entry) = entries.next_entry() {
            let Some(path) = entry.path.strip_prefix(checkout.within.as_bytes()) else {
                continue;
            };
            let Ok(path) = std::str::from_utf8(path) else {
                // Its name cannot be written down here, so neither can its folder be told whole.
                let up = path.iter().rposition(|byte| *byte == b'/');
                let up = up.map_or("./".into(), |up| String::from_utf8_lossy(&path[..=up]));
                self.doubt.insert(up.into_owned());
                continue;
            };
            while let Some(file) = files.next_if(|file| file.path < path) {
                self.unlisted(&file);
            }
            let file = files.next_if(|file| file.path == path);
            if entry.is_undecided {
                // It has a line for each side of the merge.
                if undecided != path {
                    path.clone_into(&mut undecided);
                    match file {
                        Some(file) => self.copied(&file),
                        None => self.tell(path, Held::Gone, None),
                    }
                }
                continue;
            }
            match file {
                Some(file) => self.entry(&entry, &file, cover),
                // Its files are told like those of any folder.
                None if entry.is_submodule() || entry.is_left_out => {}
                None => self.missing(&entry, path, cover),
            }
        }
        files.for_each(|file| self.unlisted(&file));
    }

    /// Git lists it, and the look did not find it.
    fn missing(&mut self, entry: &Entry<'_>, path: &str, cover: &Cover) {
        if self.project.lacks(path) {
            return self.tell(path, Held::Gone, None);
        }
        // It lies in a folder that was passed over.
        match fs::symlink_metadata(self.project.root().join(path)) {
            Ok(about) => {
                let file = FileSeen {
                    path,
                    size: about.len(),
                    modified: about.modified().ok(),
                    mode: Some(about.permissions().mode() & 0o7777),
                    content: None,
                };
                self.entry(entry, &file, cover);
            }
            Err(_) => self.tell(path, Held::Gone, None),
        }
    }

    /// Git lists it, and it is there.
    fn entry(&mut self, entry: &Entry<'_>, file: &FileSeen<'_>, cover: &Cover) {
        let is_same = match entry.is_as_listed(file.size, file.modified) {
            Some(is_same) => is_same,
            None => self.has_the_id(entry, file),
        };
        let runs = file.mode.map(|mode| mode & 0o100 != 0);
        let runs_as_listed = entry.is_link() || runs.is_none_or(|runs| runs == entry.runs());
        if !is_same {
            return self.copied(file);
        }
        if !runs_as_listed || !cover.has(file.path) {
            let link = if entry.is_link() { LINK } else { 0 };
            let id = hex::encode(entry.id);
            self.tell(
                file.path,
                Held::Git(id.into()),
                file.mode.map(|mode| mode | link),
            );
        }
    }

    fn has_the_id(&self, entry: &Entry<'_>, file: &FileSeen<'_>) -> bool {
        let is_it = |bytes: &[u8]| blob_id(bytes, entry.id.len()) == entry.id;
        if let Some(bytes) = file.content {
            return !entry.is_link() && is_it(bytes);
        }
        if file.size > super::MOST_OF_ONE {
            return false;
        }
        let read = as_seen(self.project.root(), file);
        read.is_some_and(|(bytes, mode)| {
            entry.is_link() == mode.is_some_and(|mode| mode & LINK == LINK) && is_it(&bytes)
        })
    }

    /// Git does not list it, or there is no Git.
    fn unlisted(&mut self, file: &FileSeen<'_>) {
        if !self
            .top
            .is_some_and(|top| self.project.is_ignored(top, file.path))
        {
            self.copied(file);
        }
    }

    fn copied(&mut self, file: &FileSeen<'_>) {
        let root = self.project.root();
        let (held, mode) = self.state.held(root, file, &mut self.room);
        self.tell(file.path, held, mode);
    }

    /// Keeps the files in lists. Where one ends depends on the names in it, so that a file more or less changes one list
    /// and not all that follow.
    fn kept(&mut self) -> Vec<Kept<'static>> {
        let mut lists = Vec::new();
        let files = std::mem::take(&mut self.files);
        let ends_with = |file: &At<'_>| {
            let mut hasher = DefaultHasher::new();
            file.0.hash(&mut hasher);
            hasher.finish().is_multiple_of(PART as u64)
        };
        for list in files.split_inclusive(ends_with) {
            let mut text = serde_json::to_string(list).unwrap_or_default();
            if !is_clean_str(&text) {
                let (named, unnamed): (Vec<&At<'_>>, Vec<&At<'_>>) =
                    list.iter().partition(|file| is_clean_str(&file.0));
                let folders = unnamed.iter().map(|file| folder_of(&file.0));
                self.doubt.extend(folders);
                text = serde_json::to_string(&named).unwrap_or_default();
            }
            let kept = self
                .state
                .keep(digest(text.as_bytes()), text.as_bytes(), None);
            match kept {
                Some(list) => lists.push(list),
                None => self.more += list.len() as u64,
            }
        }
        lists
    }
}

impl Entry<'_> {
    fn is_as_listed(&self, size: u64, modified: Option<std::time::SystemTime>) -> Option<bool> {
        self.compare(size, nanos(modified?)?)
    }
}
