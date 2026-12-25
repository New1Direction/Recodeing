//! Where a riff came from, and which one wins when two share a name.

use serde::Serialize;
use std::fmt;

/// Which search location a riff was found in. Earlier variants win a name clash, so every one of
/// the person's own locations wins over every project location, and any riff on disk wins over a
/// built-in one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RiffSource {
    /// The user's riffs in the config directory.
    User,
    /// `~/.agents/skills`.
    UserAgents,
    /// `~/.claude/skills`.
    UserClaude,
    /// A directory named in the `riff_dirs` setting.
    Extra,
    /// `<project>/.recode/riffs`.
    Project,
    /// `<project>/.agents/skills`.
    ProjectAgents,
    /// `<project>/.claude/skills`.
    ProjectClaude,
    /// Comes with Recodeing. Used only when no riff on disk has the name.
    Builtin,
}

impl RiffSource {
    /// The name used in listings: `project`, `project-agents`, `project-claude`, `user`,
    /// `user-agents`, `user-claude`, `extra` or `built-in`.
    pub fn as_str(self) -> &'static str {
        match self {
            RiffSource::Project => "project",
            RiffSource::ProjectAgents => "project-agents",
            RiffSource::ProjectClaude => "project-claude",
            RiffSource::User => "user",
            RiffSource::UserAgents => "user-agents",
            RiffSource::UserClaude => "user-claude",
            RiffSource::Extra => "extra",
            RiffSource::Builtin => "built-in",
        }
    }

    /// Whether the riff came with the project rather than from the user's own directories.
    pub fn is_project(self) -> bool {
        matches!(
            self,
            RiffSource::Project | RiffSource::ProjectAgents | RiffSource::ProjectClaude
        )
    }

    /// Whether the riff is in the person's own folders or their `riff_dirs`.
    pub fn is_own(self) -> bool {
        !self.is_project() && self != RiffSource::Builtin
    }
}

impl fmt::Display for RiffSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
