//! Taking back a file, a hunk or a line of what the Changes panel showed, and staging a hunk of it.
//!
//! The page says what it showed ([`ChangedFileView::shown`]). When that is not what is there now, nothing is
//! done. A revert first keeps a copy of the file on the list of checkpoints, so that it can be undone, and
//! then writes as a rewind does ([`carry_out`]): whole files, and never over an edit of somebody else. Both
//! wait for a rewind that is under way.
//!
//! # Limits
//!
//! - The agent may be at work. What it does to the file at that moment stops the revert, but the turn takes
//!   the revert for its own work.
//! - The copy has the file, not what was staged of it. When those are different, the answer says so.
//! - A new file over 8 MiB, one that cannot be read, a link that is new and a repository inside the project
//!   are not deleted here.
//! - A new file is deleted with the folders that this leaves empty. The copy brings those back too.
//! - One hunk or line can be taken back only of a file that Git shows as it is, except for line ends: not of
//!   one in UTF-16, and not where the project names a program that changes it.

use super::checkpoints::{
    self, Answer, Going, bad_request, carry_out, failed, parsed, refusal, to_the_end,
};
use super::git::{look, look_raw, look_with, run_git, run_git_into};
use super::snapshot::{self, Content, Saved, SnapshotError, Store, make_link, set_run};
use super::view::{ChangedFileView, Since, collect_changed_files, diff_of};
use super::{changes_view, safe_rel_path};
use super::{part, plain};
use crate::{Shared, api_authenticated, json_response, project_git, status_response};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FAILED: &str = "revert_failed";

/// What the page asks for. A page of an earlier version does not send `shown`.
#[derive(Debug, Deserialize)]
struct Asked {
    path: String,
    shown: Option<String>,
    hunk_index: Option<usize>,
    /// Counted from 0 in the lines of the hunk.
    line: Option<usize>,
}

/// What to do with which part of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    File,
    Hunk(usize),
    Line(usize, usize),
    Staged(usize),
}

type Named = fn(&Asked) -> Option<Part>;

pub(crate) async fn revert_file(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    answer(state, headers, body, |_| Some(Part::File)).await
}

pub(crate) async fn revert_hunk(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    answer(state, headers, body, |asked| {
        asked.hunk_index.map(Part::Hunk)
    })
    .await
}

pub(crate) async fn revert_line(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let line: Named = |asked| Some(Part::Line(asked.hunk_index?, asked.line?));
    answer(state, headers, body, line).await
}

pub(crate) async fn stage_hunk(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    answer(state, headers, body, |asked| {
        asked.hunk_index.map(Part::Staged)
    })
    .await
}

/// Do it, and answer with what there is to show then.
async fn answer(state: Arc<Shared>, headers: HeaderMap, body: Bytes, named: Named) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let shared = state.clone();
    let (status, answer) = to_the_end(async move {
        match change(&shared, &body, named).await {
            Ok(done) => {
                let (status, mut view) = changes_view(&shared).await;
                view["revert"] = done;
                (status, view)
            }
            Err(refused) => refused,
        }
    })
    .await;
    json_response(&state, status, answer)
}

async fn change(state: &Shared, body: &[u8], named: Named) -> Result<Value, Answer> {
    let asked: Asked = parsed(body, "Missing file path.")?;
    let part = match (named(&asked), &asked.shown) {
        (Some(part), _) => part,
        (None, None) => return Err(outdated()),
        (None, Some(_)) => return Err(bad_request("Say which hunk or line of the file.")),
    };
    let path = safe_rel_path(&asked.path);
    let path = path.ok_or_else(|| bad_request("Unsafe or invalid relative path."))?;
    let Some(_alone) = state.files_gate.alone_soon().await else {
        return Err(checkpoints::files_busy());
    };
    let project = state.current_project();
    if !plain::has_repository(state, &project) {
        let hunk = match part {
            Part::File => None,
            Part::Hunk(hunk) => Some((hunk, None)),
            Part::Line(hunk, line) => Some((hunk, Some(line))),
            Part::Staged(_) => {
                let message =
                    "Staging belongs to a commit, and this folder is not kept with commits.";
                return Err(refusal(StatusCode::BAD_REQUEST, "not_available", message));
            }
        };
        let name = path.to_string_lossy();
        return plain::take_back(state, &project, &name, asked.shown.as_deref(), hunk).await;
    }
    plain::refuse_without_repository(state, &project, "Nothing was done").await?;
    let file = One {
        project,
        name: path.to_string_lossy().into_owned(),
        path,
        shown: asked.shown,
    };
    match part {
        Part::Staged(hunk) => file.stage(hunk).await,
        _ => file.revert(state, part).await,
    }
}

