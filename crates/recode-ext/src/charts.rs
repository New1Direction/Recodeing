//! Charts: the guidance files the agent follows.
//!
//! A chart is a Markdown file of written instructions. The file name stays `AGENTS.md` because
//! other tools read it too; where a directory has none, `AGENT.md` or `CLAUDE.md` is read instead
//! (see [`recode_core::names`]).
//!
//! # What is loaded, and when
//!
//! | Chart | When |
//! | --- | --- |
//! | The user's own, in the config directory | At the start |
//! | One per directory, from the working directory up to the home directory (or to `/` when the working directory is not under home) | At the start |
//! | Files a chart points at with `@path` | With the chart that mentions them |
//! | A mentioned file whose front matter has `globs` | Once a file matching one of the globs has been read ([`ChartBook::on_read`]) |
//! | One per directory *below* the working directory | Once a file in or under that directory has been read ([`ChartBook::on_read`]) |
//!
//! Charts are ordered from most general to most specific: the user's chart, then the outermost
//! directory, down to the working directory. A chart's mentions follow it directly.
//!
//! # Mentions
//!
//! `@docs/style.md` in a chart pulls that file in. Paths are relative to the chart that holds the
//! mention; `@~/notes.md` is relative to the home directory; globs such as `@docs/**/*.md` are
//! expanded in name order. A mention is `@` at the start of a word followed by path characters;
//! `name@example.com` is not one. Mentions inside fenced code blocks and inline code are ignored.
//! Absolute paths are ignored. Mentioned files may mention more files, up to
//! [`ChartOptions::max_depth`] levels; each file is included once however often it is mentioned,
//! which also ends cycles.
//!
//! # Size
//!
//! A file longer than [`ChartOptions::max_file_bytes`] is cut and ends with a note saying so. All
//! charts together stay under [`ChartOptions::max_total_bytes`]; the budget is given to the most
//! specific directory charts first, and files that no longer fit are left out and listed in
//! [`ChartBook::omitted`] and in the rendered text, so the model can still read them itself.
//!
//! # Blocking
//!
//! Everything here reads files with blocking calls. [`ChartBook::open`] walks directories for
//! glob mentions. Call both it and [`ChartBook::on_read`] from `tokio::task::spawn_blocking`.
//!
//! # Limits
//!
//! - Charts are instructions, and a chart in a repository you did not write is still read. A
//!   mention can reach outside the project (`@~/...`, `@../...`). Files that look like secrets
//!   (keys, `.env`, credential stores, the data directory) are refused, as is anything matching
//!   [`ChartOptions::deny`]; nothing else is held back. The check ignores letter case and looks
//!   at the real file behind a symlink. It also covers a directory chart that is itself a link
//!   (`AGENTS.md -> ~/.ssh/id_rsa`): such a chart is skipped with a `chart_guarded` warning. The
//!   list of secret-looking names is a list, not a proof: a private file with an ordinary name is
//!   read like any other.
//! - Walking up from a working directory outside home goes all the way to `/`. A chart that
//!   somebody else can write there (`/tmp/AGENTS.md`) is read like the others.
//! - Indented (four-space) code blocks are not recognised as code. Fenced blocks and backtick
//!   spans are.
//! - A glob mention looks at no more than 20,000 directory entries and returns no more than 200
//!   files, does not enter `.git` or `node_modules`, and goes at most 12 directories deep.
//! - A `globs` front-matter block on a directory chart (not a mentioned file) is ignored: those
//!   charts always load.
//! - Front matter is removed from every chart. A chart that opens with a `---` line, lines of
//!   the form `key: value`, and another `---` line loses that block even if it was meant as text.
//! - A file with `globs` reacts only to reads that happen after it became known. Reads made
//!   before the chart that mentions it was loaded do not count.
//! - The state lives in memory. To rebuild it for a resumed take, open a new book and call
//!   [`ChartBook::replay`] with the paths the take has read.

use crate::frontmatter;
use crate::fsutil::{self, ReadError};
use crate::guard::SECRET_GLOBS;
use crate::warning::Warning;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use recode_core::names::{CHART_FALLBACKS, CHART_FILE};
use recode_core::paths::Dirs;
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

/// Companion design-system guidance file auto-loaded alongside `AGENTS.md`.
pub const DESIGN_FILE: &str = "DESIGN.md";

/// Mention chains are never followed deeper than this, whatever the options say.
const DEPTH_CEILING: usize = 16;
const GLOB_WALK_DEPTH: usize = 12;
const GLOB_WALK_ENTRIES: usize = 20_000;
const GLOB_MAX_MATCHES: usize = 200;
/// When less than this is left of the total budget, a file that does not fit is left out whole
/// instead of being cut down to a fragment.
const MIN_USEFUL_BYTES: usize = 256;

/// Limits and filters for loading charts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartOptions {
    /// How many levels of mentions are followed. `1` reads the files a directory chart mentions
    /// and nothing they mention. Capped at 16.
    pub max_depth: usize,
    /// The most bytes taken from one file.
    pub max_file_bytes: u64,
    /// The most bytes taken from all charts together, over the whole life of the book.
    pub max_total_bytes: u64,
    /// Globs of files to leave out without comment. A pattern with no leading `/` or `**/`
    /// matches at any depth; `~/` is the home directory; the single pattern `*` turns charts off.
    pub ignore: Vec<String>,
    /// Globs of files a mention may never pull in, on top of the built-in list of secret-looking
    /// files. Same pattern rules as `ignore`, except that letter case is ignored. A refused
    /// mention is reported as a warning. A directory chart is held to the same list only when it
    /// is reached through a symlink, and then by the path the link ends at.
    pub deny: Vec<String>,
}

impl Default for ChartOptions {
    fn default() -> Self {
        Self {
            max_depth: 5,
            max_file_bytes: 64 * 1024,
            max_total_bytes: 256 * 1024,
            ignore: Vec::new(),
            deny: Vec::new(),
        }
    }
}

/// Why a chart is part of the set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartScope {
    /// The user's own chart in the config directory.
    User,
    /// A chart in the working directory or one of its parents.
    Ancestor,
    /// A chart in a directory below the working directory, found when a file there was read.
    Subdirectory,
    /// A file another chart mentions with `@path`.
    Mention,
}

