//! What the Changes panel shows: the files that differ from the last commit, each with its diff.
//!
//! Each file has a name for exactly what is shown of it, `shown`. Whoever asks to take a part of it back,
//! or to stage it, says that name again, so nothing is done to a file that somebody has changed since.
//!
//! # Limits
//!
//! - A new file over 8 MiB has no such name, and neither has one that cannot be read: no copy of it could
//!   be kept.
//! - Git shows a file as it would store it. Where it converts line ends, two files that only differ in
//!   those have the same name.

use super::git::is_git_repo;
use super::git::{look, look_raw};
use super::safe_rel_path;
use super::snapshot::MAX_NEW_FILE_BYTES;
use recode_tape::redact::redact_string;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

pub(super) const MAX_FILES: usize = 40;
/// So many files outside the project are named; the others are counted.
const MAX_OUTSIDE_NAMES: usize = 3;
const MAX_FILE_DIFF_BYTES: usize = 16 * 1024;
const MAX_NEW_LINES: usize = 200;
/// Stands for a line of a key.
const HIDDEN: &str = "[hidden]";

#[derive(Clone, Debug, Serialize)]
pub(super) struct DiffHunkView {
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
pub(super) struct ChangedFileView {
    pub path: String,
    pub status: String,
    pub untracked: bool,
    pub added: usize,
    pub removed: usize,
    pub diff: String,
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

/// What the file is compared with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Since {
    LastCommit,
    /// The project has no commit yet, or the file is as in the last one and something else is staged.
    Staged,
    Nothing,
}

fn bounded_utf8(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.to_owned(), false);
    }
    let mut end = max_bytes;
    while !input.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    (format!("{}\n...[truncated]", &input[..end]), true)
}

fn count_diff_lines(diff: &str) -> (usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added, removed)
}

/// The hunks of `diff`, with the lines as [`super::part`] counts them.
fn parse_diff_hunks(diff: &str) -> Vec<DiffHunkView> {
    let mut hunks = Vec::new();
    let mut cur_header: Option<String> = None;
    let mut cur_lines: Vec<String> = Vec::new();
    let mut cur_added = 0usize;
    let mut cur_removed = 0usize;

    let flush = |hunks: &mut Vec<DiffHunkView>,
                 hdr: &mut Option<String>,
                 lines: &mut Vec<String>,
                 added: &mut usize,
                 removed: &mut usize| {
        if let Some(header) = hdr.take() {
            let idx = hunks.len();
            hunks.push(DiffHunkView {
                index: idx,
                header,
                added: *added,
                removed: *removed,
                lines: std::mem::take(lines),
                hidden: Vec::new(),
            });
            *added = 0;
            *removed = 0;
        }
    };

    for line in diff.lines() {
        if line.starts_with("@@") {
            flush(
                &mut hunks,
                &mut cur_header,
                &mut cur_lines,
                &mut cur_added,
                &mut cur_removed,
            );
            cur_header = Some(line.to_string());
            continue;
        }
        if cur_header.is_some() {
            if line.starts_with('+') && !line.starts_with("+++") {
                cur_added += 1;
            } else if line.starts_with('-') && !line.starts_with("---") {
                cur_removed += 1;
            }
            cur_lines.push(line.to_string());
        }
    }
    flush(
        &mut hunks,
        &mut cur_header,
        &mut cur_lines,
        &mut cur_added,
        &mut cur_removed,
    );
    hunks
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
    rel_path: PathBuf,
    code: String,
    untracked: bool,
}

/// What is shown of a file, with the name of that or the reason why it has none.
struct Seen {
    diff: String,
    shown: Result<String, &'static str>,
    raw: Vec<u8>,
    since: Since,
}

/// What there is to say of a changed file.
pub(super) struct Text {
    pub path: String,
    pub code: String,
    pub untracked: bool,
    pub shown: Result<String, &'static str>,
    pub raw: Vec<u8>,
    pub diff: String,
    pub since: Since,
}

