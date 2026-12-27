//! Where Field keeps what belongs to a project.

use crate::Shared;
use std::io;
use std::path::{Path, PathBuf};

/// The project's Field folder: memory, routines and the kept Chrome profile.
///
/// Field was called Aside and kept these in `.recode/aside`. The first use after the rename
/// moves that folder to `.recode/field`. When both exist, `.recode/field` is used and
/// `.recode/aside` is left as it is. When `.recode` is a link, nothing is moved: the folder it leads to
/// can be another program's, whose `aside` is something else.
pub(super) fn field_dir(state: &Shared) -> Result<PathBuf, String> {
    let recode_dir = state.current_project().join(".recode");
    let dir = recode_dir.join("field");
    let legacy = recode_dir.join("aside");
    let is_dir = |path: &Path| path.symlink_metadata().is_ok_and(|found| found.is_dir());
    let found = dir.symlink_metadata();
    let is_missing = found.is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
    if !is_missing || !is_dir(&legacy) {
        return Ok(dir);
    }
    let moved = match is_dir(&recode_dir) {
        true => std::fs::rename(&legacy, &dir),
        false => Err(io::Error::other("`.recode` is a link. Move it yourself")),
    };
    match moved {
        // Another request may have moved it a moment ago.
        Err(error) if !is_dir(&dir) => Err(format!(
            "Could not move .recode/aside to .recode/field: {error}"
        )),
        _ => Ok(dir),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::tests::test_state;
    use std::fs;
    use std::sync::{Arc, RwLock};

    #[test]
    fn a_folder_that_a_link_leads_to_is_not_moved() {
        let temp = tempfile::tempdir().unwrap();
        let (project, other) = (temp.path().join("project"), temp.path().join("other"));
        fs::create_dir(&project).unwrap();
        fs::create_dir_all(other.join("aside")).unwrap();
        fs::write(other.join("aside/memory.md"), "Not Recodeing's").unwrap();
        std::os::unix::fs::symlink(&other, project.join(".recode")).unwrap();
        let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        state.project_dir = RwLock::new(project);

        let refused = field_dir(&state).unwrap_err();
        assert!(refused.contains("`.recode` is a link"), "{refused}");
        assert!(other.join("aside/memory.md").exists());
        assert!(!other.join("field").exists());

        // Without such a folder the link is used as it is.
        fs::rename(other.join("aside"), other.join("else")).unwrap();
        assert!(field_dir(&state).is_ok());
    }
}
