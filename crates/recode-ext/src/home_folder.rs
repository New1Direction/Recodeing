//! Whether a project folder is the person's home folder, or holds it: see [`recode_core::home_folder`].
//!
//! Limits: links are followed in both paths. A path that cannot be resolved is compared as it is written.

use recode_core::home_folder::Wide;
use std::path::{Path, PathBuf};

/// What `folder` is for a person whose home folder is `home`. `None` for a project folder like any other, and when the
/// home folder is not known.
pub fn wide(folder: &Path, home: Option<&Path>) -> Option<Wide> {
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    let home = home.filter(|home| home.is_absolute())?;
    Wide::of(&real(folder), &real(home))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_home_folder_is_known_by_any_of_its_names() {
        let top = tempfile::tempdir().unwrap();
        let home = top.path().join("people/ada");
        std::fs::create_dir_all(home.join("code")).unwrap();
        let link = top.path().join("me");
        std::os::unix::fs::symlink(&home, &link).unwrap();
        for (folder, known_as) in [(&home, &link), (&link, &home), (&home, &home)] {
            assert_eq!(wide(folder, Some(known_as)), Some(Wide::Home));
        }
        assert_eq!(wide(top.path(), Some(&link)), Some(Wide::HoldsHome));
        assert_eq!(wide(&home.join("code"), Some(&home)), None);
        assert_eq!(wide(&home, None), None);
        assert_eq!(wide(&home, Some(Path::new(""))), None);
    }
}
