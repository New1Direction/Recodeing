//! The riffs that come with Recodeing, built into the program so they need no install step.
//!
//! The files are ordinary riff folders under `crates/recode-ext/riffs/`: a `SKILL.md` and the
//! sections it can pull in. A test checks that every file there is listed here.
//!
//! The ideas in them owe a lot to DemoLab, Copyright 2026 Google LLC, under Apache-2.0. See
//! `THIRD_PARTY_NOTICES.md`.

use crate::riffs::{self, Riff, RiffSource};
use std::path::PathBuf;

/// One riff that is part of the program.
#[derive(Debug, PartialEq, Eq)]
pub struct BuiltinRiff {
    pub name: &'static str,
    /// `SKILL.md`, front matter included.
    pub skill: &'static str,
    /// Section names and their Markdown.
    pub sections: &'static [(&'static str, &'static str)],
}

macro_rules! riff {
    ($name:literal: $($section:literal),* $(,)?) => {
        BuiltinRiff {
            name: $name,
            skill: include_str!(concat!("../riffs/", $name, "/SKILL.md")),
            sections: &[$((
                $section,
                include_str!(concat!("../riffs/", $name, "/sections/", $section, ".md")),
            )),*],
        }
    };
}

/// Every built-in riff, sorted by name.
pub const BUILTIN_RIFFS: &[BuiltinRiff] = &[
    riff!("autoresearch": "ideas", "measuring", "models"),
    riff!("cinematic": "by-hand", "images", "models", "scene-tool"),
    riff!("design": "checks", "direction", "models", "motion", "type"),
    riff!("investigate-mistakes":),
    riff!("research": "conflicts", "models", "parallel", "report"),
    riff!("visualize": "charts", "diagrams", "interactive", "models"),
];

impl BuiltinRiff {
    /// The text of one section.
    pub fn section(&self, name: &str) -> Option<&'static str> {
        self.sections
            .iter()
            .find(|(section, _)| *section == name)
            .map(|(_, text)| *text)
    }

    /// The front matter, read the same way as a riff on disk. `None` only if the program was
    /// built with a broken riff, which a test rules out.
    pub fn riff(&self) -> Option<Riff> {
        let dir = PathBuf::from(format!("built-in/{}", self.name));
        let file = dir.join("SKILL.md");
        riffs::parse_text(
            self.skill,
            &dir,
            &file,
            RiffSource::Builtin,
            &mut Vec::new(),
        )
        .ok()
    }
}

/// The built-in riff called `name`.
pub fn builtin(name: &str) -> Option<&'static BuiltinRiff> {
    BUILTIN_RIFFS.iter().find(|riff| riff.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Forgetting to list a file would leave it out of the program without an error.
    #[test]
    fn every_file_in_the_folder_is_built_in() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("riffs");
        let mut names: Vec<String> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let listed: Vec<&str> = BUILTIN_RIFFS.iter().map(|riff| riff.name).collect();
        assert_eq!(names, listed);
        for riff in BUILTIN_RIFFS {
            // One without sections has no folder for them.
            let mut sections: Vec<String> =
                std::fs::read_dir(folder.join(riff.name).join("sections"))
                    .into_iter()
                    .flatten()
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect();
            sections.sort();
            let listed: Vec<String> = riff
                .sections
                .iter()
                .map(|(name, _)| format!("{name}.md"))
                .collect();
            assert_eq!(sections, listed, "{}", riff.name);
        }
    }
}
