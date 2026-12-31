//! Goes through the files of a moment, finds the bytes of each and tells Git.
//!
//! # Limits
//!
//! - It stops when a file that is read from the project is changed meanwhile.
//! - Where the recording does not have all permission bits, whether a file can be run is as it was then, and the others
//!   are those that it has now, or the usual ones.

use super::super::snapshot::{Disk, Found, Modes, SnapshotError, Stamp, files, folder_bits};
use super::files::Wanted;
use super::import::Import;
use super::raw::{Raw, Raws};
use super::{Contents, GIVEN, Kind, MOST_CONVERTED, Missing, NoCopy, is_ours, is_still, open};
use recode_debugger::index::Part;
use recode_debugger::trace::{Held, Kept, Why};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

/// Everything that the tree of a moment is made of.
pub(super) struct Work {
    pub project: PathBuf,
    /// Those that Git has, each with its folder.
    pub trees: Vec<(String, String)>,
    /// What these have that is no file of the project.
    pub others: Vec<PathBuf>,
    pub files: BTreeMap<PathBuf, Wanted>,
    pub raws: Raws,
    pub contents: Contents,
}

/// Where the bytes of a file are.
enum Source<'a> {
    /// There was no such file.
    Gone,
    Git(&'a str),
    Copy(&'a Held<'static>),
    Made {
        at: u64,
        size: u64,
    },
    OnDisk(u64, &'a Stamp),
}

impl Work {
    /// Write everything that Git is to be told into `to`.
    pub fn tell(self, to: File) -> Result<(File, Modes, Vec<Missing>), SnapshotError> {
        let mut disk = Disk::new(&self.project);
        let mut missing = Vec::new();
        let mut sources = Vec::new();
        let mut import = Import::begin(to).map_err(files)?;
        for (folder, id) in &self.trees {
            import.tree(folder, id).map_err(files)?;
        }
        for path in &self.others {
            import.without(path).map_err(files)?;
        }
        // First whatever is not there, because a folder can have the place of a file.
        for (path, wanted) in &self.files {
            match self.source_of(&mut disk, path, &wanted.part) {
                Ok(Source::Git(_)) if wanted.is_same => continue,
                Ok(Source::Gone) => {}
                Ok(source) => {
                    sources.push((path, wanted, source));
                    continue;
                }
                Err(not_there) => missing.push(not_there),
            }
            if wanted.is_listed {
                import.without(path).map_err(files)?;
            }
        }
        for (path, wanted, source) in sources {
            if !self.add(&mut import, path, &wanted.part, source)? {
                missing.push(Missing {
                    path: path.clone(),
                    why: NoCopy::Recorded(Why::Unread),
                    is_there: false,
                });
                if wanted.is_listed {
                    import.without(path).map_err(files)?;
                }
            }
        }
        missing.sort_by(|one, other| one.path.cmp(&other.path));
        let modes = self.modes();
        Ok((import.end().map_err(files)?, modes, missing))
    }

    fn source_of<'a>(
        &'a self,
        disk: &mut Disk<'_>,
        path: &Path,
        part: &'a Part,
    ) -> Result<Source<'a>, Missing> {
        let missing = |why, is_there| {
            let path = path.to_path_buf();
            Err(Missing {
                path,
                why,
                is_there,
            })
        };
        if part.held == Held::Gone {
            return Ok(Source::Gone);
        }
        if !is_ours(path) {
            return missing(NoCopy::Name, false);
        }
        match &part.held {
            Held::Gone => Ok(Source::Gone),
            Held::Copy(Kept(.., Some(_))) => Ok(Source::Copy(&part.held)),
            Held::Copy(_) => missing(NoCopy::Recorded(Why::Unread), false),
            held @ Held::Without { why, .. } => {
                missing(NoCopy::Recorded(*why), is_still(disk, path, held))
            }
            Held::Git(id) => match self.raws.get(path, id) {
                Raw::Kept(_) => Ok(Source::Git(id)),
                Raw::Made { at, size } => Ok(Source::Made {
                    at: *at,
                    size: *size,
                }),
                Raw::OnDisk(size, _) if *size > MOST_CONVERTED => {
                    missing(NoCopy::Recorded(Why::Large), true)
                }
                Raw::TooLarge => missing(NoCopy::Recorded(Why::Large), false),
                Raw::OnDisk(size, stamp) => Ok(Source::OnDisk(*size, stamp)),
                Raw::Filtered(_) => missing(NoCopy::Filtered, false),
                Raw::Forgotten => missing(NoCopy::Forgotten, false),
            },
        }
    }

    /// Tell Git of one file. `false` when its copy cannot be read.
    fn add(
        &self,
        import: &mut Import,
        path: &Path,
        part: &Part,
        source: Source<'_>,
    ) -> Result<bool, SnapshotError> {
        let mode = Kind::of(part).git_mode();
        let changing = || SnapshotError::Changing(path.to_path_buf());
        match source {
            Source::Gone => {}
            Source::Git(id) => import.kept(mode, id, path).map_err(files)?,
            Source::Copy(held) => {
                let Some(content) = (self.contents)(held) else {
                    return Ok(false);
                };
                let size = content.len() as u64;
                let added = import.bytes(mode, path, size, &mut &content[..]);
                added.map_err(files)?;
            }
            Source::Made { at, size } => {
                let mut made = self.raws.made(at, size).map_err(files)?;
                import.bytes(mode, path, size, &mut made).map_err(files)?;
            }
            Source::OnDisk(size, stamp) => {
                let mut file = open(&self.project, path).map_err(|_| changing())?;
                import.bytes(mode, path, size, &mut file).map_err(files)?;
                match Disk::new(&self.project).file(path) {
                    Found::File(now) if now.stamp == *stamp => {}
                    _ => return Err(changing()),
                }
            }
        }
        Ok(true)
    }

    /// The permission bits that the files and their folders get.
    fn modes(&self) -> Modes {
        let mut disk = Disk::new(&self.project);
        let mut files = Vec::new();
        for (path, Wanted { part, .. }) in &self.files {
            let now = match disk.file(path) {
                Found::File(now) => now.bits,
                _ => None,
            };
            if let Kind::File { runs, bits } = Kind::of(part) {
                files.push((path, runs == Some(true), bits.or(now)));
            }
        }
        let mut folders: BTreeMap<PathBuf, u32> = disk.into_folders().collect();
        let top = folder_bits(&self.project).unwrap_or(0o755);
        for path in self.files.keys() {
            let above = path.ancestors().skip(1);
            let above: Vec<&Path> = above.filter(|path| !path.as_os_str().is_empty()).collect();
            let mut outer = top;
            for folder in above.into_iter().rev() {
                // One that nobody knows is as open as the one that it is in.
                outer = *folders.entry(folder.to_path_buf()).or_insert(outer & 0o777);
            }
        }
        let files = files.into_iter().map(|(path, runs, bits)| {
            let folder = path.parent().and_then(|folder| folders.get(folder));
            let bits = bits.unwrap_or_else(|| as_open_as(*folder.unwrap_or(&top), runs));
            (path.clone(), bits & GIVEN)
        });
        let files: Vec<(PathBuf, u32)> = files.collect();
        Modes::of(files.into_iter(), folders.into_iter())
    }
}

/// The permission bits of a file of which only one is known: whether its owner can run it. Others can do with it what
/// they can do with its folder, but nobody else than the owner and the group can write.
fn as_open_as(folder: u32, runs: bool) -> u32 {
    match runs {
        true => 0o700 | folder & 0o075,
        false => 0o600 | folder & 0o064,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_as_open_as_its_folder_and_never_open_to_be_written_by_everyone() {
        for (folder, file, program) in [
            (0o755, 0o644, 0o755),
            (0o775, 0o664, 0o775),
            (0o700, 0o600, 0o700),
            (0o750, 0o640, 0o750),
            (0o2775, 0o664, 0o775),
            (0o1777, 0o664, 0o775),
            (0o500, 0o600, 0o700),
        ] {
            let bits = [false, true].map(|runs| as_open_as(folder, runs));
            assert_eq!(bits, [file, program], "{folder:o}");
        }
    }
}
