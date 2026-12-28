//! Which browser is there, and which page of a project it is to look at.

use super::BrowserError;
use crate::installed_program;
use crate::page_files::PageFiles;
use std::path::{Component, Path, PathBuf};
use url::Url;

/// The page when none is named: the first of these that is there.
const USUAL: [&str; 4] = [
    "index.html",
    "public/index.html",
    "dist/index.html",
    "ui/index.html",
];
const APPLICATIONS: [&str; 6] = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
];
const COMMANDS: [&str; 6] = [
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "brave-browser",
    "msedge",
];

/// The browser that `RECODE_CHROME_BIN` names, or else one that is installed. One that a command could have put there,
/// such as one in the project, is not taken.
pub fn find_headless_browser(project: &Path) -> Option<PathBuf> {
    let named = std::env::var_os("RECODE_CHROME_BIN").map(PathBuf::from);
    let commands = || {
        let found = (COMMANDS.iter()).filter_map(|name| installed_program(name, project));
        // One that was installed as a snap cannot use its profile, so any other is better.
        found.min_by_key(|browser| browser.starts_with("/snap"))
    };
    named
        .into_iter()
        .chain(APPLICATIONS.map(PathBuf::from))
        .find(|browser| browser.is_file())
        .or_else(commands)
}

/// The page of the project that is named by its path there, or the usual one: its real path, and its
/// name.
pub fn project_page(
    project: &Path,
    asked: Option<&str>,
) -> Result<(PathBuf, String), BrowserError> {
    let no = |why: &str| BrowserError::NoPage(why.to_owned());
    let name = match asked {
        Some(asked) => asked.trim_start_matches("./"),
        None => USUAL
            .into_iter()
            .find(|usual| project.join(usual).is_file())
            .ok_or_else(|| no("No `index.html` found: name a page by its path in the project, or by its address, such as `http://127.0.0.1:PORT`."))?,
    };
    let path = Path::new(name);
    if !path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(no("The path of a page must stay in the project."));
    }
    let ending = path.extension().unwrap_or_default().to_ascii_lowercase();
    if !["html", "htm", "svg"].iter().any(|known| ending == *known) {
        return Err(no("A page is an `.html`, `.htm` or `.svg` file."));
    }
    match PageFiles::of(project).and_then(|files| files.find(path)) {
        Ok(file) => Ok((file, name.to_owned())),
        Err(why) => Err(no(&format!("`{name}` cannot be opened: {why}."))),
    }
}

/// The address of a file for the browser.
pub fn address_of(file: &Path) -> Result<String, BrowserError> {
    match Url::from_file_path(file) {
        Ok(address) => Ok(address.into()),
        Err(()) => {
            let why = format!("{} has no address", file.display());
            Err(BrowserError::NoPage(why))
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn project(pages: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonicalize().unwrap().join("project");
        fs::create_dir(&project).unwrap();
        for page in pages {
            let file = project.join(page);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "<h1>One</h1>").unwrap();
        }
        (temp, project)
    }

    #[test]
    fn the_first_usual_page_is_taken_when_none_is_named() {
        let (_temp, project) = project(&["ui/index.html", "public/index.html"]);
        let (file, name) = project_page(&project, None).unwrap();
        assert_eq!(name, "public/index.html");
        assert_eq!(file, project.join(name));
        fs::write(project.join("index.html"), "").unwrap();
        assert_eq!(project_page(&project, None).unwrap().1, "index.html");
        let (_temp, empty) = self::project(&["about.html"]);
        let error = project_page(&empty, None).unwrap_err().to_string();
        assert!(error.contains("http://127.0.0.1:PORT"), "{error}");
    }

    #[test]
    fn a_page_is_named_by_its_path_in_the_project() {
        let (_temp, project) = project(&["docs/About.HTM", ".recode/state.html", "notes.txt"]);
        let (file, name) = project_page(&project, Some("./docs/About.HTM")).unwrap();
        assert_eq!((file, &*name), (project.join(&name), "docs/About.HTM"));
        fs::write(project.with_file_name("outside.html"), "").unwrap();
        symlink("../outside.html", project.join("linked.html")).unwrap();
        for (asked, why) in [
            ("../outside.html", "must stay in the project"),
            ("/etc/page.html", "must stay in the project"),
            ("docs/../../outside.html", "must stay in the project"),
            ("linked.html", "it is outside the project"),
            (".recode/state.html", "holds a secret"),
            ("none.html", "there is no such file"),
            ("notes.txt", "A page is an"),
            ("docs", "A page is an"),
        ] {
            let error = project_page(&project, Some(asked)).unwrap_err().to_string();
            assert!(error.contains(why), "{asked}: {error}");
        }
    }

    /// Otherwise another file would be opened, or none.
    #[test]
    fn an_address_holds_the_whole_name_of_a_file() {
        let address = address_of(Path::new("/a b/c#d?e%20é.html")).unwrap();
        assert_eq!(address, "file:///a%20b/c%23d%3Fe%2520%C3%A9.html");
        let back = Url::parse(&address).unwrap().to_file_path().unwrap();
        assert_eq!(back, Path::new("/a b/c#d?e%20é.html"));
    }
}
