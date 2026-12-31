//! What the Changes panel shows: the files that differ from the last commit, each with its diff.
//!
//! Each file has a name for exactly what is shown of it, `shown`. Whoever asks to take a part of it back,
//! or to stage it, says that name again, so nothing is done to a file that somebody has changed since.
//!
//! # Limits
//!
//! - 500 files are listed, with the number of all others. The first 40 come with the first 1,000 lines of their change, and
//!   each of them with up to 20,000 lines when it is asked for by name.
//! - A new file over 8 MiB has no such name, and neither has one that cannot be read: no copy of it could
//!   be kept.
//! - Git shows a file as it would store it. Where it converts line ends, two files that only differ in
//!   those have the same name.

use super::git::is_git_repo;
use super::git::{look, look_raw};
use super::{new_files, safe_rel_path};
use recode_tape::redact::redact_string;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{ErrorKind, Read};
use std::path::Path;

pub(super) const MAX_FILES: usize = 500;
/// So many files of the list come with text, each with so many lines of it.
const FILES_WITH_TEXT: usize = 40;
const FIRST_LINES: usize = 1_000;
/// Of a file whose whole text is wanted.
pub(super) const MOST_LINES: usize = 20_000;
/// So many files outside the project are named; the others are counted.
const MAX_OUTSIDE_NAMES: usize = 3;
/// Stands for a line of a key.
const HIDDEN: &str = "[hidden]";

/// Of which files the text of the change is wanted.
#[derive(Clone, Debug)]
pub(super) enum Wanted {
    /// What the page lists: [`MAX_FILES`], the first of them with the beginning of their text.
    List,
    All,
    /// This file and no other, also when it is not on the list.
    Only(String),
}

impl Wanted {
    pub(super) fn leaves_out(&self, path: &str) -> bool {
        matches!(self, Self::Only(name) if name != path)
    }