/// One guidance file, ready to show to the model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Chart {
    /// Where the file is. Absolute when the working directory given to the book was.
    pub path: PathBuf,
    pub scope: ChartScope,
    /// For a mention: the chart that mentions it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mentioned_by: Option<PathBuf>,
    /// The file's text without front matter. Ends with a note when the file was cut.
    pub text: String,
    /// The `globs` that made this chart conditional. Empty for a chart that always loads.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub globs: Vec<String>,
    /// Size of the file on disk.
    pub bytes: u64,
    /// Only the beginning of the file is in `text`.
    pub truncated: bool,
}

/// A mentioned file that is waiting for a matching file to be read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PendingChart {
    pub path: PathBuf,
    /// The globs from its front matter, as written.
    pub globs: Vec<String>,
    /// The chart that mentions it.
    pub mentioned_by: PathBuf,
}

/// The chart file in `dir`: `AGENTS.md`, or the first fallback name that exists.
pub fn find_in_dir(dir: &Path) -> Option<PathBuf> {
    std::iter::once(CHART_FILE)
        .chain(CHART_FALLBACKS)
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

/// The charts that always load for `cwd`, from most general to most specific: the user's chart,
/// then one per directory from the outermost parent down to `cwd`. The walk up stops at the home
/// directory, or at the file-system root when `cwd` is not under home. Mentions are not followed.
///
/// `cwd` should be absolute. Blocking: one or two `stat` calls per directory.
pub fn discover(dirs: &Dirs, cwd: &Path) -> Vec<PathBuf> {
    chain(dirs, &fsutil::normalize(cwd))
        .into_iter()
        .map(|(_, path)| path)
        .collect()
}

fn chain(dirs: &Dirs, cwd: &Path) -> Vec<(ChartScope, PathBuf)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(file) = find_in_dir(&dirs.config) {
        seen.insert(fsutil::canonical(&file));
        out.push((ChartScope::User, file));
    }
    let home = fsutil::canonical(&dirs.home);
    let mut found = Vec::new();
    let mut dir = Some(cwd.to_path_buf());
    // A path has far fewer than 256 parents; the bound only guards against a surprise.
    for _ in 0..256 {
        let Some(current) = dir else { break };
        let design = current.join(DESIGN_FILE);
        if design.is_file() {
            found.push(design);
        }
        if let Some(file) = find_in_dir(&current) {
            found.push(file);
        }
        if current == dirs.home || fsutil::canonical(&current) == home {
            break;
        }
        dir = current.parent().map(Path::to_path_buf);
    }
    for file in found.into_iter().rev() {
        if seen.insert(fsutil::canonical(&file)) {
            out.push((ChartScope::Ancestor, file));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Mentions
// ---------------------------------------------------------------------------------------------

/// One `@path` found in a chart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mention {
    /// The text after the `@`, with trailing punctuation removed.
    pub token: String,
    /// Line of the mention, counting from 1.
    pub line: usize,
}

fn blank_range(bytes: &mut [u8], start: usize, end: usize) {
    for byte in bytes.iter_mut().take(end).skip(start) {
        if *byte != b'\n' {
            *byte = b' ';
        }
    }
}

/// A copy of the text in which fenced code blocks and inline code spans are overwritten with
/// spaces. Offsets and line breaks stay where they were.
fn mask_code(text: &str) -> Vec<u8> {
    let mut out = text.as_bytes().to_vec();

    // Fenced blocks: a line starting with three or more backticks or tildes, up to a line that
    // starts with at least as many of the same character and has nothing after them.
    let mut fence: Option<(u8, usize)> = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start_matches([' ', '\t']);
        let marker = trimmed
            .bytes()
            .next()
            .filter(|byte| *byte == b'`' || *byte == b'~');
        let run = marker
            .map(|mark| trimmed.bytes().take_while(|byte| *byte == mark).count())
            .unwrap_or(0);
        let after = trimmed.get(run..).unwrap_or("");
        match fence {
            None => {
                // A backtick fence may not have a backtick later on its line; that is inline code.
                if let Some(mark) = marker
                    && run >= 3
                    && !(mark == b'`' && after.contains('`'))
                {
                    fence = Some((mark, run));
                    blank_range(&mut out, offset, offset + line.len());
                }
            }
            Some((mark, length)) => {
                blank_range(&mut out, offset, offset + line.len());
                if marker == Some(mark) && run >= length && after.trim().is_empty() {
                    fence = None;
                }
            }
        }
        offset += line.len();
    }

    // Inline code: a run of backticks up to the next run of the same length in the same paragraph.
    let mut i = 0;
    while i < out.len() {
        if out.get(i) != Some(&b'`') {
            i += 1;
            continue;
        }
        let run = out.iter().skip(i).take_while(|byte| **byte == b'`').count();
        match closing_run(&out, i + run, run) {
            Some(close) => {
                blank_range(&mut out, i, close + run);
                i = close + run;
            }
            None => i += run,
        }
    }
    out
}

/// The start of the next run of exactly `length` backticks at or after `from`, unless a blank
/// line comes first.
fn closing_run(bytes: &[u8], from: usize, length: usize) -> Option<usize> {
    let mut i = from;
    let mut line_is_blank = false;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'`' => {
                let run = bytes.iter().skip(i).take_while(|b| **b == b'`').count();
                if run == length {
                    return Some(i);
                }
                i += run;
                line_is_blank = false;
            }
            b'\n' => {
                if line_is_blank {
                    return None;
                }
                line_is_blank = true;
                i += 1;
            }
            b' ' | b'\t' | b'\r' => i += 1,
            _ => {
                line_is_blank = false;
                i += 1;
            }
        }
    }
    None
}

fn mention_char(c: char, brace_depth: usize) -> bool {
    c.is_alphanumeric()
        || matches!(
            c,
            '.' | '_' | '~' | '/' | '*' | '?' | '[' | ']' | '{' | '}' | '-' | '+'
        )
        || (c == ',' && brace_depth > 0)
}

