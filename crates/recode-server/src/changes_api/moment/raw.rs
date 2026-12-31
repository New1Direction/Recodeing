//! What a file had on the disk of which only Git has the content.
//!
//! What Git keeps is not always what was on the disk: it can take other line ends, another encoding, a line with `$Id$`
//! or what a program makes of the file. So the project's own file is looked at first. When Git's list says that it is
//! still that version, it has the very bytes. Otherwise Git is asked what it would write.
//!
//! # Limits
//!
//! - Which files are converted is known as it is now, not as it was at that moment.
//! - A program that a filter names, such as that of Git LFS, is not started. Without the file itself, that version cannot
//!   be had.
//! - A file whose line ends were not the ones that Git would write, and that somebody changed since, comes with Git's.
//! - Neither the project's file nor what Git makes is taken when it has more than [`MOST_CONVERTED`].

use super::super::snapshot::{
    Disk, Found, SnapshotError, Stamp, There, ask_project, ask_project_long, files, id_of, joined,
    path_of,
};
use super::{Kind, MOST_CONVERTED, Reader, blocking};
use recode_debugger::checkout::{Checkout, blob_id};
use recode_debugger::index::Part;
use recode_debugger::trace::Held;
use recode_tape::checkout::is_in_repository;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// A version that Git has: the file, and what Git calls the content.
type Version = (PathBuf, String);

/// Where the very bytes of a version are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Raw {
    /// Git has them as they are, and there are so many.
    Kept(u64),
    /// Git made them of what it has: so many, from there on in the file of [`Raws`].
    Made { at: u64, size: u64 },
    /// The project's file has them for as long as it is this one.
    OnDisk(u64, Stamp),
    /// A program would have to make them of the so many that Git has.
    Filtered(u64),
    /// Git would have to make them, and there are too many for that.
    TooLarge,
    /// Git does not have that version any more.
    Forgotten,
}

/// Where the bytes of some versions are.
#[derive(Default)]
pub(super) struct Raws {
    found: HashMap<Version, Raw>,
    made: Option<File>,
    /// Files that Git can keep with other line ends, and in no other way different.
    lines: HashSet<PathBuf>,
}

/// How a file can be another one on the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Other {
    /// Only its line ends, so one of the same length is the same.
    Lines,
    /// Its encoding, or a line that names its version.
    Text,
    /// Whatever a program makes of it.
    Program,
}

const ATTRIBUTES: [&str; 6] = [
    "text",
    "eol",
    "crlf",
    "ident",
    "filter",
    "working-tree-encoding",
];

/// The versions that somebody asks for.
#[derive(Default)]
pub(super) struct Versions {
    asked: BTreeSet<Version>,
    links: HashSet<Version>,
}

impl Versions {
    /// Those of `parts` that Git has.
    pub fn of<'a>(parts: impl Iterator<Item = (&'a PathBuf, &'a Part)>) -> Self {
        let mut versions = Self::default();
        for (path, part) in parts {
            let Held::Git(id) = &part.held else { continue };
            let version = (path.clone(), id.to_string());
            if Kind::of(part) == Kind::Link {
                versions.links.insert(version.clone());
            }
            versions.asked.insert(version);
        }
        versions
    }

    /// Find the very bytes of each.
    pub async fn find(self, project: &Path) -> Result<Raws, SnapshotError> {
        let Self { asked, links } = self;
        let mut raws = Raws::default();
        if asked.is_empty() || !is_in_repository(project) {
            return Ok(raws);
        }
        let sizes = sizes_of(project, &asked).await?;
        let others = converted(project, &asked).await?;
        let mut open = HashMap::new();
        for version in asked {
            let Some(size) = sizes.get(&version.1) else {
                continue;
            };
            // Where a link leads is never converted.
            let other = others.get(&version.0);
            match other.filter(|_| !links.contains(&version)) {
                None => drop(raws.found.insert(version, Raw::Kept(*size))),
                Some(other) => drop(open.insert(version, (*other, *size))),
            }
        }
        if open.is_empty() {
            return Ok(raws);
        }
        let folder = project.to_path_buf();
        let (within, open, now) = blocking(move || {
            let (within, now) = on_disk(&folder, &open);
            Ok((within, open, now))
        })
        .await?;
        raws.found.extend(now);
        let mut ask = Vec::new();
        for (version, (other, size)) in open {
            if other == Other::Lines {
                raws.lines.insert(version.0.clone());
            }
            if raws.found.contains_key(&version) {
                continue;
            }
            match other {
                Other::Program => drop(raws.found.insert(version, Raw::Filtered(size))),
                _ if size > MOST_CONVERTED => drop(raws.found.insert(version, Raw::TooLarge)),
                _ => ask.push(version),
            }
        }
        raws.make(project, &within, ask).await?;
        Ok(raws)
    }
}

