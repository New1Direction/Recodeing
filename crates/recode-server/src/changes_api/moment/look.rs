//! The files that a chat changed after a moment, compared with the ones that are in the project now.
//!
//! A file that is as the chat left it can go back. One that already is as it was then needs nothing. Any other was
//! changed by somebody else since.
//!
//! The recording knows such a file from the calls that changed it. What the first of them found can be newer than the
//! moment, because somebody can have edited the file between two turns. So the trees of the moment are asked too.
//!
//! # Limits
//!
//! - A file that nobody told of at the moment, and that a later turn found there, counts as it was found: the project can
//!   ignore it, or somebody made it in between.
//! - What a call changed in a folder that nobody could look through is not known.

mod remains;

use super::super::snapshot::{Disk, Found, SnapshotError, There, id_of};
use super::files::{listed, trees_of};
use super::raw::{Raw, Raws, Versions};
use super::{Contents, GIVEN, Kind, MOST_CONVERTED, NoCopy, blocking, is_ours, is_still, open};
use recode_core::paths::sensitive_project_path;
use recode_debugger::index::{Later, Moment, Part};
use recode_debugger::trace::{Held, Kept, Why};
use recode_ext::spelling::{Listed, number};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Such a file, and what going back does to it.
#[derive(Clone, Debug)]
pub(in crate::changes_api) struct Seen {
    pub path: PathBuf,
    /// As it was at the moment. `None` when nobody knows any more.
    pub then: Option<Part>,
    pub what: What,
    pub state: State,
    /// Whether somebody has what was in it then.
    pub has_copy: bool,
}

impl Seen {
    /// The permission bits that it had then. `None` when they are not known, and for a link.
    pub fn bits(&self) -> Option<u32> {
        match Kind::of(self.then.as_ref()?) {
            Kind::File { bits, .. } => bits,
            Kind::Link => None,
        }
    }
}

/// What going back does to the file that is there now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::changes_api) enum What {
    Changed,
    Added,
    Deleted,
    Permissions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::changes_api) enum State {
    /// It is as it was then.
    AsThen,
    /// It is as the chat left it.
    Ready,
    /// Somebody changed it since.
    Touched,
    Unknown(NoCopy),
    /// A command made it, and it can be all that is left of a file of which nobody has a copy.
    Remains,
}

/// What is said of a file that [remains](State::Remains).
pub(in crate::changes_api) const REMAINS: &str =
    "It can be all that is left of a file that cannot come back, so it stays.";

/// What a tree of the moment has in the place of a file. `None` when Git does not have that tree any more.
type InTree = Option<Part>;

/// Compare the files in `later` with those of the project.
pub(in crate::changes_api) async fn look(
    project: &Path,
    moment: &Moment,
    later: Vec<Later>,
    contents: &Contents,
) -> Result<Vec<Seen>, SnapshotError> {
    let changes = changes(project, moment, later).await?;
    let told = changes.iter().flat_map(|change| {
        let then = change.then.as_ref().map(|then| (&change.path, then));
        then.into_iter().chain([(&change.path, &change.last)])
    });
    let versions = Versions::of(told);
    let eye = Eye {
        raws: versions.find(project).await?,
        project: project.to_path_buf(),
        contents: Arc::clone(contents),
    };
    let moment = moment.clone();
    blocking(move || Ok(eye.look(&changes, &moment))).await
}

/// `moment` with what the chat found out later about files that it only knows from a tree: their very bytes and all their
/// permission bits.
pub(super) async fn completed(
    project: &Path,
    mut moment: Moment,
    later: Vec<Later>,
    contents: &Contents,
) -> Result<Moment, SnapshotError> {
    let mut changes = changes(project, &moment, later).await?;
    // Of the others nobody can tell whether they were there.
    changes.retain(|change| change.is_told);
    let told = changes
        .iter()
        .filter_map(|change| Some((&change.path, change.then.as_ref()?)));
    let versions = Versions::of(told);
    let eye = Eye {
        raws: versions.find(project).await?,
        project: project.to_path_buf(),
        contents: Arc::clone(contents),
    };
    let known = blocking(move || {
        let known = changes.iter().filter_map(|change| {
            let name = change.path.to_str()?.to_owned();
            Some((name, eye.best(change)?))
        });
        Ok(known.collect::<Vec<_>>())
    });
    moment.files.extend(known.await?);
    Ok(moment)
}

