//! The files of the branches of a chat: a whole folder to begin with, what each branch made of it, how those differ, and
//! bringing one into the project.
//!
//! Everything lasting is in the project's [`Store`], as trees with refs of their own, `refs/branches/<group>/start` and
//! `refs/branches/<group>/<number of the branch>`. So branches can be compared when their folders are gone.
//!
//! | Part | What it does |
//! | --- | --- |
//! | [`begin`], [`lay_out`] | The tree that all branches of a group begin with, and the folder that is copied for each |
//! | [`repository`] | Gives that folder a repository of its own |
//! | [`outside`] | What does not come along: only installed dependencies do, the rest is named |
//! | [`end`](mod@end) | Keeps what a branch made |
//! | [`made`] | Makes a folder with only that, for a check to run in |
//! | [`compare`] | Says how two of the trees differ |
//! | [`bring`](mod@bring) | Brings what a branch changed into the project |
//!
//! An agent works in the folder of a branch and can write what it likes there, also into `.git`, whose settings can name
//! programs. So Git never looks at such a folder with that repository, only with the store's.
//!
//! # Limits
//!
//! - What a snapshot does not hold ([`super::snapshot`]) is not in a branch either: private files, new files over 8 MiB,
//!   and what Git ignores. Installed dependencies are there as they are in the project now, not as they were then.
//! - Of the permission bits only whether a file can be run counts as a change.
//! - The trees last until the group is deleted. Then the room that they took is free with the next clean-up of the store.

mod bring;
mod compare;
mod end;
mod made;
mod outside;
mod repository;

pub(crate) use bring::{Asked, bring, preview};
pub(crate) use compare::{change, changes};
pub(crate) use end::{End, end};
pub(crate) use made::make;
pub(crate) use outside::{not_held, outside, repositories};

use super::checkpoints::{self, Answer, failed};
use super::moment::{self, Recorded, Was};
use super::snapshot::{self, Modes, SnapshotError, Store, ask_project, first_line};
use crate::Shared;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const REFS: &str = "refs/branches";
/// The error of an answer when nothing more is to be said.
const FAILED: &str = "branch_failed";
/// How often the store is asked for again while something else uses it. Each time takes half a minute.
const TRIES: usize = 10;

/// The group of branches that is worked on.
#[derive(Clone, Copy)]
pub(crate) struct Of<'a> {
    pub state: &'a Shared,
    pub project: &'a Path,
    /// Its id, which only has small letters, digits and `_`.
    pub group: &'a str,
}

impl Of<'_> {
    async fn store(self) -> Result<Store, SnapshotError> {
        let mut tries = 1;
        loop {
            match checkpoints::open(self.state, self.project).await {
                Err(SnapshotError::Busy) if tries < TRIES => tries += 1,
                done => return done,
            }
        }
    }

    fn name(self, side: Side) -> String {
        match side {
            Side::Start => format!("{REFS}/{}/start", self.group),
            Side::Branch(n) => format!("{REFS}/{}/{n}", self.group),
        }
    }
}

/// One of the trees of a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Start,
    /// What the branch with this number made.
    Branch(u32),
}

/// What the branches begin with.
pub(crate) enum Begin {
    /// The files as they were at a step of the chat.
    Then(Box<Recorded>),
    /// The files as they are.
    Now,
}

/// A file or folder of the project that the branches do not have.
#[derive(Debug)]
pub(crate) struct Behind {
    pub path: PathBuf,
    /// Whether the project still has it as it was.
    pub is_there: bool,
}

/// What the commit of a tree says besides the permission bits.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Note {
    /// The commit that was checked out in the project.
    commit: Option<String>,
}

/// A tree that is kept.
struct Kept {
    tree: String,
    modes: Modes,
    note: Note,
}

fn cannot(cause: SnapshotError) -> Answer {
    failed(FAILED, &cause)
}