impl Raws {
    pub fn get(&self, path: &Path, id: &str) -> &Raw {
        let found = self.found.get(&(path.to_path_buf(), id.to_owned()));
        found.unwrap_or(&Raw::Forgotten)
    }

    /// Whether a file with this `content` is the version that Git calls `id`.
    pub fn is_version(&self, path: &Path, id: &str, content: &[u8]) -> bool {
        let is_it = |content: &[u8]| hex::encode(blob_id(content, id.len() / 2)) == id;
        if is_it(content) {
            return true;
        }
        if let Raw::Made { at, size } = self.get(path, id)
            && *size == content.len() as u64
        {
            let mut made = Vec::new();
            let read = self.made(*at, *size);
            let read = read.and_then(|mut from| from.read_to_end(&mut made));
            return read.is_ok() && made == content;
        }
        let is_end = |at: usize| content[at] == b'\r' && content.get(at + 1) == Some(&b'\n');
        self.lines.contains(path) && {
            let kept = (0..content.len()).filter(|at| !is_end(*at));
            is_it(&kept.map(|at| content[at]).collect::<Vec<u8>>())
        }
    }

    /// Have Git write these versions as it would in the project's folder, which is `within` its repository.
    async fn make(
        &mut self,
        project: &Path,
        within: &str,
        ask: Vec<Version>,
    ) -> Result<(), SnapshotError> {
        if ask.is_empty() {
            return Ok(());
        }
        // Git cuts a line at its end and drops spaces before a name, so such a name is asked for by itself.
        let has_plain_name = |(path, _): &Version| {
            let name = path.as_os_str().as_encoded_bytes();
            let first = within.bytes().next().or(name.first().copied());
            !name.contains(&b'\n') && !first.is_some_and(|byte| byte.is_ascii_whitespace())
        };
        let from_top = |path: &Path| {
            let mut name = within.as_bytes().to_vec();
            name.extend_from_slice(path.as_os_str().as_encoded_bytes());
            name
        };
        let (plain, odd): (Vec<Version>, Vec<Version>) = ask.into_iter().partition(has_plain_name);
        let mut all = tempfile::tempfile().map_err(files)?;
        let mut end = 0;
        if !plain.is_empty() {
            let mut input = Vec::new();
            for (path, id) in &plain {
                input.extend_from_slice(format!("{id} ").as_bytes());
                input.extend_from_slice(&from_top(path));
                input.push(b'\n');
            }
            let border = border()?;
            let batch = format!("--batch={border}%(objectname)");
            let said = ask_project_long(project, &["cat-file", &batch, "--filters"], input).await?;
            let (said, places) = blocking(move || cut(said, border.as_bytes())).await?;
            if places.len() != plain.len() {
                return Err(SnapshotError::Failed("an unknown answer".to_owned()));
            }
            end = said.metadata().map_err(files)?.len();
            all = said;
            let made = plain.into_iter().zip(places);
            self.found
                .extend(made.map(|(version, (at, size))| (version, Raw::Made { at, size })));
        }
        for (path, id) in odd {
            let name = path_of(&from_top(&path));
            let Some(name) = name.to_str() else {
                continue;
            };
            let named = format!("--path={name}");
            let args = ["cat-file", "--filters", &named, &id];
            let said = ask_project(project, &args, Vec::new()).await?;
            all.seek(SeekFrom::Start(end)).map_err(files)?;
            all.write_all(&said).map_err(files)?;
            let (at, size) = (end, said.len() as u64);
            end += size;
            self.found.insert((path, id), Raw::Made { at, size });
        }
        self.made = Some(all);
        Ok(())
    }

    /// The bytes that Git made, from `at` on. Only one of these can be read at a time.
    pub fn made(&self, at: u64, size: u64) -> std::io::Result<Reader> {
        let made = self.made.as_ref().ok_or(std::io::ErrorKind::NotFound)?;
        let mut made = made.try_clone()?;
        made.seek(SeekFrom::Start(at))?;
        Ok(Box::new(made.take(size)))
    }
}

/// A line that no file can have in it, because nobody knows it.
fn border() -> Result<String, SnapshotError> {
    let mut bytes = [0; 24];
    getrandom::fill(&mut bytes).map_err(|error| SnapshotError::Files(error.to_string()))?;
    Ok(hex::encode(bytes))
}