/// Remove punctuation that belongs to the sentence, not the path: trailing `.,;:!?)`, and a
/// trailing `]` or `}` that closes nothing opened inside the token.
///
/// One pass over the token and one walk back from its end. A chart is text from a repository
/// someone else wrote, and counting the brackets again for every character removed made a line
/// of sixty thousand `]` take the better part of a minute.
fn trim_token(token: &str) -> &str {
    let bytes = token.as_bytes();
    let count = |wanted: u8| bytes.iter().filter(|byte| **byte == wanted).count();
    let mut spare_square = count(b']').saturating_sub(count(b'['));
    let mut spare_brace = count(b'}').saturating_sub(count(b'{'));
    let mut end = bytes.len();
    while let Some(&last) = end.checked_sub(1).and_then(|index| bytes.get(index)) {
        match last {
            b'.' | b',' | b';' | b':' | b'!' | b'?' | b')' => {}
            b']' if spare_square > 0 => spare_square -= 1,
            b'}' if spare_brace > 0 => spare_brace -= 1,
            _ => break,
        }
        end -= 1;
    }
    // Only ASCII bytes were stepped over, so `end` is still on a character boundary.
    token.get(..end).unwrap_or(token)
}

/// Extract `@path` mention tokens from text outside fenced code blocks and inline code spans.
pub fn extract_mentions(text: &str) -> Vec<String> {
    mentions(text).into_iter().map(|m| m.token).collect()
}