/// A file that the chat changed after the moment, with what the trees of the moment say too.
struct Change {
    path: PathBuf,
    /// `None` when Git does not have the tree any more that it can have been in.
    then: Option<Part>,
    found: Part,
    last: Part,
    /// Whether the moment tells of the file at all.
    is_told: bool,
    /// Only the agent's own tools wrote it, from when it was made.
    is_written: bool,
}

async fn changes(
    project: &Path,
    moment: &Moment,
    later: Vec<Later>,
) -> Result<Vec<Change>, SnapshotError> {
    let mut in_trees = in_trees(project, moment, &later).await?;
    let change = |file: Later| {
        let is_told = moment.files.contains_key(&file.path);
        let path = PathBuf::from(file.path);
        let in_tree = in_trees.remove(&path);
        Change {
            is_told: is_told || in_tree.is_some(),
            then: in_tree.unwrap_or(Some(file.then)),
            found: file.found,
            last: file.last,
            is_written: file.is_written,
            path,
        }
    };
    Ok(later.into_iter().map(change).collect())
}

/// What the trees of the moment have of the files that the moment does not tell by themselves.
async fn in_trees(
    project: &Path,
    moment: &Moment,
    later: &[Later],
) -> Result<BTreeMap<PathBuf, InTree>, SnapshotError> {
    let open = later
        .iter()
        .filter(|file| !moment.files.contains_key(&file.path));
    let open: Vec<PathBuf> = open.map(|file| PathBuf::from(&file.path)).collect();
    if open.is_empty() || moment.trees.is_empty() {
        return Ok(BTreeMap::new());
    }
    let trees = trees_of(project, moment).await?;
    let found = listed(project, &trees, Some(&open)).await?;
    let mut in_trees: BTreeMap<PathBuf, InTree> = found
        .files
        .into_iter()
        .map(|(path, part)| (path, Some(part)))
        .collect();
    for tree in trees.iter().filter(|tree| tree.id.is_none()) {
        let inside = open.iter().filter(|path| path.starts_with(&tree.folder));
        in_trees.extend(inside.map(|path| (path.clone(), None)));
    }
    Ok(in_trees)
}

/// How the file that is there compares with a version.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Same {
    content: bool,
    bits: bool,
}

impl Same {
    const ALL: Self = Self {
        content: true,
        bits: true,
    };
    const NOTHING: Self = Self {
        content: false,
        bits: false,
    };
}

struct Eye {
    project: PathBuf,
    raws: Raws,
    contents: Contents,
}

impl Eye {
    fn look(&self, changes: &[Change], moment: &Moment) -> Vec<Seen> {
        let mut disk = Disk::new(&self.project);
        let second = self.second_names(changes);
        let mut marks = Vec::new();
        let seen = changes.iter().enumerate().map(|(at, change)| {
            let path = &change.path;
            let then = self.best(change);
            let there = match is_ours(path) {
                true => disk.file(path),
                false => Found::Unreadable,
            };
            let there = match there {
                Found::File(_) if second.contains(&at) => Found::Nothing,
                there => there,
            };
            marks.push(match &there {
                Found::File(there) if there.bits.is_some() => {
                    Some((there.size, there.stamp.written()))
                }
                _ => None,
            });
            let (what, state) = self.state_of(&mut disk, path, there, then.as_ref(), &change.last);
            Seen {
                path: path.clone(),
                has_copy: self.no_copy(path, then.as_ref()).is_none(),
                then,
                what,
                state,
            }
        });
        let mut seen: Vec<Seen> = seen.collect();
        remains::keep(&mut seen, changes, &marks, moment);
        seen
    }