fn outdated() -> Answer {
    let message = "This page is of an earlier version of Recodeing: it does not say which state of the file \
                   it shows. Nothing was done. Reload the page, then try again.";
    refusal(StatusCode::CONFLICT, "page_outdated", message)
}

pub(super) fn no_such_hunk() -> Answer {
    let message = "Requested diff hunk was not found.";
    refusal(StatusCode::BAD_REQUEST, "invalid_hunk", message)
}

/// `said` by Git or the system.
fn not_done(said: &str) -> Answer {
    let message = redact_string(said.trim()).0;
    refusal(StatusCode::BAD_REQUEST, FAILED, &message)
}

fn cannot(cause: SnapshotError) -> Answer {
    failed(FAILED, &cause)
}

/// The file a page asks about.
struct One {
    project: PathBuf,
    path: PathBuf,
    /// The path as Git and the page have it.
    name: String,
    shown: Option<String>,
}

/// What Git has of a file, in the last commit or staged.
struct Kept {
    mode: String,
    /// As Git names it.
    object: String,
    is_last_commit: bool,
}

impl Kept {
    fn is_link(&self) -> bool {
        self.mode == "120000"
    }
}

impl One {
    fn conflict(&self, error: &str, said: &str) -> Answer {
        let message = format!("`{}` {said} Nothing was done.", self.name);
        refusal(StatusCode::CONFLICT, error, &message)
    }

    /// The file as it is, if that is what the page showed.
    async fn as_shown(&self) -> Result<ChangedFileView, Answer> {
        let changed = collect_changed_files(&self.project).await;
        let (files, _) = changed.map_err(|said| not_done(&said))?;
        // One that is no longer tracked is there twice: as deleted, and as new.
        let of_it = files.into_iter().filter(|file| file.path == self.name);
        let (same, others): (Vec<_>, Vec<_>) =
            of_it.partition(|file| file.shown.is_some() && file.shown == self.shown);
        if let Some(file) = same.into_iter().next() {
            return Ok(file);
        }
        if let Some(file) = others.iter().find(|file| file.shown.is_none()) {
            return Err(self.conflict("no_copy", &format!("{}.", file.not_whole)));
        }
        if self.shown.is_none() {
            return Err(outdated());
        }
        let said = "has changed since the page showed it.";
        Err(self.conflict("changed_since_shown", said))
    }

    /// One hunk of a file that Git stores in another form than it has in the project cannot be told: the
    /// page shows the file as it is there, which is neither what Git has nor what the program makes.
    async fn refuse_filtered(&self, instead: &str) -> Result<(), Answer> {
        if !project_git::is_filtered(&self.project, &self.name).await {
            return Ok(());
        }
        let message = format!(
            "The project's own settings put this file through a program before Git stores it, so one hunk \
             of it cannot be handled alone. {instead}"
        );
        Err(refusal(StatusCode::CONFLICT, "filtered_file", &message))
    }

    async fn stage(&self, hunk: usize) -> Result<Value, Answer> {
        self.refuse_filtered("Stage the whole file with `git add`.")
            .await?;
        let file = self.as_shown().await?;
        let shown = part::hunks(&file.raw).unwrap_or_default();
        let wanted = shown.get(hunk).ok_or_else(no_such_hunk)?;
        // The page shows what changed since the last commit. Of that, this is not staged yet.
        let left = diff_of(&self.project, &[], &[&self.name]).await;
        let left = left.map_err(|said| not_done(&said))?.unwrap_or_default();
        let left_hunks = part::hunks(&left).unwrap_or_default();
        let Some(same) = left_hunks.iter().find(|left| left.is_same_as(wanted)) else {
            let message = "The hunk is staged already, or only partly. Nothing was done. `git add` stages the \
                           whole file.";
            return Err(refusal(StatusCode::CONFLICT, "stale_hunk", message));
        };
        // Git reads the names in a patch from the top of the repository, and passes over what is not there.
        let above = look(&self.project, &["rev-parse", "--show-prefix"]).await;
        let (_, above, _) = above.map_err(|said| not_done(&said))?;
        let below = format!("--directory={}", above.trim_end_matches(['\r', '\n']));
        let apply = ["apply", "--cached", "--whitespace=nowarn", &below, "-"];
        let applied = look_with(&self.project, &apply, &part::patch(&left, same)).await;
        match applied.map_err(|said| not_done(&said))? {
            (true, ..) => Ok(Value::Null),
            (false, _, said) => {
                let message = redact_string(said.trim()).0;
                Err(refusal(StatusCode::CONFLICT, "stage_failed", &message))
            }
        }
    }

