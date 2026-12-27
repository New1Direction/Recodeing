//! The file behind an app's database: reading it, changing it, and what a request is told when that
//! did not work. A file that is damaged is reported and left as it is.
//!
//! # Limits
//!
//! - Only the database of the open project can be set aside when it is damaged.
//! - A project is known by its folder. When another project with the same folder name already has a
//!   database, the second one's is `NAME-MARK`, where the mark is made from the folder's path.
//! - A database whose project folder is gone goes to the next project of that name: it was moved, as far
//!   as anyone can tell. Two projects that shared one up to 1.31.0 go on with it, whichever writes
//!   first.

use super::{clean_ident, db_file_path, now_unix, slugify_project};
use crate::{Shared, json_response, status_response};
use axum::http::StatusCode;
use axum::response::Response;
use recode_core::Coded;
use recode_ext::state_file::{StateFile, StateFileError, Store};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const LONGEST_NAME_BEFORE_A_MARK: usize = 33;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct AppDatabaseFile {
    pub(super) slug: String,
    /// The folder of the project that it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<PathBuf>,
    pub(super) updated_unix: u64,
    #[serde(default)]
    pub(super) kv: BTreeMap<String, Value>,
    #[serde(default)]
    pub(super) collections: BTreeMap<String, Vec<Map<String, Value>>>,
}

/// Why a request to an app's database was not carried out.
#[derive(Debug)]
pub(crate) enum Refusal {
    NotFound,
    /// A limit was reached. The text is the answer's `error`.
    Full(&'static str),
    /// There is no data folder to keep a database in.
    NoStorage,
    File(StateFileError),
}

impl From<StateFileError> for Refusal {
    fn from(error: StateFileError) -> Self {
        Self::File(error)
    }
}

impl Refusal {
    pub(crate) fn answer(&self, state: &Shared) -> Response {
        let failed = StatusCode::INTERNAL_SERVER_ERROR;
        match self {
            Self::NotFound => status_response(state, StatusCode::NOT_FOUND),
            Self::Full(error) => {
                json_response(state, StatusCode::CONFLICT, json!({ "error": error }))
            }
            Self::NoStorage => json_response(
                state,
                failed,
                json!({ "error": "db_save_failed", "message": "storage unavailable" }),
            ),
            Self::File(error) => json_response(
                state,
                failed,
                json!({ "error": error.code(), "message": error.to_string() }),
            ),
        }
    }
}

/// `project`'s name with a mark of its own, for when its plain name is another project's.
pub(crate) fn marked_slug(project: &Path) -> String {
    let folder = fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    let mark = hex::encode(&Sha256::digest(folder.as_os_str().as_encoded_bytes())[..3]);
    let name: String = slugify_project(project)
        .chars()
        .take(LONGEST_NAME_BEFORE_A_MARK)
        .collect();
    clean_ident(&format!("{name}-{mark}"), &mark)
}

/// Whether `owner` is a project folder other than `project`.
pub(crate) fn is_another_project(owner: &Path, project: &Path) -> bool {
    match (fs::canonicalize(owner), fs::canonicalize(project)) {
        (Ok(owner), Ok(project)) => owner != project,
        // It was moved or removed.
        (Err(_), _) => false,
        (_, Err(_)) => owner != project,
    }
}

/// The name of the open project's database.
pub(super) fn project_slug(state: &Shared) -> String {
    let project = state.current_project();
    let marked = marked_slug(&project);
    if db_file_path(state, &marked).is_some_and(|path| path.is_file()) {
        return marked;
    }
    let plain = slugify_project(&project);
    // One that cannot be read is reported by whoever asks for its data.
    let held = db_file_path(state, &plain)
        .and_then(|path| StateFile::private(path).read::<AppDatabaseFile>().ok());
    match held.and_then(|held| held.project) {
        Some(owner) if is_another_project(&owner, &project) => marked,
        _ => plain,
    }
}

/// The open project's database, to set aside when it is damaged. Whose it is cannot be read then.
pub(crate) fn store(state: &Shared) -> Option<Store> {
    let file = StateFile::private(db_file_path(state, &project_slug(state))?);
    let what = "everything that this project's app has stored, or the app of another project whose folder \
                has the same name";
    Some(Store::of::<AppDatabaseFile>(what, file))
}

/// The database of `slug`. One that was never written to is empty.
pub(super) fn read(state: &Shared, slug: &str) -> Result<AppDatabaseFile, Refusal> {
    let held = match db_file_path(state, slug) {
        Some(path) => StateFile::private(path).read()?,
        None => AppDatabaseFile::default(),
    };
    Ok(AppDatabaseFile {
        slug: slug.to_owned(),
        project: None,
        ..held
    })
}

/// Saves what `change` makes of the database, unless `change` refuses.
pub(super) fn update<R>(
    state: &Shared,
    slug: &str,
    change: impl FnOnce(&mut AppDatabaseFile) -> Result<R, Refusal>,
) -> Result<R, Refusal> {
    let path = db_file_path(state, slug).ok_or(Refusal::NoStorage)?;
    let owner = (slug == project_slug(state)).then(|| state.current_project());
    StateFile::private(path).update(|held: &mut AppDatabaseFile| {
        let result = change(held)?;
        slug.clone_into(&mut held.slug);
        held.project = owner.or_else(|| held.project.take());
        held.updated_unix = now_unix();
        Ok(result)
    })
}

/// What the open project's app has stored, to start a published or exported copy with.
pub(crate) fn workspace_seed(state: &Shared) -> Result<Value, Refusal> {
    let held = read(state, &project_slug(state))?;
    Ok(json!({ "kv": held.kv, "collections": held.collections }))
}
