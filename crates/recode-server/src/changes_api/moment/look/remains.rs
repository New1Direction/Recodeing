//! What can be all that is left of a file.
//!
//! A command can move a file, pack it or turn it into another one. When nobody has a copy of the first, it cannot come back,
//! and what the command made has to stay.
//!
//! | The file without a copy | What stays |
//! | --- | --- |
//! | Is somewhere else, as its size and its time say | That file, also when it took the place of another one |
//! | Is gone | Every file that a command made |
//! | Is there, and is not as it was | A file as long as it was, and one that a command named after it |
//! | Nobody knows of it | A file that a command made and that is older than the moment |
//!
//! A file that only the agent's own tools wrote holds nothing of another one, so it goes.
//!
//! # Limits
//!
//! - One that a helper wrote, and that a command of another helper filled in the very same moment, counts as such a file.
//! - A file that was there at the moment, and to which a command added what was in another one, goes back.
//! - Of a file that is there and is not as it was, a copy in another form and under a name of its own is not found.

use super::{Change, Seen, State, What};
use recode_debugger::index::{Moment, Part};
use recode_debugger::trace::{Held, Kept};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::Path;

/// How long a file is, and when it was written, in nanoseconds since 1970.
pub(super) type Mark = (u64, Option<i64>);

/// Let the files stay that can be all that is left of another one. `there` says of each file how it is now.
pub(super) fn keep(seen: &mut [Seen], changes: &[Change], there: &[Option<Mark>], moment: &Moment) {
    let lost: Vec<&Seen> = seen.iter().filter(|file| is_lost(file)).collect();
    let has_gaps = !moment.gaps.is_empty();
    if lost.is_empty() && !has_gaps {
        return;
    }
    let marks: HashSet<Mark> = lost.iter().filter_map(|file| mark_of(&file.then)).collect();
    let is_moved = |now: Mark| now.1.is_some() && marks.contains(&now);
    let goes = |file: &Seen| matches!(file.state, State::Ready | State::Touched);
    let alike = alike(seen, moment);
    let there_now = seen.iter().zip(there);
    let found: HashSet<Mark> = there_now
        .filter(|(file, _)| goes(file))
        .filter_map(|(_, now)| now.filter(|now| is_moved(*now)))
        // One that is there cannot stand for two that were alike.
        .filter(|now| tells_apart(*now) && alike.get(now) == Some(&1))
        .collect();
    let open = lost
        .iter()
        .filter(|file| mark_of(&file.then).is_none_or(|mark| !found.contains(&mark)));
    let (gone, changed): (Vec<&Seen>, Vec<&Seen>) =
        open.copied().partition(|file| file.what == What::Added);
    let sizes: HashSet<u64> = changed
        .iter()
        .filter_map(|file| Some(mark_of(&file.then)?.0))
        .collect();
    let names: HashSet<&[u8]> = changed.iter().map(|file| name_of(&file.path)).collect();
    let is_copy = |path: &Path, size: u64| {
        let name = name_of(path);
        // `notes.db.bak` is named after `notes.db`.
        sizes.contains(&size) || (1..=name.len()).any(|end| names.contains(&name[..end]))
    };
    let coming = seen.iter().filter(|file| !is_lost(file));
    let coming: HashSet<&str> = coming
        .filter_map(|file| content_of(&file.then.as_ref()?.held))
        .collect();
    // Nobody can have told of it: it was there before the moment, by another name.
    let is_unknown = |time: Option<i64>, last: &Held<'_>| {
        let time = time.and_then(|time| u64::try_from(time / 1_000).ok());
        has_gaps
            && time.is_some_and(|time| time < moment.time)
            && content_of(last).is_none_or(|content| !coming.contains(content))
    };

    let all = seen.iter().zip(changes).zip(there);
    let stay: Vec<bool> = all
        .map(|((file, change), now)| {
            let Some(now) = now.filter(|_| goes(file)) else {
                return false;
            };
            let is_by_agent = change.is_written && file.state == State::Ready;
            let is_made = file.what == What::Deleted && !is_by_agent;
            is_moved(now)
                || is_made
                    && (!gone.is_empty()
                        || is_copy(&file.path, now.0)
                        || is_unknown(now.1, &change.last.held))
        })
        .collect();
    for (file, _) in seen.iter_mut().zip(stay).filter(|(_, stays)| *stays) {
        file.state = State::Remains;
    }
}