    async fn revert(&self, state: &Shared, part: Part) -> Result<Value, Answer> {
        if part != Part::File {
            self.refuse_filtered("Revert the whole file instead.")
                .await?;
        }
        let paths = [self.path.clone()];
        let store = checkpoints::open(state, &self.project)
            .await
            .map_err(cannot)?;
        // Before the look at it: an edit after this is found when it is written.
        let before = snapshot::save_only(&store, &self.project, &paths).await;
        let file = self.as_shown().await?;
        let before = before.map_err(cannot)?;

        // What it is to be, in a folder of its own.
        let wanted = store.scratch().map_err(cannot)?;
        let place = wanted.path().join(&self.path);
        let folder = place.parent().unwrap_or(wanted.path());
        std::fs::create_dir_all(folder).map_err(|error| self.failed(&error))?;
        let kept = match file.untracked {
            true => self.delete(&store, &before).await?,
            false => self.kept(part, file.since).await?,
        };
        let there = snapshot::content(&store, &before, &self.path)
            .await
            .map_err(cannot)?;
        match (part, there) {
            (Part::File, _) => self.write(kept.as_ref(), &place).await?,
            // A file that is gone comes back as a whole.
            (Part::Hunk(_), None) => self.write(kept.as_ref(), &place).await?,
            (_, now) => {
                self.write_without(&file, part, kept.as_ref(), now, &place)
                    .await?
            }
        }
        let wanted = snapshot::save_only(&store, wanted.path(), &paths)
            .await
            .map_err(cannot)?;
        let to = wanted.tree.clone();
        let plan = snapshot::plan_for(&store, before, wanted, &paths)
            .await
            .map_err(cannot)?;

        let is_kept = kept.as_ref().is_some_and(|kept| kept.is_last_commit);
        let goes_to_commit = part == Part::File && is_kept;
        if plan.is_empty() && !goes_to_commit {
            let said = "is new and as it was staged, so there is nothing to take back. Unstage it with `git \
                        restore --staged` to delete it here.";
            return Err(self.conflict("nothing_to_revert", said));
        }
        let mut copy = None;
        if !plan.is_empty() {
            let going = Going {
                label: format!("Before reverting {}", self.name),
                to: &to,
                part: true,
                is_rewind: false,
                failed: FAILED,
                alone: None,
            };
            copy = Some(carry_out(state, &store, &plan, going).await?.id);
        }
        let still_staged = match goes_to_commit {
            true => self.unstage().await,
            false => None,
        };
        Ok(json!({
            "safety_checkpoint": copy,
            "still_staged": still_staged,
            "staged_was_other": goes_to_commit && !file.code.contains(' '),
        }))
    }

    fn failed(&self, error: &std::io::Error) -> Answer {
        not_done(&format!("`{}`: {error}. Nothing was done.", self.name))
    }

    /// Whether a new file can be deleted. Git has nothing to put in its place.
    async fn delete(&self, store: &Store, before: &Saved) -> Result<Option<Kept>, Answer> {
        let there = snapshot::content(store, before, &self.path).await;
        match there.map_err(cannot)? {
            Some(there) if there.is_link => Err(bad_request("Refusing to remove symlink.")),
            _ => Ok(None),
        }
    }