    /// A disk can find one file by two spellings of its name. The chat left it by one of them, so by the other, that of a
    /// file it deleted, there is none.
    fn second_names(&self, changes: &[Change]) -> Vec<usize> {
        let is_found = |path: &Path| is_ours(path) && number(&self.project.join(path)).is_some();
        let all = changes.iter().enumerate();
        let (gone, left): (Vec<_>, Vec<_>) =
            all.partition(|(_, change)| change.last.held == Held::Gone);
        let mut gone = gone;
        gone.retain(|(_, change)| is_found(&change.path));
        if gone.is_empty() {
            return Vec::new();
        }
        let mut listed = Listed::of(&self.project);
        let left = left.iter().filter(|(_, change)| is_ours(&change.path));
        let left = left.filter_map(|(_, change)| listed.name_of(&change.path));
        let left: HashSet<PathBuf> = left.collect();
        gone.retain(|(_, change)| {
            let name = listed.name_of(&change.path);
            name.is_some_and(|name| left.contains(&name))
        });
        gone.into_iter().map(|(at, _)| at).collect()
    }

    /// The file as it was at the moment. When a call found the same version later, that says more of it: a copy has the
    /// very bytes, of which Git can keep another form, and somebody looked at the permission bits.
    fn best(&self, change: &Change) -> Option<Part> {
        let (path, then, found) = (&change.path, change.then.as_ref()?, &change.found);
        let mut best = then.clone();
        let is_link = |part| Kind::of(part) == Kind::Link;
        if let Held::Git(id) = &then.held
            && is_link(then) == is_link(found)
            && self.is_version(path, id, &found.held)
        {
            best.held = found.held.clone();
            if let (Kind::File { bits: None, runs }, Kind::File { runs: later, .. }) =
                (Kind::of(then), Kind::of(found))
                && later == runs
            {
                best.mode = found.mode;
            }
        }
        Some(best)
    }

    /// Whether `found` is the version that Git calls `id`.
    fn is_version(&self, path: &Path, id: &str, found: &Held<'_>) -> bool {
        match found {
            Held::Git(found) => found == id,
            Held::Copy(_) => {
                let content = (self.contents)(found);
                content.is_some_and(|content| self.raws.is_version(path, id, &content))
            }
            _ => false,
        }
    }

    fn state_of(
        &self,
        disk: &mut Disk<'_>,
        path: &Path,
        there: Found,
        then: Option<&Part>,
        last: &Part,
    ) -> (What, State) {
        let unread = State::Unknown(NoCopy::Recorded(Why::Unread));
        let there = match there {
            Found::File(there) => Some(there),
            Found::Nothing => None,
            Found::Unreadable if is_ours(path) => return (What::Changed, unread),
            Found::Unreadable => return (What::Changed, State::Unknown(NoCopy::Name)),
        };
        let as_then = match then {
            Some(then) => self.same(disk, path, there.as_ref(), then),
            None => Ok(Same::NOTHING),
        };
        let Ok(as_then) = as_then else {
            return (What::Changed, unread);
        };
        let what = match (&there, then) {
            (None, _) => What::Added,
            (Some(_), Some(then)) if then.held == Held::Gone => What::Deleted,
            (Some(_), _) if as_then.content => What::Permissions,
            _ => What::Changed,
        };
        if as_then == Same::ALL {
            return (what, State::AsThen);
        }
        if sensitive_project_path(path) {
            return (what, State::Unknown(NoCopy::Recorded(Why::Private)));
        }
        if let Some(why) = self.no_copy(path, then) {
            return (what, State::Unknown(why));
        }
        let state = match self.same(disk, path, there.as_ref(), last) {
            Ok(Same::ALL) => State::Ready,
            Ok(_) => State::Touched,
            Err(_) => unread,
        };
        (what, state)
    }

    /// Why nobody has the version `then`.
    fn no_copy(&self, path: &Path, then: Option<&Part>) -> Option<NoCopy> {
        let Some(then) = then else {
            return Some(NoCopy::Forgotten);
        };
        match &then.held {
            Held::Gone | Held::Copy(Kept(.., Some(_))) => None,
            Held::Copy(_) => Some(NoCopy::Recorded(Why::Unread)),
            Held::Without { why, .. } => Some(NoCopy::Recorded(*why)),
            Held::Git(id) => match self.raws.get(path, id) {
                Raw::Filtered(_) => Some(NoCopy::Filtered),
                Raw::TooLarge => Some(NoCopy::Recorded(Why::Large)),
                Raw::Forgotten => Some(NoCopy::Forgotten),
                _ => None,
            },
        }
    }