    /// How many lines are wanted of the file that is number `at` on the list.
    pub(super) fn lines_of(&self, at: usize) -> usize {
        match self {
            Self::List if at >= FILES_WITH_TEXT => 0,
            Self::List => FIRST_LINES,
            Self::All | Self::Only(_) => MOST_LINES,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct DiffHunkView {
    pub index: usize,
    pub header: String,
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<String>,
    /// The places of the lines that have something hidden. The page sees that in the lines.
    #[serde(skip)]
    pub hidden: Vec<usize>,
}

impl DiffHunkView {
    /// Without credentials. Every line keeps its place, by which the page names it.
    fn without_keys(self) -> Self {
        let marks = |line: &str| line.chars().next().map_or(0, char::len_utf8);
        let text: Vec<&str> = self.lines.iter().map(|line| &line[marks(line)..]).collect();
        let hidden = redact_string(&text.join("\n")).0;
        let hidden: Vec<&str> = hidden.split('\n').collect();
        let is_line_by_line = hidden.len() == text.len();
        let lines = self.lines.iter().enumerate().map(|(at, line)| {
            let (mark, text) = line.split_at(marks(line));
            // A key of several lines became one, so where the rest is now cannot be told.
            let shown = match is_line_by_line {
                true => hidden[at],
                false if hidden.contains(&text) => text,
                false => HIDDEN,
            };
            format!("{mark}{shown}")
        });
        let lines: Vec<String> = lines.collect();
        Self {
            hidden: (0..lines.len())
                .filter(|at| lines[*at] != self.lines[*at])
                .collect(),
            lines,
            header: redact_string(&self.header).0,
            ..self
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ChangedFileView {
    pub path: String,
    pub status: String,
    pub untracked: bool,
    /// `None` when nobody knows how many.
    pub added: Option<usize>,
    pub removed: Option<usize>,
    /// What Git says of a change without lines, such as that of a picture, or why there are none to show.
    pub diff: String,
    /// There are more lines than the hunks here have.
    pub truncated: bool,
    pub hunks: Vec<DiffHunkView>,
    /// Names what is shown here. `None` when that is not all of it, for the reason `not_whole`.
    pub shown: Option<String>,
    #[serde(skip)]
    pub not_whole: &'static str,
    /// The diff as Git gave it. Empty for a new file.
    #[serde(skip)]
    pub raw: Vec<u8>,
    #[serde(skip)]
    pub since: Since,
    /// The two letters of Git: what is staged, and what is not.
    #[serde(skip)]
    pub code: String,
}

impl ChangedFileView {
    /// Leaves no more lines than the list has of a file.
    pub(crate) fn shorten(&mut self) {
        self.cut_after(FIRST_LINES);
    }

    fn cut_after(&mut self, mut lines: usize) {
        for hunk in &mut self.hunks {
            self.truncated |= hunk.lines.len() > lines;
            hunk.lines.truncate(lines);
            lines -= hunk.lines.len();
        }
        self.hunks.retain(|hunk| !hunk.lines.is_empty());
    }
}

/// What the file is compared with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Since {
    LastCommit,
    /// The project has no commit yet, or the file is as in the last one and something else is staged.
    Staged,
    Nothing,
}

/// The hunks that begin within the first `most` lines of `diff`, and whether there are others. The lines are as
/// [`super::part`] counts them.
fn parse_diff_hunks(diff: &str, most: usize) -> (Vec<DiffHunkView>, bool) {
    let mut hunks: Vec<DiffHunkView> = Vec::new();
    let (mut is_inside, mut before) = (false, 0);
    for line in diff.lines() {
        if line.starts_with("@@") {
            before += hunks.last().map_or(0, |hunk| hunk.lines.len());
            if before >= most {
                return (hunks, true);
            }
            is_inside = true;
            hunks.push(DiffHunkView {
                index: hunks.len(),
                header: line.to_owned(),
                added: 0,
                removed: 0,
                lines: Vec::new(),
                hidden: Vec::new(),
            });
            continue;
        }
        // A file that became a link has two diffs, and the second begins with lines of its own.
        is_inside &= !line.starts_with("diff ");
        if let Some(hunk) = hunks.last_mut().filter(|_| is_inside) {
            hunk.added += usize::from(line.starts_with('+'));
            hunk.removed += usize::from(line.starts_with('-'));
            hunk.lines.push(line.to_owned());
        }
    }
    (hunks, false)
}

/// How many lines `diff` adds and removes. A line of a file can look like one that stands above the hunks.
pub(super) fn counts_of(diff: &str) -> (usize, usize) {
    let (mut added, mut removed, mut is_inside) = (0, 0, false);
    for line in diff.lines() {
        match line.as_bytes().first() {
            Some(b'@') => is_inside = true,
            Some(b'd') => is_inside = false,
            Some(b'+') if is_inside => added += 1,
            Some(b'-') if is_inside => removed += 1,
            _ => {}
        }
    }
    (added, removed)
}

fn parse_branch_from_porcelain_header(line: &str) -> String {
    let raw = line.strip_prefix("## ").unwrap_or(line).trim();
    if raw.is_empty() || raw.starts_with("HEAD (") {
        return "HEAD".to_string();
    }
    let rest = raw
        .strip_prefix("No commits yet on ")
        .or_else(|| raw.strip_prefix("Initial commit on "))
        .unwrap_or(raw);
    let branch = rest
        .split("...")
        .next()
        .unwrap_or(rest)
        .split(" [")
        .next()
        .unwrap_or(rest)
        .trim();
    if branch.is_empty() {
        "HEAD".to_string()
    } else {
        branch.to_string()
    }
}

fn unquote_git_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        let inner = &trimmed[1..trimmed.len() - 1];
        inner
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
            .replace("\\t", "\t")
            .replace("\\n", "\n")
    } else {
        trimmed.to_string()
    }
}

fn extract_diff_chunk_path(chunk: &str) -> Option<String> {
    let mut header_line: Option<&str> = None;
    let mut plus_path: Option<String> = None;
    let mut minus_path: Option<String> = None;
    let mut rename_to: Option<String> = None;

    for line in chunk.lines() {
        if header_line.is_none() && line.starts_with("diff --git ") {
            header_line = Some(line);
        } else if let Some(p) = line.strip_prefix("+++ b/") {
            plus_path = Some(unquote_git_path(p));
            break;
        } else if let Some(p) = line.strip_prefix("rename to ") {
            rename_to = Some(unquote_git_path(p));
        } else if let Some(p) = line.strip_prefix("--- a/") {
            minus_path = Some(unquote_git_path(p));
        } else if line.starts_with("@@") {
            break;
        }
    }

    if let Some(p) = plus_path.or(rename_to).or(minus_path) {
        return Some(p);
    }

    if let Some(hdr) = header_line {
        let rest = hdr.strip_prefix("diff --git ")?;
        if let Some(body) = rest.strip_prefix("a/") {
            let mid = body.len().checked_sub(3).map(|n| n / 2);
            if let Some(m) = mid
                && body.is_char_boundary(m)
                && body[m..].starts_with(" b/")
                && body[..m] == body[m + 3..]
            {
                return Some(body[..m].to_string());
            }
            if let Some((_, rhs)) = rest.rsplit_once(" b/") {
                return Some(unquote_git_path(rhs));
            }
        }
    }
    None
}

/// The part of `diff_output` that is about each file, by its name.
fn split_batched_git_diff(diff_output: &[u8]) -> HashMap<String, Vec<u8>> {
    let mut map: HashMap<String, Vec<u8>> = HashMap::new();
    let mut add = |chunk: Vec<u8>| {
        // A file that became a link has two.
        let path = extract_diff_chunk_path(&String::from_utf8_lossy(&chunk));
        map.entry(path.unwrap_or_default())
            .or_default()
            .extend(chunk);
    };
    let mut cur = Vec::new();
    for line in diff_output.split_inclusive(|byte| *byte == b'\n') {
        if line.starts_with(b"diff --git ") && !cur.is_empty() {
            add(std::mem::take(&mut cur));
        }
        cur.extend_from_slice(line);
    }
    if !cur.is_empty() {
        add(cur);
    }
    map
}

struct ParsedStatusEntry {
    path_arg: String,
    code: String,
    untracked: bool,
}

/// What is shown of a file, with the name of that or the reason why it has none.
pub(super) struct Seen {
    pub diff: String,
    /// How many lines were added and removed, when that is known.
    pub counts: Option<(usize, usize)>,
    /// `diff` does not have all of them.
    pub is_cut: bool,
    pub shown: Result<String, &'static str>,
    pub raw: Vec<u8>,
    pub since: Since,
}

/// What there is to say of a changed file.
pub(super) struct Text {
    pub path: String,
    pub code: String,
    pub untracked: bool,
    pub seen: Seen,
}

/// The file as the page shows it: without credentials, and with the first `lines` of its change.
pub(super) fn view_of(file: Text, lines: usize) -> ChangedFileView {
    let Text {
        path,
        code,
        untracked,
        seen,
    } = file;
    let (hunks, has_others) = parse_diff_hunks(&seen.diff, lines);
    let said = match hunks.is_empty() && !has_others {
        true => redact_string(&seen.diff).0,
        false => String::new(),
    };
    // A key can be longer than what is shown of it, so it is hidden before the lines are cut.
    let hunks = hunks.into_iter().map(DiffHunkView::without_keys);
    let mut file = ChangedFileView {
        path,
        status: code.trim().to_owned(),
        untracked,
        added: seen.counts.map(|(added, _)| added),
        removed: seen.counts.map(|(_, removed)| removed),
        diff: said,
        truncated: seen.is_cut || has_others,
        hunks: hunks.collect(),
        not_whole: seen.shown.as_ref().err().copied().unwrap_or_default(),
        shown: seen.shown.ok(),
        raw: seen.raw,
        since: seen.since,
        code,
    };
    file.cut_after(lines);
    file
}

/// The files of a `diff` that is not of the files as they are. Nothing of it can be taken back.
pub(super) fn files_in(diff: &[u8], wanted: &Wanted) -> Vec<ChangedFileView> {
    let mut files: Vec<_> = split_batched_git_diff(diff).into_iter().collect();
    files.sort_unstable();
    let files = files.into_iter().enumerate();
    let view = |(at, (path, raw)): (usize, (String, Vec<u8>))| {
        let diff = String::from_utf8_lossy(&raw).into_owned();
        let says = |what| diff.lines().any(|line| line.starts_with(what));
        let code = match (says("new file mode"), says("deleted file mode")) {
            (true, false) => "A",
            (false, true) => "D",
            _ if says("rename to") => "R",
            _ => "M",
        };
        let seen = Seen {
            counts: Some(counts_of(&diff)),
            diff,
            is_cut: false,
            shown: Err("is not compared with how it is now"),
            raw,
            since: Since::Nothing,
        };
        let file = Text {
            path,
            code: code.to_owned(),
            untracked: false,
            seen,
        };
        view_of(file, wanted.lines_of(at))
    };
    files.map(view).collect()
}

/// The name of what is shown of a file. `all` is the whole file, or all that Git says changed in it.
pub(super) fn name_of(code: &str, mut all: impl Read) -> std::io::Result<String> {
    let mut name = Sha256::new();
    name.update(code);
    name.update([0]);
    let mut piece = vec![0; 64 * 1024];
    loop {
        match all.read(&mut piece) {
            Ok(0) => return Ok(hex::encode(name.finalize())),
            Ok(read) => name.update(&piece[..read]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn see_tracked(code: &str, found: Option<(Vec<u8>, Since)>) -> Seen {
    let is_found = found.is_some();
    let (raw, since) = found.unwrap_or((Vec::new(), Since::Nothing));
    // What is staged is not all when there are edits after it.
    let is_all = is_found && (since != Since::Nothing || code.ends_with(' '));
    let name = name_of(code, &raw[..]).ok().filter(|_| is_all);
    let diff = String::from_utf8_lossy(&raw).into_owned();
    Seen {
        counts: is_found.then(|| counts_of(&diff)),
        diff,
        is_cut: false,
        shown: name.ok_or("cannot be compared with what Git has"),
        raw,
        since,
    }
}

/// `git diff` with `args` of `paths`, or `None` when it failed. No setting of the person changes its form. Names begin at
/// `project`, which can be a folder of the repository.
pub(super) async fn diff_of(
    project: &Path,
    args: &[&str],
    paths: &[&str],
) -> Result<Option<Vec<u8>>, String> {
    let ask = [
        "-c",
        "core.quotePath=false",
        "diff",
        "--relative",
        // The whole name of a file's content, so that any other content has another one.
        "--full-index",
        "--no-color",
        "--unified=3",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ];
    let (worked, out) = look_raw(project, &[&ask, args, &["--"], paths].concat()).await?;
    Ok(worked.then_some(out))
}

/// What Git shows of these files, and what it compared them with. One that it cannot show is not in here.
async fn tracked_diffs(
    project: &Path,
    paths: &[&str],
) -> Result<HashMap<String, (Vec<u8>, Since)>, String> {
    let mut found = HashMap::new();
    if paths.is_empty() {
        return Ok(found);
    }
    let without = |found: &HashMap<String, (Vec<u8>, Since)>| -> Vec<&str> {
        let is_shown = |path: &&str| found.get(*path).is_some_and(|(raw, _)| !raw.is_empty());
        paths
            .iter()
            .copied()
            .filter(|path| !is_shown(path))
            .collect()
    };
    let add = |found: &mut HashMap<_, _>, out: &[u8], since| {
        let of_these = split_batched_git_diff(out);
        let (known, others): (Vec<_>, Vec<_>) = of_these
            .into_iter()
            .partition(|(path, _)| paths.contains(&path.as_str()));
        found.extend(known.into_iter().map(|(path, raw)| (path, (raw, since))));
        others.is_empty()
    };

    let all = diff_of(project, &["HEAD"], paths).await?;
    let is_whole = match &all {
        Some(out) => add(&mut found, out, Since::LastCommit),
        None => false,
    };
    let head = ["rev-parse", "--verify", "--quiet", "HEAD"];
    let has_commit = all.is_some() || look(project, &head).await?.0;
    // One file that Git cannot read stops it, and it writes some names in another way.
    for path in without(&found) {
        let own = match (has_commit, is_whole) {
            (false, _) => None,
            (true, true) => Some(Vec::new()),
            (true, false) => diff_of(project, &["HEAD"], &[path]).await?,
        };
        found.extend(own.map(|raw| (path.to_owned(), (raw, Since::LastCommit))));
    }
    let others: &[(&[&str], Since)] = match has_commit {
        true => &[(&[], Since::Staged)],
        false => &[(&[], Since::Staged), (&["--cached"], Since::Nothing)],
    };
    for (args, since) in others {
        let missing = without(&found).into_iter();
        let missing: Vec<&str> = missing
            .filter(|path| !has_commit || found.contains_key(*path))
            .collect();
        if missing.is_empty() {
            break;
        }
        if let Some(out) = diff_of(project, args, &missing).await? {
            add(&mut found, &out, *since);
        }
    }
    Ok(found)
}

/// What has changed in a project since the last commit.
pub(super) struct Changes {
    pub(super) branch: String,
    pub(super) files: Vec<ChangedFileView>,
    /// So many more were changed than `files` has.
    pub(super) more: usize,
    pub(super) outside: Outside,
}

/// The changed files of the repository that are not in the project, when that is a folder of it. A commit takes them
/// along.
#[derive(Default, Serialize)]
pub(super) struct Outside {
    count: usize,
    /// The first ones, from the top of the repository.
    names: Vec<String>,
}

impl Outside {
    fn add(&mut self, name: &str) {
        self.count += 1;
        if self.names.len() < MAX_OUTSIDE_NAMES {
            self.names.push(redact_string(name).0);
        }
    }
}

pub(super) async fn collect_changes_fast(
    project: &Path,
    wanted: &Wanted,
) -> Result<Option<Changes>, String> {
    let (ok, porcelain, err) = look(
        project,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "--branch",
            "-uall",
        ],
    )
    .await?;
    if !ok {
        if !is_git_repo(project).await {
            return Ok(None);
        }
        return Err(format!("Could not inspect git status: {}", err.trim()));
    }

    // `status` names files from the top of the repository, whatever folder it is asked in.
    let (found, above, said) = look(project, &["rev-parse", "--show-prefix"]).await?;
    if !found {
        return Err(format!(
            "Git cannot tell where the project is: {}",
            said.trim()
        ));
    }
    let above = above.trim_end_matches(['\r', '\n']);
    let mut outside = Outside::default();

    let mut branch = "HEAD".to_string();
    let mut parsed_entries = Vec::new();
    let mut more = 0;
    for line in porcelain.lines() {
        if line.starts_with("## ") {
            branch = parse_branch_from_porcelain_header(line);
            continue;
        }
        if line.len() < 4 {
            continue;
        }
        let code = &line[..2];
        let raw_path = line[3..].trim();
        // Handle rename lines ("old -> new") by choosing destination path.
        let path_str = raw_path
            .rsplit_once(" -> ")
            .map(|(_, new)| new)
            .unwrap_or(raw_path)
            .trim_matches('"');
        let Some(path_str) = path_str.strip_prefix(above) else {
            outside.add(path_str);
            continue;
        };
        let Some(rel_path) = safe_rel_path(path_str) else {
            continue;
        };
        let path_arg = rel_path.to_string_lossy().into_owned();
        if wanted.leaves_out(&path_arg) {
            continue;
        }
        if parsed_entries.len() >= MAX_FILES {
            more += 1;
            continue;
        }
        let untracked = code == "??";
        parsed_entries.push(ParsedStatusEntry {
            path_arg,
            code: code.to_string(),
            untracked,
        });
    }

    let tracked_paths: Vec<&str> = parsed_entries
        .iter()
        .filter(|e| !e.untracked)
        .map(|e| e.path_arg.as_str())
        .collect();

    let mut diffs = tracked_diffs(project, &tracked_paths).await?;
    let new = parsed_entries.iter().filter(|e| e.untracked);
    let new = new.map(|e| e.path_arg.clone()).collect();
    let mut untracked = new_files::see(project, new).await.into_iter();

    let mut files = Vec::with_capacity(parsed_entries.len());
    for entry in parsed_entries {
        let new = if entry.untracked {
            untracked.next()
        } else {
            None
        };
        let seen = new.unwrap_or_else(|| see_tracked(&entry.code, diffs.remove(&entry.path_arg)));
        let lines = wanted.lines_of(files.len());
        let file = Text {
            path: entry.path_arg,
            code: entry.code,
            untracked: entry.untracked,
            seen,
        };
        files.push(view_of(file, lines));
    }

    Ok(Some(Changes {
        branch,
        files,
        more,
        outside,
    }))
}

pub(super) async fn collect_changed_files(
    project: &Path,
    wanted: &Wanted,
) -> Result<Vec<ChangedFileView>, String> {
    let found = collect_changes_fast(project, wanted).await?;
    Ok(found.map(|found| found.files).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_git_sync(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn a_key_in_a_hunk_is_hidden_and_every_line_keeps_its_place() {
        let key = format!("ghp_{}", "a1B2".repeat(9));
        let diff = format!(
            "--- a/app.js\n+++ b/app.js\n@@ -1,2 +1,2 @@ use(\"{key}\")\n const a = 1;\n-old(\"{key}\");\n+new();\n"
        );
        let hunk = parse_diff_hunks(&diff, 9).0.remove(0).without_keys();
        assert!(!hunk.header.contains(&key), "{}", hunk.header);
        assert_eq!(hunk.lines.len(), 3);
        assert_eq!(
            [&hunk.lines[0], &hunk.lines[2]],
            [" const a = 1;", "+new();"]
        );
        assert!(hunk.lines[1].starts_with("-old("), "{:?}", hunk.lines);
        assert!(!hunk.lines[1].contains(&key), "{:?}", hunk.lines);

        let [begin, end] = ["BEGIN", "END"].map(|word| format!("-----{word} PRIVATE KEY-----"));
        let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASC".repeat(2);
        let diff = format!("@@ -0,0 +1,5 @@\n+first\n+{begin}\n+{body}\n+{end}\n+last\n");
        let hunk = parse_diff_hunks(&diff, 9).0.remove(0).without_keys();
        assert_eq!(hunk.lines.len(), 5, "{:?}", hunk.lines);
        assert_eq!([&hunk.lines[0], &hunk.lines[4]], ["+first", "+last"]);
        assert!(!hunk.lines.concat().contains(&body), "{:?}", hunk.lines);
    }

    #[tokio::test]
    async fn collect_changes_fast_handles_batched_modified_staged_deleted_and_untracked_files() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();

        // Non-git dir returns Ok(None) cleanly
        assert!(
            collect_changes_fast(repo, &Wanted::List)
                .await
                .unwrap()
                .is_none()
        );

        run_git_sync(repo, &["init", "-b", "main"]);
        std::fs::create_dir_all(repo.join("src")).unwrap();
        for i in 1..=6 {
            std::fs::write(repo.join(format!("src/mod_{i}.py")), format!("v = {i}\n")).unwrap();
        }
        std::fs::write(repo.join("keep_deleted.txt"), "bye\n").unwrap();
        run_git_sync(repo, &["add", "."]);
        run_git_sync(repo, &["commit", "-m", "init"]);

        // 5 modified files (including staged + unstaged), 1 deleted, 1 untracked, 1 newly staged
        for i in 1..=5 {
            std::fs::write(
                repo.join(format!("src/mod_{i}.py")),
                format!("v = {i}\nnext_v = {}\n", i + 1),
            )
            .unwrap();
        }
        run_git_sync(repo, &["add", "src/mod_1.py"]);
        std::fs::remove_file(repo.join("keep_deleted.txt")).unwrap();
        std::fs::write(repo.join("untracked_note.md"), "# note\nline2\n").unwrap();
        std::fs::write(repo.join("staged_new.py"), "x = 42\n").unwrap();
        run_git_sync(repo, &["add", "staged_new.py"]);

        let found = collect_changes_fast(repo, &Wanted::List)
            .await
            .unwrap()
            .unwrap();
        let files = found.files;
        assert_eq!(found.branch, "main");
        assert_eq!(found.more, 0);
        assert_eq!(found.outside.count, 0);
        assert_eq!(files.len(), 8);

        let by_path: HashMap<&str, &ChangedFileView> =
            files.iter().map(|f| (f.path.as_str(), f)).collect();
        for i in 1..=5 {
            let p = format!("src/mod_{i}.py");
            let v = by_path[p.as_str()];
            assert!(!v.untracked);
            assert_eq!(v.added, Some(1));
            assert!(!v.hunks.is_empty());
        }
        assert_eq!(by_path["keep_deleted.txt"].removed, Some(1));
        assert_eq!(by_path["staged_new.py"].added, Some(1));
        let untracked = by_path["untracked_note.md"];
        assert!(untracked.untracked);
        assert_eq!(untracked.added, Some(2));
    }
}