/// Find the `@path` mentions in a chart's text, in order.
pub(crate) fn mentions(text: &str) -> Vec<Mention> {
    let masked = mask_code(text);
    let mut out = Vec::new();
    let mut line = 1;
    for (index, byte) in masked.iter().enumerate() {
        if *byte == b'\n' {
            line += 1;
            continue;
        }
        if *byte != b'@' {
            continue;
        }
        // The byte is an ASCII `@` in the original too, so both slices split at a character.
        let (Some(before), Some(after)) = (text.get(..index), text.get(index + 1..)) else {
            continue;
        };
        let glued = before.chars().next_back().is_some_and(|previous| {
            previous.is_alphanumeric()
                || matches!(
                    previous,
                    '_' | '.' | '-' | '/' | '@' | '\\' | '$' | '+' | '=' | '#'
                )
        });
        if glued {
            continue;
        }
        let mut depth = 0usize;
        let mut end = 0;
        for (at, c) in after.char_indices() {
            if !mention_char(c, depth) {
                break;
            }
            if c == '{' {
                depth += 1;
            } else if c == '}' {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            end = at + c.len_utf8();
        }
        let token = trim_token(after.get(..end).unwrap_or(""));
        if !token.is_empty() {
            out.push(Mention {
                token: token.to_string(),
                line,
            });
        }
    }
    out
}

fn has_glob(text: &str) -> bool {
    text.contains(['*', '?', '[', '{'])
}

/// Whether a mention that resolved to nothing is worth a warning: `@docs/x.md` is, `@alice` is
/// most likely a name.
fn looks_like_path(token: &str) -> bool {
    token.contains('/')
        || token
            .rsplit_once('.')
            .is_some_and(|(stem, extension)| !stem.is_empty() && !extension.is_empty())
}

// ---------------------------------------------------------------------------------------------
// The book
// ---------------------------------------------------------------------------------------------

#[derive(Debug)]
struct Pending {
    path: PathBuf,
    globs: Vec<String>,
    matcher: GlobSet,
    mentioned_by: PathBuf,
    /// How many mentions deep this file is.
    depth: usize,
}

/// A chart just read, with the mentions found in it.
struct Loaded {
    chart: Chart,
    mentions: Vec<Mention>,
}

/// The charts of one take: what loads at the start, and what becomes active as files are read.
///
/// ```no_run
/// # use recode_ext::charts::{ChartBook, ChartOptions};
/// # use recode_core::paths::Dirs;
/// # use std::path::Path;
/// # let dirs = Dirs::from_env().unwrap();
/// let mut book = ChartBook::open(&dirs, Path::new("/work/app"), ChartOptions::default());
/// let system_prompt_part = book.render();
/// // later, after the agent reads a file:
/// let newly_active = book.on_read(Path::new("/work/app/web/src/App.tsx"));
/// let message_for_the_model = recode_ext::charts::render(&newly_active);
/// ```
#[derive(Debug)]
pub struct ChartBook {
    home: PathBuf,
    cwd: PathBuf,
    cwd_real: PathBuf,
    data_real: PathBuf,
    options: ChartOptions,
    ignore_all: bool,
    ignore: GlobSet,
    deny: GlobSet,
    /// Real paths of every file loaded or waiting. A file is never taken twice.
    seen: HashSet<PathBuf>,
    budget: u64,
    initial: Vec<Chart>,
    activated: Vec<Chart>,
    pending: Vec<Pending>,
    checked_dirs: HashSet<PathBuf>,
    warnings: Vec<Warning>,
    undelivered_warnings: usize,
    omitted: Vec<PathBuf>,
}

impl ChartBook {
    /// Find and load the charts for `cwd` (absolute). Never fails: files that cannot be used are
    /// reported in [`ChartBook::warnings`].
    ///
    /// Blocking: reads every chart and walks directories for glob mentions.
    pub fn open(dirs: &Dirs, cwd: &Path, options: ChartOptions) -> ChartBook {
        let cwd = fsutil::normalize(cwd);
        let mut warnings = Vec::new();
        let ignore_all = options.ignore.iter().any(|pattern| pattern.trim() == "*");
        let ignore = pattern_set(&options.ignore, &dirs.home, "ignore", false, &mut warnings);
        let mut deny_patterns: Vec<String> = SECRET_GLOBS
            .iter()
            .map(|pattern| pattern.to_string())
            .collect();
        deny_patterns.extend(options.deny.iter().cloned());
        // Letter case is ignored: on macOS and Windows `.ENV` opens the file named `.env`.
        let deny = pattern_set(&deny_patterns, &dirs.home, "deny", true, &mut warnings);
        let mut book = ChartBook {
            home: dirs.home.clone(),
            cwd_real: fsutil::canonical(&cwd),
            cwd: cwd.clone(),
            data_real: fsutil::canonical(&dirs.data),
            budget: options.max_total_bytes,
            options,
            ignore_all,
            ignore,
            deny,
            seen: HashSet::new(),
            initial: Vec::new(),
            activated: Vec::new(),
            pending: Vec::new(),
            checked_dirs: HashSet::new(),
            warnings,
            undelivered_warnings: 0,
            omitted: Vec::new(),
        };
        if book.ignore_all {
            return book;
        }

        // Read the most specific charts first so that they get the budget, then lay everything
        // out from general to specific.
        let files = chain(dirs, &cwd);
        let mut loaded: Vec<Option<Loaded>> = Vec::new();
        for (scope, path) in files.iter().rev() {
            loaded.push(book.read(path, *scope, None, 0));
        }
        let mut out = Vec::new();
        for entry in loaded.into_iter().rev().flatten() {
            book.place(entry, 0, &mut out);
        }
        book.initial = out;
        book
    }

    /// The charts to load at the start, from most general to most specific.
    pub fn initial(&self) -> &[Chart] {
        &self.initial
    }

    /// Charts that became active through [`ChartBook::on_read`], in the order they did.
    pub fn activated(&self) -> &[Chart] {
        &self.activated
    }

    /// Every chart in force: [`ChartBook::initial`] followed by [`ChartBook::activated`].
    pub fn active(&self) -> Vec<&Chart> {
        self.initial.iter().chain(&self.activated).collect()
    }

    /// Mentioned files with `globs` that no file read so far has matched.
    pub fn pending(&self) -> Vec<PendingChart> {
        self.pending
            .iter()
            .map(|pending| PendingChart {
                path: pending.path.clone(),
                globs: pending.globs.clone(),
                mentioned_by: pending.mentioned_by.clone(),
            })
            .collect()
    }

    /// Files left out because the total size cap was reached.
    pub fn omitted(&self) -> &[PathBuf] {
        &self.omitted
    }

    /// Every problem met so far.
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// The problems met since the last call to this method. Lets a front end show each one once.
    pub fn take_warnings(&mut self) -> Vec<Warning> {
        let fresh = self
            .warnings
            .get(self.undelivered_warnings..)
            .unwrap_or(&[])
            .to_vec();
        self.undelivered_warnings = self.warnings.len();
        fresh
    }

    /// Tell the book that the take has read `path`. Returns the charts that become active because
    /// of it, each one only the first time: charts of directories between the working directory
    /// and the file, and mentioned files whose `globs` match the path. Returns nothing for a
    /// path that changes nothing, which is the usual case and costs one `stat` once a directory
    /// has been looked at.
    ///
    /// A relative path is taken from the working directory. Blocking: may read files.
    pub fn on_read(&mut self, path: &Path) -> Vec<Chart> {
        if self.ignore_all {
            return Vec::new();
        }
        let absolute = if path.is_absolute() {
            fsutil::normalize(path)
        } else {
            fsutil::normalize(&self.cwd.join(path))
        };
        let mut out = Vec::new();

        for dir in self.dirs_below_cwd(&absolute) {
            if !self.checked_dirs.insert(dir.clone()) {
                continue;
            }
            if let Some(file) = find_in_dir(&dir)
                && let Some(loaded) = self.read(&file, ChartScope::Subdirectory, None, 0)
            {
                self.place(loaded, 0, &mut out);
            }
        }

        if !self.pending.is_empty() {
            let real = fsutil::canonical(&absolute);
            // Activating one chart can add new waiting charts that match the same path, so look
            // again until nothing matches. Each round removes one entry, and entries are only
            // added for files not seen before, so this ends.
            while let Some(index) = self
                .pending
                .iter()
                .position(|p| p.matcher.is_match(&absolute) || p.matcher.is_match(&real))
            {
                let pending = self.pending.remove(index);
                if let Some(mut loaded) = self.load(
                    &pending.path,
                    ChartScope::Mention,
                    Some(&pending.mentioned_by),
                    pending.depth,
                    false,
                ) {
                    loaded.chart.globs = pending.globs;
                    self.place(loaded, pending.depth, &mut out);
                }
            }
        }

        self.activated.extend(out.iter().cloned());
        out
    }

    /// Call [`ChartBook::on_read`] for each path and drop the results. For a resumed take: after
    /// replaying the paths it read before, the book knows which charts were already delivered.
    pub fn replay<'p>(&mut self, paths: impl IntoIterator<Item = &'p Path>) {
        for path in paths {
            let _ = self.on_read(path);
        }
    }

    /// The start set as one block of text for the system prompt: each file introduced by its
    /// path, then a note naming any files left out for size. Empty when there are no charts.
    /// The text depends only on the files, so it is stable from one request to the next.
    pub fn render(&self) -> String {
        let mut out = render(&self.initial);
        if !self.omitted.is_empty() {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            let names: Vec<String> = self
                .omitted
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            out.push_str(&format!(
                "[Guidance files left out because together they pass the size limit of {} bytes: {}. Read them yourself when they matter.]",
                self.options.max_total_bytes,
                names.join(", ")
            ));
        }
        out
    }

    fn warn(&mut self, warning: Warning) {
        self.warnings.push(warning);
    }

    /// Record a file that is left out because the total size cap is used up.
    fn omit(&mut self, path: &Path) {
        self.omitted.push(path.to_path_buf());
        self.warn(
            Warning::new(
                "chart_over_budget",
                format!(
                    "guidance file left out: all guidance together is limited to {} bytes",
                    self.options.max_total_bytes
                ),
            )
            .at(path),
        );
    }

    /// The directories from just below the working directory down to the one holding `absolute`
    /// (or `absolute` itself when it is a directory). Empty when the path is not under the
    /// working directory.
    fn dirs_below_cwd(&self, absolute: &Path) -> Vec<PathBuf> {
        let real;
        let (base, relative) = if let Ok(relative) = absolute.strip_prefix(&self.cwd) {
            (&self.cwd, relative)
        } else if let Ok(relative) = absolute.strip_prefix(&self.cwd_real) {
            (&self.cwd_real, relative)
        } else {
            real = fsutil::canonical(absolute);
            match real.strip_prefix(&self.cwd_real) {
                Ok(relative) => (&self.cwd_real, relative),
                Err(_) => return Vec::new(),
            }
        };
        let parts: Vec<Component<'_>> = relative.components().collect();
        let count = if absolute.is_dir() {
            parts.len()
        } else {
            parts.len().saturating_sub(1)
        };
        let mut out = Vec::new();
        let mut dir = base.clone();
        for part in parts.into_iter().take(count.min(64)) {
            let Component::Normal(name) = part else {
                break;
            };
            dir.push(name);
            out.push(dir.clone());
        }
        out
    }

    /// Take a file for the first time: skip it when it is ignored or already known.
    fn read(
        &mut self,
        path: &Path,
        scope: ChartScope,
        mentioned_by: Option<&Path>,
        depth: usize,
    ) -> Option<Loaded> {
        let real = fsutil::canonical(path);
        if self.ignore.is_match(path) || self.ignore.is_match(&real) {
            return None;
        }
        // A repository can commit `AGENTS.md` as a link to `~/.ssh/id_rsa`. A chart that is
        // reached through a link is judged by where the link ends. (Mentions were judged in
        // `resolve`, by both spellings.)
        if scope != ChartScope::Mention && real.as_path() != path && self.guarded(&real, &real) {
            self.warn(
                Warning::new(
                    "chart_guarded",
                    format!(
                        "guidance file skipped: it is a link to {}, which looks like it holds secrets or is on the deny list",
                        real.display()
                    ),
                )
                .at(path),
            );
            return None;
        }
        if !self.seen.insert(real) {
            return None;
        }
        self.load(path, scope, mentioned_by, depth, true)
    }

    /// Whether a file may not be shown to the model: it is on the deny list under either
    /// spelling of its path, or it sits in the data directory (takes, tapes, the lockbox).
    fn guarded(&self, path: &Path, real: &Path) -> bool {
        self.deny.is_match(path) || self.deny.is_match(real) || real.starts_with(&self.data_real)
    }

    /// Read one chart file. With `may_wait`, a mentioned file that has `globs` is parked until a
    /// matching file is read, and `None` is returned.
    fn load(
        &mut self,
        path: &Path,
        scope: ChartScope,
        mentioned_by: Option<&Path>,
        depth: usize,
        may_wait: bool,
    ) -> Option<Loaded> {
        let file = match fsutil::read_text(path, self.options.max_file_bytes) {
            Ok(file) => file,
            Err(ReadError::Io(error)) => {
                self.warn(
                    Warning::new(
                        "chart_unreadable",
                        format!("guidance file skipped: it could not be read ({error})"),
                    )
                    .at(path),
                );
                return None;
            }
            Err(ReadError::NotText) => {
                self.warn(
                    Warning::new(
                        "chart_not_text",
                        "guidance file skipped: it is not UTF-8 text",
                    )
                    .at(path),
                );
                return None;
            }
        };

        let (globs, always, body) = front_matter(&file.text);
        if may_wait
            && scope == ChartScope::Mention
            && !globs.is_empty()
            && !always
            && let Some(from) = mentioned_by
        {
            let matcher = self.glob_matcher(path, &globs);
            self.pending.push(Pending {
                path: path.to_path_buf(),
                globs,
                matcher,
                mentioned_by: from.to_path_buf(),
                depth,
            });
            return None;
        }

        let mut text = body.trim_start_matches(['\r', '\n']).trim_end().to_string();
        if text.is_empty() {
            return None;
        }
        if self.budget == 0 {
            self.omit(path);
            return None;
        }
        let mut truncated = file.truncated;
        let budget = usize::try_from(self.budget).unwrap_or(usize::MAX);
        if text.len() > budget {
            if budget < MIN_USEFUL_BYTES {
                // A few leftover bytes of a file help nobody; leave it out whole.
                self.omit(path);
                return None;
            }
            cut(&mut text, budget);
            truncated = true;
        }
        self.budget = self.budget.saturating_sub(text.len() as u64);
        let found = mentions(&text);
        if truncated {
            self.warn(
                Warning::new(
                    "chart_truncated",
                    format!(
                        "guidance file cut short: it is {} bytes and {} are used",
                        file.bytes,
                        text.len()
                    ),
                )
                .at(path),
            );
            text.push_str(&format!(
                "\n\n[Cut short: this file is {} bytes and only the first {} are shown. Read {} for the rest.]",
                file.bytes,
                text.len(),
                path.display()
            ));
        }
        Some(Loaded {
            chart: Chart {
                path: path.to_path_buf(),
                scope,
                mentioned_by: mentioned_by.map(Path::to_path_buf),
                text,
                globs: Vec::new(),
                bytes: file.bytes,
                truncated,
            },
            mentions: found,
        })
    }

    /// Add a loaded chart to `out`, followed by the files it mentions. `depth` is how many
    /// mentions deep the chart itself is; the recursion is bounded by the depth limit.
    fn place(&mut self, loaded: Loaded, depth: usize, out: &mut Vec<Chart>) {
        let Loaded { chart, mentions } = loaded;
        let path = chart.path.clone();
        out.push(chart);
        if mentions.is_empty() {
            return;
        }
        if depth >= self.options.max_depth.min(DEPTH_CEILING) {
            self.warn(
                Warning::new(
                    "mention_too_deep",
                    format!(
                        "mentions in this file are not followed: it is already {depth} mentions deep"
                    ),
                )
                .at(&path),
            );
            return;
        }
        for mention in mentions {
            for target in self.resolve(&path, &mention) {
                if let Some(next) = self.read(&target, ChartScope::Mention, Some(&path), depth + 1)
                {
                    self.place(next, depth + 1, out);
                }
            }
        }
    }

    /// The files a mention stands for.
    fn resolve(&mut self, from: &Path, mention: &Mention) -> Vec<PathBuf> {
        let token = mention.token.as_str();
        if token.starts_with('/') {
            self.warn(
                Warning::new(
                    "mention_absolute",
                    format!(
                        "`@{token}` is ignored: mentions must be relative to the file or start with `~/`"
                    ),
                )
                .at(from)
                .position(mention.line, 1),
            );
            return Vec::new();
        }
        let (base, rest) = if let Some(rest) = token.strip_prefix("~/") {
            (self.home.clone(), rest)
        } else if token.starts_with('~') {
            return Vec::new();
        } else {
            match from.parent() {
                Some(parent) => (parent.to_path_buf(), token),
                None => return Vec::new(),
            }
        };
        if rest.is_empty() {
            return Vec::new();
        }

        let candidates = if has_glob(rest) {
            self.expand_glob(&base, rest, from, mention)
        } else {
            let path = fsutil::normalize(&base.join(rest));
            match std::fs::metadata(&path) {
                Ok(metadata) if metadata.is_file() => vec![path],
                Ok(_) => Vec::new(),
                Err(_) => {
                    if looks_like_path(token) {
                        self.warn(
                            Warning::new(
                                "mention_not_found",
                                format!("`@{token}` points at a file that does not exist"),
                            )
                            .at(from)
                            .position(mention.line, 1),
                        );
                    }
                    Vec::new()
                }
            }
        };

        let mut allowed = Vec::new();
        for path in candidates {
            let real = fsutil::canonical(&path);
            if self.guarded(&path, &real) {
                self.warn(
                    Warning::new(
                        "mention_guarded",
                        format!(
                            "`@{token}` is ignored: {} looks like it holds secrets or is on the deny list",
                            path.display()
                        ),
                    )
                    .at(from)
                    .position(mention.line, 1),
                );
            } else {
                allowed.push(path);
            }
        }
        allowed
    }

    fn expand_glob(
        &mut self,
        base: &Path,
        pattern: &str,
        from: &Path,
        mention: &Mention,
    ) -> Vec<PathBuf> {
        // Walk from the deepest directory the pattern names outright.
        let mut prefix = PathBuf::new();
        let mut rest: Vec<&str> = Vec::new();
        for part in pattern.split('/').filter(|part| !part.is_empty()) {
            if rest.is_empty() && !has_glob(part) {
                prefix.push(part);
            } else {
                rest.push(part);
            }
        }
        let root = fsutil::normalize(&base.join(prefix));
        let rest_pattern = rest.join("/");
        let matcher = match GlobBuilder::new(&rest_pattern)
            .literal_separator(true)
            .build()
        {
            Ok(glob) => glob.compile_matcher(),
            Err(error) => {
                self.warn(
                    Warning::new(
                        "mention_bad_glob",
                        format!("`@{}` is ignored: {error}", mention.token),
                    )
                    .at(from)
                    .position(mention.line, 1),
                );
                return Vec::new();
            }
        };
        let depth = if rest_pattern.contains("**") {
            GLOB_WALK_DEPTH
        } else {
            rest.len()
        };
        let walk = fsutil::walk_files(&root, depth, GLOB_WALK_ENTRIES, &|name| {
            name == ".git" || name == "node_modules"
        });
        let mut matches: Vec<PathBuf> = walk
            .files
            .iter()
            .filter(|relative| matcher.is_match(fsutil::slash_path(relative)))
            .map(|relative| root.join(relative))
            .collect();
        let too_many = matches.len() > GLOB_MAX_MATCHES;
        matches.truncate(GLOB_MAX_MATCHES);
        if walk.truncated || too_many {
            self.warn(
                Warning::new(
                    "mention_glob_truncated",
                    format!(
                        "`@{}` matches more than is read: at most {GLOB_MAX_MATCHES} files out of the first {GLOB_WALK_ENTRIES} directory entries",
                        mention.token
                    ),
                )
                .at(from)
                .position(mention.line, 1),
            );
        }
        matches
    }

    /// Compile a conditional chart's globs. A glob starting with `./` or `../` is relative to
    /// the chart; any other glob matches at any depth.
    fn glob_matcher(&mut self, chart: &Path, globs: &[String]) -> GlobSet {
        let dir = chart.parent().unwrap_or(Path::new("/")).to_path_buf();
        let dir_real = fsutil::canonical(&dir);
        let mut builder = GlobSetBuilder::new();
        for glob in globs {
            let mut patterns = Vec::new();
            if glob.starts_with("./") || glob.starts_with("../") {
                for base in [&dir, &dir_real] {
                    let pattern = anchored_pattern(base, glob);
                    if !patterns.contains(&pattern) {
                        patterns.push(pattern);
                    }
                }
            } else if glob.starts_with('/') || glob.starts_with("**/") {
                patterns.push(glob.clone());
            } else {
                patterns.push(format!("**/{glob}"));
            }
            for pattern in patterns {
                match GlobBuilder::new(&pattern).literal_separator(true).build() {
                    Ok(compiled) => {
                        builder.add(compiled);
                    }
                    Err(error) => self.warn(
                        Warning::new(
                            "chart_bad_glob",
                            format!("glob `{glob}` in the front matter is ignored: {error}"),
                        )
                        .at(chart),
                    ),
                }
            }
        }
        builder.build().unwrap_or_else(|_| GlobSet::empty())
    }
}

