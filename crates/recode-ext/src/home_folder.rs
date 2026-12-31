//! Whether a project folder is the person's home folder, or holds it: see [`recode_core::home_folder`]. And what a person
//! should know of a folder that they open.
//!
//! Limits: links are followed in both paths. A path that cannot be resolved is compared as it is written. Whether a folder
//! can be written is asked of the system once, for the folder itself and not for those in it.

use recode_core::home_folder::Wide;
use std::path::{Path, PathBuf};

/// What `folder` is for a person whose home folder is `home`. `None` for a project folder like any other, and when the
/// home folder is not known.
pub fn wide(folder: &Path, home: Option<&Path>) -> Option<Wide> {
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    let home = home.filter(|home| home.is_absolute())?;
    Wide::of(&real(folder), &real(home))
}

/// What a person should know of a folder that they open. Nothing, for most.
pub fn told(folder: &Path, home: Option<&Path>) -> Vec<&'static str> {
    let wide = wide(folder, home).map(Wide::told);
    let closed = is_read_only(folder).then_some(
        "This folder is read-only: agents can read what is in it, and nothing can be added or changed directly in it.",
    );
    wide.into_iter().chain(closed).collect()
}

#[cfg(unix)]
fn is_read_only(folder: &Path) -> bool {
    use rustix::fs::{Access, access};
    use rustix::io::Errno;
    let refused = access(folder, Access::WRITE_OK).err();
    refused.is_some_and(|why| matches!(why, Errno::ACCESS | Errno::PERM | Errno::ROFS))
}

#[cfg(not(unix))]
fn is_read_only(folder: &Path) -> bool {
    std::fs::metadata(folder).is_ok_and(|folder| folder.permissions().readonly())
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

    #[test]
    fn a_home_folder_and_a_read_only_one_are_told_of() {
        use std::os::unix::fs::PermissionsExt as _;
        let top = tempfile::tempdir().unwrap();
        let (home, closed) = (top.path().join("ada"), top.path().join("ada/closed"));
        std::fs::create_dir_all(&closed).unwrap();
        assert!(told(&closed, Some(&home)).is_empty());
        assert_eq!(told(&home, Some(&home)), [Wide::Home.told()]);
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o500)).unwrap();
        if std::fs::write(closed.join("probe"), "").is_err() {
            assert!(told(&closed, Some(&home))[0].contains("read-only"));
        }
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}