/// Where each content is in what Git printed: every one comes after a line that begins with `border`, and before the end
/// of a line.
fn cut(mut printed: File, border: &[u8]) -> Result<(File, Vec<(u64, u64)>), SnapshotError> {
    printed.rewind().map_err(files)?;
    let mut from = BufReader::new(printed);
    let mut places: Vec<(u64, u64)> = Vec::new();
    let mut here = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = from.read_until(b'\n', &mut line).map_err(files)? as u64;
        if read == 0 || line.starts_with(border) {
            if let Some((at, size)) = places.last_mut() {
                *size = (here - *at).saturating_sub(1);
            }
            if read == 0 {
                return Ok((from.into_inner(), places));
            }
            places.push((here + read, 0));
        }
        here += read;
    }
}

/// How long each of these is in Git. Those that Git does not have are left out.
async fn sizes_of(
    project: &Path,
    asked: &BTreeSet<Version>,
) -> Result<HashMap<String, u64>, SnapshotError> {
    let ids: BTreeSet<&str> = asked.iter().map(|(_, id)| id.as_str()).collect();
    let input = ids.iter().flat_map(|id| [id, "\n"]).collect::<String>();
    let check = "--batch-check=%(objectname) %(objecttype) %(objectsize)";
    let said = ask_project(project, &["cat-file", check], input.into_bytes()).await?;
    let said = String::from_utf8_lossy(&said);
    let size = |line: &str| {
        let [id, "blob", size] = line.split(' ').collect::<Vec<_>>()[..] else {
            return None;
        };
        Some((id.to_owned(), size.parse().ok()?))
    };
    Ok(said.lines().filter_map(size).collect())
}

/// The files that can be other ones on the disk than in Git.
async fn converted(
    project: &Path,
    files: &BTreeSet<Version>,
) -> Result<HashMap<PathBuf, Other>, SnapshotError> {
    let asked = ["config", "--default", "false", "--get", "core.autocrlf"];
    let said = ask_project(project, &asked, Vec::new()).await?;
    let said = String::from_utf8_lossy(&said).trim().to_lowercase();
    let is_every_text = !matches!(said.as_str(), "" | "false" | "no" | "off" | "0");

    let paths: BTreeSet<&PathBuf> = files.iter().map(|(path, _)| path).collect();
    let paths: Vec<&PathBuf> = paths.into_iter().collect();
    let ask: Vec<&str> = ["check-attr", "-z", "--stdin"]
        .into_iter()
        .chain(ATTRIBUTES)
        .collect();
    let said = ask_project(project, &ask, joined(&paths)).await?;
    let mut said = said.split(|byte| *byte == 0);
    let mut others: HashMap<PathBuf, Other> = HashMap::new();
    while let (Some(path), Some(name), Some(value)) = (said.next(), said.next(), said.next()) {
        let is_set = !matches!(value, b"unset" | b"unspecified");
        let other = match name {
            b"filter" if is_set => Other::Program,
            b"ident" | b"working-tree-encoding" if is_set => Other::Text,
            b"text" if is_every_text && value != b"unset" => Other::Lines,
            b"text" | b"eol" | b"crlf" if is_set => Other::Lines,
            _ => continue,
        };
        let known = others.entry(path_of(path)).or_insert(other);
        if *known == Other::Lines || other == Other::Program {
            *known = other;
        }
    }
    Ok(others)
}

/// Which of the versions the project's files are now, as far as Git's list says so, and where in its repository the
/// project is.
fn on_disk(
    project: &Path,
    asked: &HashMap<Version, (Other, u64)>,
) -> (String, HashMap<Version, Raw>) {
    let mut found = HashMap::new();
    let Some(checkout) = Checkout::open(project) else {
        return (String::new(), found);
    };
    let mut disk = Disk::new(project);
    let mut entries = checkout.list.as_ref().map(|list| list.entries());
    while let Some(entry) = entries.as_mut().and_then(|entries| entries.next_entry()) {
        let Some(path) = entry.path.strip_prefix(checkout.within.as_bytes()) else {
            continue;
        };
        let version = (path_of(path), hex::encode(entry.id));
        let Some((other, size)) = asked.get(&version).filter(|_| !entry.is_undecided) else {
            continue;
        };
        let Found::File(There {
            size: now,
            bits: Some(_),
            stamp,
        }) = disk.file(&version.0)
        else {
            continue;
        };
        let is_same = stamp.written().and_then(|time| entry.compare(now, time));
        let raw = match is_same {
            Some(false) => continue,
            Some(true) if *other == Other::Lines && now == *size => Raw::Kept(now),
            Some(true) => Raw::OnDisk(now, stamp),
            None => match id_of(&project.join(&version.0), false, &version.1) {
                Ok(id) if id == version.1 => Raw::Kept(*size),
                _ => continue,
            },
        };
        found.insert(version, raw);
    }
    (checkout.within, found)
}