/// `glob` anchored at the directory `base`: leading `./` and `../` steps are taken on `base`, and
/// the directory is written into the pattern literally, so a `[`, `{` or `*` in a directory's
/// name is part of the name and not of the pattern.
fn anchored_pattern(base: &Path, glob: &str) -> String {
    let mut dir = base.to_path_buf();
    let mut rest: Vec<&str> = Vec::new();
    for part in glob.split('/') {
        match part {
            "" | "." => {}
            ".." if rest.is_empty() => {
                dir.pop();
            }
            ".." => {
                rest.pop();
            }
            other => rest.push(other),
        }
    }
    let mut pattern = globset::escape(&dir.to_string_lossy());
    for part in rest {
        if !pattern.ends_with('/') {
            pattern.push('/');
        }
        pattern.push_str(part);
    }
    pattern
}

/// Compile `ignore` or `deny` patterns. A pattern with no leading `/` or `**/` matches at any
/// depth; `~/` is the home directory.
fn pattern_set(
    patterns: &[String],
    home: &Path,
    what: &str,
    case_insensitive: bool,
    warnings: &mut Vec<Warning>,
) -> GlobSet {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let pattern = pattern.trim();
        if pattern.is_empty() || pattern == "*" {
            continue;
        }
        let full = if let Some(rest) = pattern.strip_prefix("~/") {
            anchored_pattern(home, rest)
        } else if pattern.starts_with('/') || pattern.starts_with("**/") {
            pattern.to_string()
        } else {
            format!("**/{pattern}")
        };
        match GlobBuilder::new(&full)
            .literal_separator(true)
            .case_insensitive(case_insensitive)
            .build()
        {
            Ok(glob) => {
                builder.add(glob);
            }
            Err(error) => warnings.push(Warning::new(
                "chart_bad_glob",
                format!("{what} pattern `{pattern}` is not a valid glob: {error}"),
            )),
        }
    }
    builder.build().unwrap_or_else(|_| GlobSet::empty())
}

