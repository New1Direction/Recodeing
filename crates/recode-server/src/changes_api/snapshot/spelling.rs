//! Files that a disk finds by more than one spelling of their name ([`recode_ext::spelling`]). A snapshot holds each of them
//! once, and going back to one gives them the spelling that it has.

use super::disk::{There, about};
use super::go::NotBack;
use super::moments::{Moment, reached};
use super::{Change, Files, SnapshotError, Stamp};
use recode_ext::spelling::{Listed, number, respell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The disk, and the file's number there.
type Number = (u64, u64);

/// A file that gets another spelling of its name.
#[derive(Clone, Debug)]
pub(super) struct Respelled {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// Where a name that was only `asked` for leads to a file that is `held` by another one as well, keep the one that its folder
/// lists. When it lists neither, that is the one that nobody had to ask for. The answer has the permission bits of the others.
pub(super) fn by_one_name(
    project: &Path,
    held: &mut BTreeMap<PathBuf, There>,
    asked: &HashSet<&PathBuf>,
) -> Vec<(PathBuf, u32)> {
    let number = |path: &PathBuf| held.get(path)?.stamp.number();
    let numbers: HashSet<Number> = asked.iter().filter_map(|path| number(path)).collect();
    if numbers.is_empty() {
        return Vec::new();
    }
    let mut alike: HashMap<Number, Vec<&PathBuf>> = HashMap::new();
    for path in held.keys() {
        if let Some(number) = number(path).filter(|number| numbers.contains(number)) {
            alike.entry(number).or_default().push(path);
        }
    }
    let mut listed = Listed::of(project);
    let mut others = Vec::new();
    for names in alike.into_values().filter(|names| names.len() > 1) {
        // Two hard links have the same number, and are two files here.
        let mut files: BTreeMap<PathBuf, Vec<&PathBuf>> = BTreeMap::new();
        for name in names {
            if let Some(file) = listed.name_of(name) {
                files.entry(file).or_default().push(name);
            }
        }
        for (file, names) in files {
            let is_sure = |name: &&PathBuf| !asked.contains(*name);
            let is_listed = |name: &&PathBuf| **name == file;
            let has_sure = names.iter().any(is_sure);
            let has_new_name = names.iter().any(|name| is_listed(name) && !is_sure(name));
            let first = names.first().copied();
            let stays = |name: &&PathBuf| match (has_new_name, has_sure) {
                (true, _) => is_listed(name),
                (false, true) => is_sure(name),
                (false, false) => Some(*name) == first,
            };
            others.extend(
                names
                    .iter()
                    .filter(|name| !stays(name))
                    .map(|name| (*name).clone()),
            );
        }
    }
    let bits = |path: PathBuf| Some((held.remove(&path)?.bits, path));
    let others = others.into_iter().filter_map(bits);
    others
        .filter_map(|(bits, path)| Some((path, bits?)))
        .collect()
}

/// Of the names in `wanted`, those by which no file is `there`, although they lead to one that is. Each with the name by which
/// that one was `seen`.
pub(super) fn other_names<'a>(
    project: &Path,
    there: &Files,
    seen: &HashMap<PathBuf, Stamp>,
    wanted: impl Iterator<Item = &'a PathBuf>,
) -> Vec<Respelled> {
    if there.is_empty() {
        return Vec::new();
    }
    let new = wanted.filter(|path| !there.contains_key(*path));
    // By most new names nothing is there.
    let new = new.filter_map(|path| Some((number(&project.join(path))?, path)));
    let new: Vec<(Number, &PathBuf)> = new.collect();
    let numbers: HashSet<Number> = new.iter().map(|(number, _)| *number).collect();
    let by_number = alike(there.keys(), seen, &numbers);
    let mut listed = Listed::of(project);
    let other = new.into_iter().filter_map(|(number, to)| {
        let name = listed.name_of(to)?;
        let mut names = by_number.get(&number)?.iter();
        let from = names.find(|from| listed.name_of(from).as_ref() == Some(&name))?;
        Some(Respelled {
            from: (*from).clone(),
            to: to.clone(),
        })
    });
    other.collect()
}

/// Have the files `there`, which were `seen` like this, by these names as well. The answer has those of which the own name
/// `goes`.
pub(super) fn rename(
    there: &mut Files,
    seen: &mut HashMap<PathBuf, Stamp>,
    mut names: Vec<Respelled>,
    goes: impl Fn(&PathBuf) -> bool,
) -> Vec<Respelled> {
    for Respelled { from, to } in &names {
        there.extend(there.get(from).cloned().map(|file| (to.clone(), file)));
        seen.extend(seen.get(from).cloned().map(|stamp| (to.clone(), stamp)));
    }
    names.retain(|name| goes(&name.from));
    names
}

/// Those of `paths` that were `seen` as one of these files, by its number.
fn alike<'a>(
    paths: impl Iterator<Item = &'a PathBuf>,
    seen: &HashMap<PathBuf, Stamp>,
    numbers: &HashSet<Number>,
) -> HashMap<Number, Vec<&'a PathBuf>> {
    let mut alike: HashMap<Number, Vec<&PathBuf>> = HashMap::new();
    if numbers.is_empty() {
        return alike;
    }
    for path in paths {
        let number = seen.get(path).and_then(Stamp::number);
        if let Some(number) = number.filter(|number| numbers.contains(number)) {
            alike.entry(number).or_default().push(path);
        }
    }
    alike
}

/// The files `there` that are not one of those in `held` by another spelling, and each only once.
pub(super) fn of_their_own(
    project: &Path,
    held: &[PathBuf],
    seen: &HashMap<PathBuf, Stamp>,
    mut there: Vec<Change>,
) -> Vec<Change> {
    let numbers = there
        .iter()
        .filter_map(|change| change.seen.as_ref()?.number());
    let alike = alike(held.iter(), seen, &numbers.collect());
    let mut listed = Listed::of(project);
    let held = alike.into_values().flatten();
    let mut names: HashSet<PathBuf> = held.filter_map(|path| listed.name_of(path)).collect();
    there.retain(|change| match listed.name_of(&change.path) {
        Some(name) => names.insert(name),
        None => true,
    });
    there
}

/// Give the files their new spelling, one after another. Those that got it are added to `done`.
pub(super) fn give(
    project: &Path,
    names: &[Respelled],
    done: &mut Vec<Respelled>,
) -> Result<(), SnapshotError> {
    let mut listed = Listed::of(project);
    for Respelled { to, .. } in names {
        let given = reached(Moment::Naming, to).and_then(|()| listed.respell(to));
        // With the first file of a folder, the others in it have theirs already.
        if let Some(from) = given.map_err(|error| about(to, &error))? {
            let to = to.clone();
            done.push(Respelled { from, to });
        }
    }
    Ok(())
}

/// Give the files the spelling back that they had before [`give`].
pub(super) fn give_back(project: &Path, done: &[Respelled], left: &mut NotBack) {
    for Respelled { from, to } in done.iter().rev() {
        if let Err(error) = respell(project, to, from) {
            tracing::warn!(%error, "a file of a stopped rewind keeps the spelling that it got");
            left.0.push(to.clone());
        }
    }
}
