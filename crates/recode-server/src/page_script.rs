//! The page's main script. It is one script, written in parts: the files of `ui/dashboard`, joined in the order of
//! their names.
//!
//! The parts share one scope, so a name from one is known in all, and what a part does while it loads happens in
//! that order. They are joined here at compile time, by live UI on each load, and by `scripts/assemble-web.sh` for
//! the web version, so the page asks for one file, `/dashboard.js`.
//!
//! # Limits
//!
//! - A new part has to be added to the list below. A test compares it with the folder.
//! - An error in the browser names a line of the joined script, not the part.

use crate::live_ui::{self, LiveUiError};
use std::path::Path;

/// The name the page asks for.
pub(crate) const NAME: &str = "dashboard.js";

macro_rules! parts {
    ($($name:literal),+ $(,)?) => {
        /// The parts by their path under `ui/`, in order.
        pub(crate) const PARTS: &[&str] = &[$(concat!("dashboard/", $name)),+];
        /// All of them, as the page gets them.
        pub(crate) const WHOLE: &str = concat!($(include_str!(concat!("../ui/dashboard/", $name))),+);
    };
}

parts![
    "01-start.js",
    "02-state.js",
    "03-layout.js",
    "03-sheets.js",
    "04-messages.js",
    "05-conversations.js",
    "06-session.js",
    "07-composer.js",
    "08-model-lists.js",
    "08-models.js",
    "09-themes.js",
    "10-sandbox.js",
    "11-chats.js",
    "11-connect.js",
    "11-open-list.js",
    "11-waiting.js",
    "12-workspaces.js",
    "13-permissions-and-memory.js",
    "14-slash-commands.js",
    "15-cli-console.js",
    "16-field.js",
    "17-field-controls.js",
    "18-handoff-and-palette.js",
    "19-browser-runtime.js",
    "20-files-editor.js",
    "21-code-graph.js",
    "22-files-search.js",
    "23-files-controls.js",
    "24-toolbox-and-export.js",
    "25-attachments-and-review.js",
    "26-threads.js",
    "27-gate-and-automations.js",
    "28-loop-and-dictation.js",
    "29-growing-replies.js",
];

/// The script put together from the parts in the live UI folder.
pub(crate) fn read(folder: &Path) -> Result<Vec<u8>, LiveUiError> {
    let parts: Result<Vec<_>, _> = PARTS
        .iter()
        .map(|part| live_ui::read(folder, part))
        .collect();
    Ok(parts?.concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_the_folder_in_the_order_of_its_names() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/dashboard");
        let mut files: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| format!("dashboard/{}", entry.unwrap().file_name().to_str().unwrap()))
            .collect();
        files.sort();
        assert_eq!(files, PARTS);
    }

    #[test]
    fn live_ui_joins_the_parts_and_names_one_that_is_missing() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("dashboard")).unwrap();
        for part in PARTS {
            std::fs::write(temp.path().join(part), format!("// {part}\n")).unwrap();
        }
        let whole: String = PARTS.iter().map(|part| format!("// {part}\n")).collect();
        assert_eq!(read(temp.path()).unwrap(), whole.as_bytes());

        std::fs::remove_file(temp.path().join(PARTS[3])).unwrap();
        assert_eq!(
            read(temp.path()),
            Err(LiveUiError::Missing(PARTS[3].into()))
        );
    }
}
