//! Live UI: serve the page's own files from a folder on disk instead of the copies built into
//! the binary, so a change to the dashboard's HTML, CSS or JavaScript shows on the next reload,
//! without a rebuild. It is off unless `RECODE_UI_DIR` names the folder, normally a checkout's
//! `crates/recode-server/ui`.
//!
//! Only the files the page already serves are read, each by its fixed name: nothing in a request
//! chooses the path. A file must be a regular file inside the folder, reached without a symbolic
//! link, and no larger than [`MAX_LIVE_FILE_BYTES`]. A file that cannot be read is an error the
//! page and the log show; the built-in copy is never served in its place.
//!
//! Limits: it covers the page's files only. A change to the server, the agent or the Mac app
//! still needs a rebuild. The page's files must stay in step with the running server: a page
//! that calls an API this build does not have fails the same way a mismatched release would.

use recode_core::Coded;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The environment variable that turns live UI on.
pub const UI_DIR_ENV: &str = "RECODE_UI_DIR";
/// Largest page file served from disk, in bytes. The largest built-in file is far smaller.
pub(crate) const MAX_LIVE_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Files a folder must hold to be taken for the page's folder.
const REQUIRED_FILES: [&str; 2] = ["index.html", crate::page_script::PARTS[0]];

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LiveUiError {
    #[error("{UI_DIR_ENV} is set but empty")]
    Empty,
    #[error("{UI_DIR_ENV} is not a folder: {0}")]
    NotAFolder(String),
    #[error(
        "{UI_DIR_ENV} has no {1}; point it at a checkout's crates/recode-server/ui folder: {0}"
    )]
    NotTheUiFolder(String, &'static str),
    #[error("{0} is not in the live UI folder")]
    Missing(String),
    #[error("{0} in the live UI folder is a symbolic link or not a regular file")]
    NotAFile(String),
    #[error("{0} in the live UI folder is larger than 16 MB")]
    TooLarge(String),
    #[error("{0} in the live UI folder could not be read")]
    Unreadable(String),
}

impl Coded for LiveUiError {
    fn code(&self) -> &'static str {
        match self {
            Self::Empty => "live_ui_empty",
            Self::NotAFolder(_) => "live_ui_not_a_folder",
            Self::NotTheUiFolder(..) => "live_ui_not_the_ui_folder",
            Self::Missing(_) => "live_ui_missing",
            Self::NotAFile(_) => "live_ui_not_a_file",
            Self::TooLarge(_) => "live_ui_too_large",
            Self::Unreadable(_) => "live_ui_unreadable",
        }
    }
}

/// The live UI folder named by `value` (the variable's value, if set), checked once at startup.
pub fn ui_dir_from(value: Option<&std::ffi::OsStr>) -> Result<Option<PathBuf>, LiveUiError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_empty() {
        return Err(LiveUiError::Empty);
    }
    let named = PathBuf::from(value);
    let shown = named.display().to_string();
    let folder = fs::canonicalize(&named).map_err(|_| LiveUiError::NotAFolder(shown.clone()))?;
    if !folder.is_dir() {
        return Err(LiveUiError::NotAFolder(shown));
    }
    for required in REQUIRED_FILES {
        if read(&folder, required).is_err() {
            return Err(LiveUiError::NotTheUiFolder(
                folder.display().to_string(),
                required,
            ));
        }
    }
    Ok(Some(folder))
}

/// The live UI folder from the environment, checked once at startup.
pub fn ui_dir_from_env() -> Result<Option<PathBuf>, LiveUiError> {
    ui_dir_from(std::env::var_os(UI_DIR_ENV).as_deref())
}

