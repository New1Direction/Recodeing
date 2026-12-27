//! The globs behind the guarded list, and when each is compiled.
//!
//! Compiling is the expensive part, and a gate is made for every conversation and every helper,
//! often without a path ever being compared. So a list of globs is read and checked at once, and
//! compiled when the first path is compared with it.

use super::{BuiltIn, GuardDirs};
use crate::error::GateError;
use globset::{Candidate, Glob, GlobBuilder, GlobMatcher, GlobSet, GlobSetBuilder};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The pattern a [`GuardHit`](super::GuardHit) names when a category could not be compiled.
const UNREADABLE_LIST: &str = "every path, because this list could not be compiled";

/// One glob, and the text it came from.
pub(super) struct Pattern {
    pub(super) source: String,
    glob: Glob,
    matcher: OnceLock<GlobMatcher>,
}

impl Pattern {
    /// This one pattern on its own. It names the pattern that guards a path once the set the
    /// pattern is in has matched, so it is compiled only for such a path. One for each built-in
    /// pattern costs more than the sets that find guarded paths.
    pub(super) fn matcher(&self) -> &GlobMatcher {
        self.matcher.get_or_init(|| self.glob.compile_matcher())
    }
}

/// One category of the built-in list, for one set of directories.
///
/// Where letter case does not count, the patterns are kept in lower case, and so must be the paths
/// they are compared with ([`fold`]). That finds the same paths as globs that ignore case, which
/// fold ASCII letters only, and it is much cheaper to compile: a plain glob is mostly a name to look
/// up, one that ignores case is always a regular expression.
pub(super) struct Category {
    pub(super) id: &'static str,
    pub(super) what: &'static str,
    patterns: Vec<Pattern>,
    except: Vec<Glob>,
    /// `None` inside when the patterns could not be compiled.
    sets: OnceLock<Option<Sets>>,
}

/// The patterns of one category, compiled to be matched together.
struct Sets {
    patterns: GlobSet,
    except: GlobSet,
}

impl Category {
    pub(super) fn new(
        built_in: &BuiltIn,
        dirs: &GuardDirs,
        case_insensitive: bool,
    ) -> Result<Category, GateError> {
        let read = |source: &str, expanded: String| {
            let glob = if case_insensitive {
                expanded.to_ascii_lowercase()
            } else {
                expanded
            };
            compile_glob(source, &glob, false)
        };
        let mut patterns = Vec::new();
        for source in built_in.patterns {
            for expanded in expand(source, dirs) {
                patterns.push(read(source, expanded)?.0);
            }
        }
        let mut except = Vec::new();
        for source in built_in.except {
            except.push(read(source, source.to_string())?.1);
        }
        Ok(Category {
            id: built_in.id,
            what: built_in.what,
            patterns,
            except,
            sets: OnceLock::new(),
        })
    }

    /// The pattern, as written, that guards `path`. A pattern that `lifted` accepts does not count.
    /// `path` is lower case where letter case does not count. If the patterns cannot be compiled
    /// together, every path is guarded.
    pub(super) fn guarding(
        &self,
        path: &Candidate<'_>,
        lifted: impl Fn(&str) -> bool,
    ) -> Option<&str> {
        let Some(sets) = self.sets.get_or_init(|| self.compile()) else {
            return Some(UNREADABLE_LIST);
        };
        if sets.except.is_match_candidate(path) || !sets.patterns.is_match_candidate(path) {
            return None;
        }
        self.patterns
            .iter()
            .find(|pattern| pattern.matcher().is_match_candidate(path) && !lifted(&pattern.source))
            .map(|pattern| pattern.source.as_str())
    }

    /// Whether one of the patterns fits `path`, written as for [`Category::guarding`]. If they cannot be
    /// compiled together, every path does.
    pub(super) fn fits(&self, path: &Candidate<'_>) -> bool {
        let sets = self.sets.get_or_init(|| self.compile()).as_ref();
        sets.is_none_or(|sets| sets.patterns.is_match_candidate(path))
    }

    fn compile(&self) -> Option<Sets> {
        Some(Sets {
            patterns: glob_set(self.patterns.iter().map(|pattern| &pattern.glob))?,
            except: glob_set(&self.except)?,
        })
    }
}

fn glob_set<'a>(globs: impl IntoIterator<Item = &'a Glob>) -> Option<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for glob in globs {
        builder.add(glob.clone());
    }
    builder.build().ok()
}

/// `path` with its ASCII letters in lower case.
pub(super) fn fold(path: &Path) -> PathBuf {
    PathBuf::from(path.as_os_str().to_ascii_lowercase())
}

/// Turn a pattern as written into absolute globs, one for each form of the directory it is
/// anchored to.
pub(super) fn expand(source: &str, dirs: &GuardDirs) -> Vec<String> {
    let source = source.trim();
    let under = |bases: &[PathBuf], rest: &str| -> Vec<String> {
        bases
            .iter()
            .map(|base| {
                let base = globset::escape(&base.to_string_lossy());
                let base = base.trim_end_matches('/');
                if rest.is_empty() {
                    base.to_string()
                } else {
                    format!("{base}/{rest}")
                }
            })
            .collect()
    };
    /// The part of `source` after `prefix` and a slash, when `source` starts with that prefix as
    /// a whole component.
    fn after<'a>(source: &'a str, prefix: &str) -> Option<&'a str> {
        let rest = source.strip_prefix(prefix)?;
        if rest.is_empty() {
            Some("")
        } else {
            rest.strip_prefix('/')
        }
    }
    if let Some(rest) = after(source, "~") {
        return under(&dirs.home, rest);
    }
    if let Some(rest) = after(source, "{config}") {
        return under(&dirs.config, rest);
    }
    if let Some(rest) = after(source, "{data}") {
        return under(&dirs.data, rest);
    }
    if source.starts_with('/') || source.starts_with("**/") {
        return vec![source.to_string()];
    }
    if !source.contains('/') {
        // A bare name or `*.ext`: that name in any directory.
        return vec![format!("**/{source}")];
    }
    under(&dirs.roots, source.trim_start_matches("./"))
}

pub(super) fn compile_glob(
    source: &str,
    expanded: &str,
    case_insensitive: bool,
) -> Result<(Pattern, Glob), GateError> {
    let glob: Glob = GlobBuilder::new(expanded)
        .literal_separator(true)
        .case_insensitive(case_insensitive)
        .build()
        .map_err(|error| GateError::BadGlob {
            pattern: source.to_string(),
            reason: error.kind().to_string(),
        })?;
    let pattern = Pattern {
        source: source.to_string(),
        glob: glob.clone(),
        matcher: OnceLock::new(),
    };
    Ok((pattern, glob))
}

#[cfg(test)]
mod tests;