/// The `globs` of a chart, whether it always applies, and its text without the front matter.
fn front_matter(text: &str) -> (Vec<String>, bool, &str) {
    let Some(split) = frontmatter::split(text) else {
        return (Vec::new(), false, text);
    };
    let Ok(parsed) = frontmatter::parse(split.yaml) else {
        return (Vec::new(), false, text);
    };
    // A block that only the line reader could make sense of counts as front matter only when it
    // holds a key rule files use; otherwise it is prose between two rules and stays in the text.
    let recognised = ["globs", "alwaysApply", "description"]
        .iter()
        .any(|key| parsed.map.contains_key(*key));
    if parsed.lenient.is_some() && !recognised {
        return (Vec::new(), false, text);
    }
    let globs = parsed
        .map
        .get("globs")
        .map(frontmatter::string_list)
        .unwrap_or_default();
    let always = parsed
        .map
        .get("alwaysApply")
        .and_then(frontmatter::text_of)
        .is_some_and(|value| value == "true");
    (globs, always, split.body)
}

/// Shorten `text` to at most `max` bytes without splitting a character, ending at a line break
/// when one is close.
fn cut(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut at = max;
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    text.truncate(at);
    if let Some(newline) = text.rfind('\n')
        && text.len() - newline <= 1024
    {
        text.truncate(newline);
    }
}