/// The file as the page shows it, without credentials and within the limits.
pub(super) fn view_of(file: Text) -> ChangedFileView {
    let (redacted, _) = redact_string(&file.diff);
    let (diff, truncated) = bounded_utf8(&redacted, MAX_FILE_DIFF_BYTES);
    let (added, removed) = count_diff_lines(&diff);
    let hunks = parse_diff_hunks(&file.diff).into_iter();
    ChangedFileView {
        path: file.path,
        status: file.code.trim().to_owned(),
        untracked: file.untracked,
        added,
        removed,
        diff,
        truncated,
        hunks: hunks.map(DiffHunkView::without_keys).collect(),
        not_whole: file.shown.as_ref().err().copied().unwrap_or_default(),
        shown: file.shown.ok(),
        raw: file.raw,
        since: file.since,
        code: file.code,
    }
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

/// The first bytes of a new file, or where it leads when it is a link.
fn read_new(file: &Path) -> std::io::Result<(Vec<u8>, Result<String, &'static str>)> {
    let meta = file.symlink_metadata()?;
    if meta.is_symlink() {
        let to = std::fs::read_link(file)?;
        let to = to.as_os_str().as_encoded_bytes();
        return Ok((to.to_vec(), Ok(name_of("-> ", to)?)));
    }
    if meta.is_dir() {
        return Ok((Vec::new(), Err("is a folder with a repository of its own")));
    }
    let mut file = std::fs::File::open(file)?;
    let mut first = Vec::new();
    let most = MAX_FILE_DIFF_BYTES as u64 + 1024;
    file.by_ref().take(most).read_to_end(&mut first)?;
    if meta.len() > MAX_NEW_FILE_BYTES {
        let why = "is larger than 8 MiB, and no copy is kept of a new file that large";
        return Ok((first, Err(why)));
    }
    let name = name_of("??", first.chain(file.take(MAX_NEW_FILE_BYTES)))?;
    Ok((first, Ok(name)))
}

/// The first lines of a new file, as Git would show them. The review of the changes reads its lines by
/// the header that says where they are.
fn diff_of_new(path: &str, text: &str) -> String {
    let lines: Vec<&str> = text.lines().take(MAX_NEW_LINES).collect();
    let header = match lines.len() {
        0 => String::new(),
        count => format!("@@ -0,0 +1,{count} @@\n"),
    };
    let added: String = lines.iter().map(|line| format!("+{line}\n")).collect();
    format!("--- /dev/null\n+++ b/{path}\n{header}{added}")
}

async fn see_untracked(abs: PathBuf, path_arg: String) -> Seen {
    let read = tokio::task::spawn_blocking(move || read_new(&abs)).await;
    let Ok(Ok((first, shown))) = read else {
        return Seen {
            diff: format!("(untracked file: {path_arg})"),
            shown: Err("cannot be read, so no copy of it can be kept"),
            raw: Vec::new(),
            since: Since::Nothing,
        };
    };
    Seen {
        diff: diff_of_new(&path_arg, &String::from_utf8_lossy(&first)),
        shown,
        raw: Vec::new(),
        since: Since::Nothing,
    }
}

fn see_tracked(code: &str, found: Option<(Vec<u8>, Since)>) -> Seen {
    let is_found = found.is_some();
    let (raw, since) = found.unwrap_or((Vec::new(), Since::Nothing));
    // What is staged is not all when there are edits after it.
    let is_all = is_found && (since != Since::Nothing || code.ends_with(' '));
    let name = name_of(code, &raw[..]).ok().filter(|_| is_all);
    Seen {
        diff: String::from_utf8_lossy(&raw).into_owned(),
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
    /// There are more than [`MAX_FILES`].
    pub(super) more_omitted: bool,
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

pub(super) async fn collect_changes_fast(project: &Path) -> Result<Option<Changes>, String> {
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
    let mut more_omitted = false;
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
        if parsed_entries.len() >= MAX_FILES {
            more_omitted = true;
            continue;
        }
        let Some(rel_path) = safe_rel_path(path_str) else {
            continue;
        };
        let path_arg = rel_path.to_string_lossy().into_owned();
        let untracked = code == "??";
        parsed_entries.push(ParsedStatusEntry {
            path_arg,
            rel_path,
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
    let untracked = parsed_entries
        .iter()
        .filter(|e| e.untracked)
        .map(|e| see_untracked(project.join(&e.rel_path), e.path_arg.clone()));
    let untracked = futures_util::future::join_all(untracked).await;
    let mut untracked = untracked.into_iter().peekable();

    let mut files = Vec::with_capacity(parsed_entries.len());
    for entry in parsed_entries {
        let new = untracked.next_if(|_| entry.untracked);
        let seen = new.unwrap_or_else(|| see_tracked(&entry.code, diffs.remove(&entry.path_arg)));

        files.push(view_of(Text {
            path: entry.path_arg,
            code: entry.code,
            untracked: entry.untracked,
            shown: seen.shown,
            raw: seen.raw,
            diff: seen.diff,
            since: seen.since,
        }));
    }

    Ok(Some(Changes {
        branch,
        files,
        more_omitted,
        outside,
    }))
}

pub(super) async fn collect_changed_files(
    project: &Path,
) -> Result<(Vec<ChangedFileView>, bool), String> {
    match collect_changes_fast(project).await? {
        Some(found) => Ok((found.files, found.more_omitted)),
        None => Ok((Vec::new(), false)),
    }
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
    fn a_new_file_is_one_hunk_and_an_empty_one_has_none() {
        let hunks = parse_diff_hunks(&diff_of_new("a.txt", "one\ntwo\n"));
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].header, "@@ -0,0 +1,2 @@");
        assert_eq!(hunks[0].lines, ["+one", "+two"]);
        assert_eq!(
            diff_of_new("empty.txt", ""),
            "--- /dev/null\n+++ b/empty.txt\n"
        );
    }

    #[test]
    fn a_key_in_a_hunk_is_hidden_and_every_line_keeps_its_place() {
        let key = format!("ghp_{}", "a1B2".repeat(9));
        let diff = format!(
            "--- a/app.js\n+++ b/app.js\n@@ -1,2 +1,2 @@ use(\"{key}\")\n const a = 1;\n-old(\"{key}\");\n+new();\n"
        );
        let hunk = parse_diff_hunks(&diff).remove(0).without_keys();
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
        let hunk = parse_diff_hunks(&diff).remove(0).without_keys();
        assert_eq!(hunk.lines.len(), 5, "{:?}", hunk.lines);
        assert_eq!([&hunk.lines[0], &hunk.lines[4]], ["+first", "+last"]);
        assert!(!hunk.lines.concat().contains(&body), "{:?}", hunk.lines);
    }

    #[tokio::test]
    async fn collect_changes_fast_handles_batched_modified_staged_deleted_and_untracked_files() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();

        // Non-git dir returns Ok(None) cleanly
        assert!(collect_changes_fast(repo).await.unwrap().is_none());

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

        let found = collect_changes_fast(repo).await.unwrap().unwrap();
        let files = found.files;
        assert_eq!(found.branch, "main");
        assert!(!found.more_omitted);
        assert_eq!(found.outside.count, 0);
        assert_eq!(files.len(), 8);

        let by_path: HashMap<&str, &ChangedFileView> =
            files.iter().map(|f| (f.path.as_str(), f)).collect();
        for i in 1..=5 {
            let p = format!("src/mod_{i}.py");
            let v = by_path[p.as_str()];
            assert!(!v.untracked);
            assert_eq!(v.added, 1);
            assert!(!v.hunks.is_empty());
        }
        assert_eq!(by_path["keep_deleted.txt"].removed, 1);
        assert_eq!(by_path["staged_new.py"].added, 1);
        let untracked = by_path["untracked_note.md"];
        assert!(untracked.untracked);
        assert_eq!(untracked.added, 2);
    }
}