/// Keep the files that the branches of a new group begin with. The answer names those that they do not have.
pub(crate) async fn begin(of: Of<'_>, from: Begin) -> Result<Vec<Behind>, Answer> {
    let began = async {
        let store = of.store().await?;
        let name = of.name(Side::Start);
        match from {
            Begin::Then(recorded) => {
                let commit = recorded.moment.commit.clone();
                let was = moment::was(&store, *recorded).await?;
                let (tree, ignored) = match super::has_repository(of.state, of.project) {
                    true => (was.tree, Vec::new()),
                    false => outside::by_rules(&store, was.tree).await?,
                };
                keep(&store, &name, &tree, &was.modes, commit).await?;
                let missing = was.missing.into_iter();
                let behind = missing.map(|file| (file.path, file.is_there));
                // The recording has them, so nothing is lost.
                let behind = behind.chain(ignored.into_iter().map(|path| (path, true)));
                Ok(behind
                    .map(|(path, is_there)| Behind { path, is_there })
                    .collect())
            }
            Begin::Now => {
                let saved = snapshot::save(&store, &[]).await?;
                let commit = checked_out(of).await;
                keep(&store, &name, &saved.tree, &saved.modes, commit).await?;
                let left_out = [saved.left_out, saved.unreadable].concat();
                let repositories = outside::inner(of.state, of.project).await?;
                let behind = outside::named(left_out, repositories).into_iter();
                let behind = behind.map(|path| Behind {
                    path,
                    is_there: true,
                });
                Ok(behind.collect())
            }
        }
    };
    began.await.map_err(cannot)
}

/// The commit that is checked out in the project. `None` without one.
async fn checked_out(of: Of<'_>) -> Option<String> {
    if !super::has_repository(of.state, of.project) {
        return None;
    }
    let last = ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"];
    let said = ask_project(of.project, &last, Vec::new()).await.ok()?;
    Some(first_line(&said)).filter(|commit| !commit.is_empty())
}

/// Make the whole folder `into`, which is not there yet, for the branches of a group to be copied from: its files, a
/// repository when the project has one, and the installed dependencies. The answer names those.
pub(crate) async fn lay_out(of: Of<'_>, into: &Path) -> Result<Vec<PathBuf>, Answer> {
    let laid_out = async {
        let store = of.store().await?;
        let start = kept(&store, &of.name(Side::Start)).await?;
        std::fs::create_dir_all(into).map_err(snapshot::files)?;
        let was = Was {
            tree: start.tree,
            modes: start.modes,
            missing: Vec::new(),
        };
        moment::write_out(&store, was, into).await?;
        // The project's folder is looked at from here on, and not the store.
        drop(store);
        if super::has_repository(of.state, of.project) {
            repository::make(of.project, start.note.commit.as_deref(), into).await?;
        }
        let outside = outside::look(of.state, of.project).await?;
        outside::take_along(of.project, outside.along, into).await
    };
    laid_out.await.map_err(cannot)
}

/// Let go of everything that the store has of a group.
pub(crate) async fn forget(of: Of<'_>) -> Result<(), Answer> {
    let forgotten = async {
        let store = of.store().await?;
        let all = format!("{REFS}/{}/", of.group);
        let names = store
            .git(&["for-each-ref", "--format=delete %(refname)", &all])
            .await?;
        store.git_with(&["update-ref", "--stdin"], names).await
    };
    forgotten.await.map(|_| ()).map_err(cannot)
}

/// Keep `tree` in the store under `name`, with what it needs to become files again.
async fn keep(
    store: &Store,
    name: &str,
    tree: &str,
    modes: &Modes,
    commit: Option<String>,
) -> Result<(), SnapshotError> {
    store.keep(tree).await?;
    let note = serde_json::to_string(&Note { commit }).unwrap_or_default();
    let message = format!("{note}\n\n{}", modes.note());
    let commit = checkpoints::commit(store, tree, None, &message).await?;
    store.git(&["update-ref", name, &commit]).await.map(|_| ())
}

/// The tree that the store has under `name`. One that is not there is an error.
async fn kept(store: &Store, name: &str) -> Result<Kept, SnapshotError> {
    let fields = "--format=%(tree)%00%(contents:subject)%00%(contents:body)";
    let said = store.git(&["for-each-ref", fields, name]).await?;
    let said = String::from_utf8_lossy(&said);
    let mut parts = said.splitn(3, '\0');
    let tree = parts.next().unwrap_or_default().trim();
    if tree.is_empty() {
        return Err(SnapshotError::Failed(
            "the files of this branch are not kept any more".to_owned(),
        ));
    }
    let note = parts.next().unwrap_or_default();
    Ok(Kept {
        tree: tree.to_owned(),
        note: serde_json::from_str(note).unwrap_or_default(),
        modes: Modes::from_note(parts.next().unwrap_or_default()),
    })
}