    /// What Git has of the file: in the last commit, or else staged. When only a part of the changes goes,
    /// that is what the page compared it `with`.
    async fn kept(&self, part: Part, with: Since) -> Result<Option<Kept>, Answer> {
        let last = ["ls-tree", "-z", "HEAD", "--", &self.name];
        let staged = ["ls-files", "-z", "--stage", "--", &self.name];
        let ways = match (part, with) {
            (Part::File, _) => &[(&last[..], "HEAD"), (&staged[..], "")][..],
            (_, Since::LastCommit) => &[(&last[..], "HEAD")],
            (_, Since::Staged) => &[(&staged[..], "")],
            (_, Since::Nothing) => &[],
        };
        for (list, of) in ways {
            let (worked, listed, _) = look(&self.project, list)
                .await
                .map_err(|said| not_done(&said))?;
            // `<mode> …`, and nothing when it is not there.
            let Some((mode, _)) = listed.split_once(' ').filter(|_| worked) else {
                continue;
            };
            if !matches!(mode, "100644" | "100755" | "120000") {
                let said = "is a repository of its own, which is not changed here.";
                return Err(self.conflict("not_a_file", said));
            }
            return Ok(Some(Kept {
                mode: mode.to_owned(),
                object: format!("{of}:./{}", self.name),
                is_last_commit: *of == "HEAD",
            }));
        }
        match part {
            Part::File => Err(self.conflict("not_in_git", "is not in the last commit or staged.")),
            _ => Ok(None),
        }
    }

    /// Write what Git has to `place` as it would write it into the project.
    async fn write(&self, kept: Option<&Kept>, place: &Path) -> Result<(), Answer> {
        let Some(kept) = kept else {
            return Ok(());
        };
        if kept.is_link() {
            let print = ["cat-file", "blob", &kept.object];
            let (worked, to) = look_raw(&self.project, &print)
                .await
                .map_err(|said| not_done(&said))?;
            if !worked {
                return Err(not_done("Git could not read where the link leads."));
            }
            let to = Path::new(project_git::os_str(&to));
            return make_link(to, place).map_err(|error| self.failed(&error));
        }
        let file = File::create(place).map_err(|error| self.failed(&error))?;
        let print = ["cat-file", "--filters", &kept.object];
        match run_git_into(&self.project, &print, file).await {
            Ok((true, ..)) if kept.mode == "100755" => {
                set_run(place, true).map_err(|error| self.failed(&error))
            }
            Ok((true, ..)) => Ok(()),
            Ok((false, _, said)) | Err(said) => Err(not_done(&said)),
        }
    }

    /// Write the file as it is `now` without this `part` of its changes to `place`.
    async fn write_without(
        &self,
        file: &ChangedFileView,
        part: Part,
        kept: Option<&Kept>,
        now: Option<Content>,
        place: &Path,
    ) -> Result<(), Answer> {
        let does_not_fit = || {
            let said = "is not what its changes show, line by line, so a part of them cannot be taken back. \
                        Revert the whole file instead.";
            self.conflict("part_does_not_fit", said)
        };
        let hunks = part::hunks(&file.raw).unwrap_or_default();
        let (hunk, line) = match part {
            Part::Hunk(hunk) => (hunk, None),
            Part::Line(hunk, line) => (hunk, Some(line)),
            Part::File | Part::Staged(_) => return Err(no_such_hunk()),
        };
        let hunk = hunks.get(hunk).ok_or_else(no_such_hunk)?;
        let now = now.filter(|now| !now.is_link).ok_or_else(does_not_fit)?;
        if kept.is_some_and(Kept::is_link) {
            return Err(does_not_fit());
        }
        self.write(kept, place).await?;
        let old = match kept {
            Some(_) => std::fs::read(place).map_err(|error| self.failed(&error))?,
            None => Vec::new(),
        };
        let without = part::without(&now.bytes, &old, hunk, line).ok_or_else(does_not_fit)?;
        // A new file without all that was added to it is not there.
        if without.is_empty() && kept.is_none() {
            return Ok(());
        }
        let written = std::fs::write(place, without);
        let written = written.and_then(|()| set_run(place, now.can_run));
        written.map_err(|error| self.failed(&error))
    }

    /// Take back what is staged of the file. What Git says when that does not work.
    async fn unstage(&self) -> Option<String> {
        let reset = ["reset", "--quiet", "HEAD", "--", &self.name];
        match run_git(&self.project, &reset).await {
            Ok((true, ..)) => None,
            Ok((false, _, said)) | Err(said) => Some(redact_string(said.trim()).0),
        }
    }
}