    fn same(
        &self,
        disk: &mut Disk<'_>,
        path: &Path,
        there: Option<&There>,
        part: &Part,
    ) -> std::io::Result<Same> {
        let Some(there) = there else {
            return Ok(match part.held {
                Held::Gone => Same::ALL,
                _ => Same::NOTHING,
            });
        };
        let bits = match (Kind::of(part), there.bits) {
            _ if part.held == Held::Gone => return Ok(Same::NOTHING),
            (Kind::Link, None) => true,
            (Kind::File { bits, runs }, Some(now)) => {
                let is_same = bits.map(|bits| bits == now & GIVEN);
                let runs_as_then = || runs.is_none_or(|runs| runs == (now & 0o100 != 0));
                is_same.unwrap_or_else(runs_as_then)
            }
            _ => return Ok(Same::NOTHING),
        };
        let content = self.has_content(disk, path, there, &part.held)?;
        Ok(Same { content, bits })
    }

    fn has_content(
        &self,
        disk: &mut Disk<'_>,
        path: &Path,
        there: &There,
        held: &Held<'_>,
    ) -> std::io::Result<bool> {
        let file = self.project.join(path);
        let is_link = there.bits.is_none();
        match held {
            Held::Gone => Ok(false),
            Held::Without { .. } => Ok(is_still(disk, path, held)),
            Held::Copy(Kept(digest, size, _)) => {
                Ok(there.size == *size && self.digest_of(path, is_link)? == **digest)
            }
            Held::Git(id) => {
                let is_as_kept = || id_of(&file, is_link, id).map(|found| found == **id);
                match self.raws.get(path, id) {
                    Raw::OnDisk(_, stamp) if *stamp == there.stamp => Ok(true),
                    Raw::Made { at, size } if *size == there.size => {
                        Ok(self.is_made(path, *at, *size)? || is_as_kept()?)
                    }
                    Raw::Kept(size) | Raw::Filtered(size) if *size != there.size => Ok(false),
                    _ if there.size > MOST_CONVERTED => Ok(false),
                    _ => is_as_kept(),
                }
            }
        }
    }

    /// The digest that the recording has for what is in the file, or for where the link leads.
    fn digest_of(&self, path: &Path, is_link: bool) -> std::io::Result<String> {
        let mut hash = Sha256::new();
        if is_link {
            let to = std::fs::read_link(self.project.join(path))?;
            hash.update(to.as_os_str().as_encoded_bytes());
            return Ok(hex::encode(hash.finalize()));
        }
        let mut file = open(&self.project, path)?;
        let mut some = [0; 8192];
        loop {
            match file.read(&mut some)? {
                0 => return Ok(hex::encode(hash.finalize())),
                count => hash.update(&some[..count]),
            }
        }
    }

    /// Whether the file has the bytes that Git made.
    fn is_made(&self, path: &Path, at: u64, size: u64) -> std::io::Result<bool> {
        let (mut made, mut now) = (self.raws.made(at, size)?, open(&self.project, path)?);
        let (mut one, mut other) = ([0; 8192], [0; 8192]);
        loop {
            let count = made.read(&mut one)?;
            if count == 0 {
                return Ok(now.read(&mut other)? == 0);
            }
            match now.read_exact(&mut other[..count]) {
                Ok(()) if one[..count] == other[..count] => {}
                Ok(()) => return Ok(false),
                Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(false);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

/// The files of the moment without a copy that the project does not have any more as they were, and whether Git has
/// deleted a tree of it.
pub(super) async fn not_proven(
    project: &Path,
    moment: &Moment,
) -> Result<(Vec<String>, bool), SnapshotError> {
    let trees = trees_of(project, moment).await?;
    let is_forgotten = trees.iter().any(|tree| tree.id.is_none());
    let without = moment.files.iter();
    let without = without.filter(|(_, part)| matches!(part.held, Held::Without { .. }));
    let without: Vec<(String, Held<'static>)> = without
        .map(|(path, part)| (path.clone(), part.held.clone()))
        .collect();
    let project = project.to_path_buf();
    blocking(move || {
        let mut disk = Disk::new(&project);
        let open = without.into_iter().filter(|(path, held)| {
            let path = Path::new(path);
            !is_ours(path) || !is_still(&mut disk, path, held)
        });
        Ok((open.map(|(path, _)| path).collect(), is_forgotten))
    })
    .await
}