/// Reads the page file `name` (a fixed, built-in name such as `dashboard.css`) from `folder`.
pub(crate) fn read(folder: &Path, name: &str) -> Result<Vec<u8>, LiveUiError> {
    let target = crate::project_fs::check_no_symlink(folder, Path::new(name))
        .map_err(|_| LiveUiError::NotAFile(name.to_owned()))?;
    let meta = match fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(LiveUiError::Missing(name.to_owned()));
        }
        Err(_) => return Err(LiveUiError::Unreadable(name.to_owned())),
    };
    if !meta.is_file() {
        return Err(LiveUiError::NotAFile(name.to_owned()));
    }
    if meta.len() > MAX_LIVE_FILE_BYTES {
        return Err(LiveUiError::TooLarge(name.to_owned()));
    }
    let mut bytes = Vec::new();
    fs::File::open(&target)
        .and_then(|file| file.take(MAX_LIVE_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| LiveUiError::Unreadable(name.to_owned()))?;
    if bytes.len() as u64 > MAX_LIVE_FILE_BYTES {
        return Err(LiveUiError::TooLarge(name.to_owned()));
    }
    Ok(bytes)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn ui_folder() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let ui = temp.path().join("ui");
        fs::create_dir_all(ui.join("wasm")).unwrap();
        fs::write(ui.join("index.html"), "<!doctype html>").unwrap();
        fs::create_dir(ui.join("dashboard")).unwrap();
        fs::write(ui.join(crate::page_script::PARTS[0]), "\"use strict\";").unwrap();
        fs::write(ui.join("dashboard.css"), "body { color: red; }").unwrap();
        fs::write(ui.join("wasm/recode_wasm.js"), "wasm glue").unwrap();
        (temp, ui)
    }

    #[test]
    fn reads_each_page_file_fresh_from_the_folder() {
        let (_temp, ui) = ui_folder();
        assert_eq!(read(&ui, "dashboard.css").unwrap(), b"body { color: red; }");
        fs::write(ui.join("dashboard.css"), "body { color: blue; }").unwrap();
        assert_eq!(
            read(&ui, "dashboard.css").unwrap(),
            b"body { color: blue; }"
        );
        assert_eq!(read(&ui, "wasm/recode_wasm.js").unwrap(), b"wasm glue");
    }

    #[test]
    fn a_file_it_cannot_serve_is_an_error_not_the_built_in_copy() {
        let (temp, ui) = ui_folder();
        assert_eq!(
            read(&ui, "material.css"),
            Err(LiveUiError::Missing("material.css".into()))
        );
        fs::create_dir(ui.join("hover.css")).unwrap();
        assert_eq!(
            read(&ui, "hover.css"),
            Err(LiveUiError::NotAFile("hover.css".into()))
        );
        let outside = temp.path().join("secret.txt");
        fs::write(&outside, "outside the folder").unwrap();
        symlink(&outside, ui.join("bots.css")).unwrap();
        assert_eq!(
            read(&ui, "bots.css"),
            Err(LiveUiError::NotAFile("bots.css".into()))
        );
        let big = fs::File::create(ui.join("orb.png")).unwrap();
        big.set_len(MAX_LIVE_FILE_BYTES + 1).unwrap();
        assert_eq!(
            read(&ui, "orb.png"),
            Err(LiveUiError::TooLarge("orb.png".into()))
        );
    }

    #[test]
    fn the_folder_is_checked_once_at_startup() {
        let (temp, ui) = ui_folder();
        assert_eq!(ui_dir_from(None), Ok(None));
        assert_eq!(
            ui_dir_from(Some(ui.as_os_str())),
            Ok(Some(fs::canonicalize(&ui).unwrap()))
        );
        assert_eq!(
            ui_dir_from(Some(std::ffi::OsStr::new(""))),
            Err(LiveUiError::Empty)
        );
        let missing = temp.path().join("nope");
        assert_eq!(
            ui_dir_from(Some(missing.as_os_str())).unwrap_err().code(),
            "live_ui_not_a_folder"
        );
        assert_eq!(
            ui_dir_from(Some(ui.join("index.html").as_os_str()))
                .unwrap_err()
                .code(),
            "live_ui_not_a_folder"
        );
        // The checkout's root, not its ui folder: refused, naming what is missing.
        let error = ui_dir_from(Some(temp.path().as_os_str())).unwrap_err();
        assert_eq!(error.code(), "live_ui_not_the_ui_folder");
        assert!(error.to_string().contains("index.html"), "{error}");
    }
}