/// How many files without a copy had each size and time at the moment.
fn alike(seen: &[Seen], moment: &Moment) -> HashMap<Mark, usize> {
    let paths: HashSet<&Path> = seen.iter().map(|file| file.path.as_path()).collect();
    let others = moment.files.iter();
    let others = others.filter(|(path, _)| !paths.contains(Path::new(path)));
    let mut alike = HashMap::new();
    let marks = seen.iter().filter_map(|file| mark_of(&file.then));
    for mark in marks.chain(others.filter_map(|(_, part)| mark_in(&part.held))) {
        *alike.entry(mark).or_default() += 1;
    }
    alike
}

/// Whether the project has the file no more as it was, and nobody can bring it back.
fn is_lost(file: &Seen) -> bool {
    matches!(file.state, State::Unknown(_)) && matches!(file.what, What::Added | What::Changed)
}

/// How a file without a copy was at the moment.
fn mark_of(then: &Option<Part>) -> Option<Mark> {
    mark_in(&then.as_ref()?.held)
}

fn mark_in(held: &Held<'_>) -> Option<Mark> {
    match held {
        Held::Without { bytes, time, .. } => Some((*bytes, *time)),
        _ => None,
    }
}

/// Whether no other file will have had the same time. All that comes out of one archive can have the same, and that is one
/// of whole seconds.
fn tells_apart((_, time): Mark) -> bool {
    time.is_some_and(|time| time % 1_000_000_000 != 0)
}

/// What tells whether two versions are the same one, for those of which somebody has a copy.
fn content_of<'a>(held: &'a Held<'_>) -> Option<&'a str> {
    match held {
        Held::Copy(Kept(digest, ..)) => Some(digest),
        Held::Git(id) => Some(id),
        Held::Without { .. } | Held::Gone => None,
    }
}

fn name_of(path: &Path) -> &[u8] {
    path.file_name().map_or(&[], OsStr::as_encoded_bytes)
}

#[cfg(test)]
mod tests {
    use super::super::NoCopy;
    use super::*;
    use recode_debugger::trace::Why;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    /// A command moved a thousand files that are as long as each other and have the same time, and nobody has a copy of
    /// any. Going through all of them for each one took more than a minute.
    #[test]
    fn a_thousand_files_that_are_alike_stay_at_once() {
        let mark: Mark = (3_000, Some(1_700_000_000_123_456_789));
        let without = || Part {
            held: Held::Without {
                why: Why::Large,
                bytes: mark.0,
                time: mark.1,
                shown: None,
            },
            mode: Some(0o644),
        };
        let gone = || Part {
            held: Held::Gone,
            mode: None,
        };
        let (mut seen, mut changes, mut there) = (Vec::new(), Vec::new(), Vec::new());
        let mut moment = Moment::default();
        for n in 0..1_000 {
            let (from, to) = (format!("in/{n}.txt"), format!("out/{n}.txt"));
            moment.files.insert(from.clone(), without());
            let moved = [
                (from, without(), gone(), What::Added, None),
                (to, gone(), without(), What::Deleted, Some(mark)),
            ];
            for (path, then, last, what, now) in moved {
                let path = PathBuf::from(path);
                let state = match what {
                    What::Added => State::Unknown(NoCopy::Recorded(Why::Large)),
                    _ => State::Ready,
                };
                seen.push(Seen {
                    path: path.clone(),
                    then: Some(then.clone()),
                    what,
                    state,
                    has_copy: what == What::Deleted,
                });
                changes.push(Change {
                    path,
                    then: Some(then.clone()),
                    found: then,
                    last,
                    is_told: true,
                    is_written: false,
                });
                there.push(now);
            }
        }
        let began = Instant::now();
        keep(&mut seen, &changes, &there, &moment);
        let took = began.elapsed();
        // It takes milliseconds, and took more than a minute.
        assert!(took < Duration::from_secs(5), "{took:?}");
        let made = seen.iter().filter(|file| file.what == What::Deleted);
        assert!(made.clone().all(|file| file.state == State::Remains));
        assert_eq!(made.count(), 1_000);
    }
}