fn describe(chart: &Chart) -> String {
    let dir = chart
        .path
        .parent()
        .map(|dir| dir.display().to_string())
        .unwrap_or_default();
    match chart.scope {
        ChartScope::User => "the user's own guidance, for every project".to_string(),
        ChartScope::Ancestor => format!("guidance for work under {dir}"),
        ChartScope::Subdirectory => format!("guidance for files under {dir}"),
        ChartScope::Mention => {
            let mut out = match &chart.mentioned_by {
                Some(from) => format!("mentioned by {}", from.display()),
                None => "mentioned by another guidance file".to_string(),
            };
            if !chart.globs.is_empty() {
                out.push_str(&format!(
                    "; applies to files matching {}",
                    chart.globs.join(", ")
                ));
            }
            out
        }
    }
}

/// Render charts as one block of text. Each file is introduced by a line
/// `Contents of <path> (<why it is here>):`, followed by a blank line and its text; files are
/// separated by a blank line. Returns an empty string for no charts.
pub fn render(charts: &[Chart]) -> String {
    let mut out = String::new();
    for chart in charts {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&format!(
            "Contents of {} ({}):\n\n",
            chart.path.display(),
            describe(chart)
        ));
        out.push_str(&chart.text);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(text: &str) -> Vec<String> {
        mentions(text).into_iter().map(|m| m.token).collect()
    }

    #[test]
    fn mentions_are_words_starting_with_at() {
        assert_eq!(
            tokens("See @doc/style.md and @specs/**/*.md."),
            ["doc/style.md", "specs/**/*.md"]
        );
        assert_eq!(tokens("@a.md"), ["a.md"]);
        assert_eq!(
            tokens("(@a.md) [@b.md] \"@c.md\""),
            ["a.md", "b.md", "c.md"]
        );
        assert_eq!(
            tokens("first @a.md, then @b.md; @c.md: ok?"),
            ["a.md", "b.md", "c.md"]
        );
        assert_eq!(tokens("@~/notes/me.md"), ["~/notes/me.md"]);
        assert_eq!(tokens("@docs/{a,b}.md, more"), ["docs/{a,b}.md"]);
        assert_eq!(tokens("@docs/[ab].md"), ["docs/[ab].md"]);
        assert_eq!(tokens("@docs/été.md"), ["docs/été.md"]);
    }

    #[test]
    fn addresses_and_escapes_are_not_mentions() {
        assert!(tokens("mail ada@example.com or a/@b").is_empty());
        assert!(tokens("\\@escaped and foo@@bar").is_empty());
        assert!(tokens("a lone @ sign, and @.").is_empty());
    }

    #[test]
    fn code_is_skipped() {
        let text = "\
Use @real.md here.

```sh
cat @fenced.md
```

Inline `@span.md` and ``double `@tick.md` span``.

~~~
@tilde.md
~~~~

    @indented.md is still read (indented code is not recognised)

Unclosed ` backtick then @after.md
";
        assert_eq!(tokens(text), ["real.md", "indented.md", "after.md"]);
    }

    #[test]
    fn an_unclosed_fence_hides_the_rest() {
        assert_eq!(tokens("@a.md\n```\n@b.md\n"), ["a.md"]);
    }

    #[test]
    fn a_code_span_does_not_cross_a_blank_line() {
        assert_eq!(tokens("open ` here\n\n@a.md and ` close"), ["a.md"]);
        assert!(tokens("open ` here\n@a.md and ` close").is_empty());
    }

    #[test]
    fn mention_lines_are_counted() {
        let found = mentions("one\ntwo @a.md\n\nfour @b.md");
        assert_eq!(found[0].line, 2);
        assert_eq!(found[1].line, 4);
    }

    #[test]
    fn trailing_punctuation_is_dropped() {
        assert_eq!(trim_token("a.md."), "a.md");
        assert_eq!(trim_token("a.md)."), "a.md");
        assert_eq!(trim_token("a.md]"), "a.md");
        assert_eq!(trim_token("x[ab].md"), "x[ab].md");
        assert_eq!(trim_token("x{a,b}"), "x{a,b}");
        assert_eq!(trim_token("x}"), "x");
        assert_eq!(trim_token("..."), "");
        // Only closers that close nothing are dropped, and only from the end.
        assert_eq!(trim_token("a[b]]]."), "a[b]");
        assert_eq!(trim_token("a{b,c}}),"), "a{b,c}");
        assert_eq!(trim_token("]a]"), "]a");
        assert_eq!(trim_token("é]"), "é");
        assert_eq!(trim_token(""), "");
    }

    #[test]
    fn a_long_run_of_closers_is_trimmed_in_one_pass() {
        let token = format!("docs/x.md{}", "]".repeat(2_000_000));
        let started = std::time::Instant::now();
        assert_eq!(trim_token(&token), "docs/x.md");
        assert_eq!(
            tokens(&format!("see @{token} and @b.md")),
            ["docs/x.md", "b.md"]
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn anchored_patterns_keep_the_directory_literal() {
        let base = Path::new("/w/app [v2]/{docs}");
        assert_eq!(
            anchored_pattern(base, "./fixtures/**"),
            "/w/app [[]v2[]]/[{]docs[}]/fixtures/**"
        );
        assert_eq!(
            anchored_pattern(base, "../gen/*.rs"),
            "/w/app [[]v2[]]/gen/*.rs"
        );
        assert_eq!(anchored_pattern(base, "../../../../x"), "/x");
        assert_eq!(
            anchored_pattern(base, "./a/../b/./c"),
            "/w/app [[]v2[]]/[{]docs[}]/b/c"
        );
        assert_eq!(
            anchored_pattern(Path::new("/h"), "notes/*.md"),
            "/h/notes/*.md"
        );
    }

    /// Scrambled Markdown: nothing may panic, every token is a non-empty piece of the text, and
    /// nothing inside a fenced block is ever taken for a mention.
    #[test]
    fn scrambled_text_never_panics_the_mention_reader() {
        let alphabet = [
            "@",
            "`",
            "``",
            "```",
            "~~~",
            "\n",
            "\n\n",
            " ",
            "a.md",
            "docs/",
            "*",
            "?",
            "[",
            "]",
            "{",
            "}",
            ",",
            ".",
            ")",
            "(",
            "é",
            "😀",
            "~/",
            "../",
            "\\",
            "@x/y.md",
            "\r\n",
            "\t",
            "---\n",
            "globs: [a]\n",
            ":",
        ];
        let mut state: u64 = 0xFEED;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        for _ in 0..4000 {
            let mut text = String::new();
            for _ in 0..next() % 30 {
                text.push_str(alphabet[next() % alphabet.len()]);
            }
            let masked = mask_code(&text);
            assert_eq!(masked.len(), text.len(), "{text:?}");
            let lines = text.matches('\n').count() + 1;
            for mention in mentions(&text) {
                assert!(!mention.token.is_empty(), "{text:?}");
                assert!(text.contains(&format!("@{}", mention.token)), "{text:?}");
                assert!(mention.line >= 1 && mention.line <= lines, "{text:?}");
            }
            let (_, _, body) = front_matter(&text);
            assert!(text.ends_with(body), "{text:?}");
            let mut shortened = text.clone();
            cut(&mut shortened, next() % 40);
            assert!(text.starts_with(&shortened), "{text:?}");

            // The same text inside a fence holds no mentions at all.
            let fenced = format!("````````\n{text}\n````````\n@after.md");
            if !text.contains("````````") {
                assert_eq!(tokens(&fenced), ["after.md"], "{fenced:?}");
            }
        }
    }

    #[test]
    fn path_likeness() {
        assert!(looks_like_path("docs/x"));
        assert!(looks_like_path("x.md"));
        assert!(!looks_like_path("alice"));
        assert!(!looks_like_path(".hidden"));
    }

    #[test]
    fn front_matter_forms() {
        let (globs, always, body) =
            front_matter("---\nglobs:\n  - '**/*.ts'\n  - b/**\n---\nBody\n");
        assert_eq!(globs, ["**/*.ts", "b/**"]);
        assert!(!always);
        assert_eq!(body, "Body\n");

        let (globs, _, _) = front_matter("---\nglobs: [\"src/**\", \"*.tsx\"]\n---\nx");
        assert_eq!(globs, ["src/**", "*.tsx"]);

        // Unquoted stars are not YAML; rule files written for other tools do it anyway.
        let (globs, always, body) =
            front_matter("---\ndescription: x\nglobs: *.ts,*.tsx\nalwaysApply: true\n---\nB");
        assert_eq!(globs, ["*.ts", "*.tsx"]);
        assert!(always);
        assert_eq!(body, "B");

        // A rule line pair around prose is not front matter.
        let text = "---\nJust a note: with a colon\nand more prose, no keys {\n---\nrest";
        let (globs, _, body) = front_matter(text);
        assert!(globs.is_empty());
        assert_eq!(body, text);

        let (globs, _, body) = front_matter("no front matter");
        assert!(globs.is_empty());
        assert_eq!(body, "no front matter");
    }

    #[test]
    fn cut_respects_characters_and_lines() {
        let mut text = "aé".to_string();
        cut(&mut text, 2);
        assert_eq!(text, "a");
        let mut text = "one\ntwo\nthree".to_string();
        cut(&mut text, 10);
        assert_eq!(text, "one\ntwo");
    }

    #[test]
    fn render_names_each_file() {
        let charts = vec![
            Chart {
                path: PathBuf::from("/h/.config/recode/AGENTS.md"),
                scope: ChartScope::User,
                mentioned_by: None,
                text: "Be brief.".into(),
                globs: vec![],
                bytes: 9,
                truncated: false,
            },
            Chart {
                path: PathBuf::from("/w/docs/ts.md"),
                scope: ChartScope::Mention,
                mentioned_by: Some(PathBuf::from("/w/AGENTS.md")),
                text: "No any.".into(),
                globs: vec!["**/*.ts".into()],
                bytes: 7,
                truncated: false,
            },
        ];
        assert_eq!(
            render(&charts),
            "Contents of /h/.config/recode/AGENTS.md (the user's own guidance, for every project):\n\nBe brief.\n\n\
             Contents of /w/docs/ts.md (mentioned by /w/AGENTS.md; applies to files matching **/*.ts):\n\nNo any."
        );
        assert_eq!(render(&[]), "");
    }

    #[test]
    fn design_md_auto_loads_alongside_agents_md() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let work = home.join("proj");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("AGENTS.md"), "# Agent rules").unwrap();
        std::fs::write(work.join("DESIGN.md"), "# Design rules").unwrap();
        let dirs = Dirs {
            home,
            config: tmp.path().join("cfg"),
            data: tmp.path().join("data"),
            cache: tmp.path().join("cache"),
        };
        let found = discover(&dirs, &work);
        assert!(
            found.ends_with(&[work.join("AGENTS.md"), work.join("DESIGN.md")]),
            "{found:?}"
        );
    }
}
