//! Field's saved routines, in `.recode/field/routines.json` of the project.
//!
//! People may edit the file by hand. One that is damaged is left as it is, and every request here
//! answers with what is wrong.

use super::{field_dir, validate_safe_url};
use crate::state_reply::Refusal;
use crate::{Shared, api_authenticated, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use recode_ext::state_file::{StateFile, Store};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

const MAX_ROUTINES: usize = 32;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RoutineStep {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) target: String,
    #[serde(default)]
    pub(crate) args: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct FieldRoutine {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) steps: Vec<RoutineStep>,
}

fn routines_file(state: &Shared) -> Result<StateFile, Refusal> {
    // This moves the folder of an earlier version.
    field_dir(state)?;
    Ok(routines_as_they_are(state))
}

fn routines_as_they_are(state: &Shared) -> StateFile {
    let data = state.resolve_dirs().map(|dirs| dirs.data);
    let name = ".recode/field/routines.json";
    StateFile::in_project(&state.current_project(), name, data)
}

pub(crate) fn store(state: &Shared) -> Option<Store> {
    // Looking for damage must change nothing.
    let file = routines_as_they_are(state);
    let what = "the routines of this project";
    Some(Store::of::<Vec<FieldRoutine>>(what, file))
}

fn answer(state: &Shared, result: Result<Value, Refusal>) -> Response {
    match result {
        Ok(body) => Json(body).into_response(),
        Err(refusal) => refusal.answer(state),
    }
}

/// The routine that a run was asked for.
pub(super) fn find(state: &Shared, id: &str) -> Result<FieldRoutine, Refusal> {
    let routines: Vec<FieldRoutine> = routines_file(state)?.read()?;
    let found = routines.into_iter().find(|routine| routine.id == id.trim());
    found.ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "Routine not found."))
}

pub(crate) async fn get_routines(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    answer(&state, listed(&state))
}

fn listed(state: &Shared) -> Result<Value, Refusal> {
    let file = routines_file(state)?;
    let routines: Vec<FieldRoutine> = file.read()?;
    Ok(json!({ "path": file.path().display().to_string(), "routines": routines }))
}

#[derive(Deserialize)]
pub(crate) struct SaveRoutineRequest {
    #[serde(default)]
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    steps: Vec<RoutineStep>,
}

pub(crate) async fn save_routine(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<SaveRoutineRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let saved = routine_from(body).and_then(|routine| save(&state, routine));
    answer(&state, saved)
}

fn routine_from(body: SaveRoutineRequest) -> Result<FieldRoutine, Refusal> {
    let refused = |error: &str| Refusal::new(StatusCode::BAD_REQUEST, error);
    let name = body.name.trim();
    if name.is_empty() || name.len() > 80 {
        return Err(refused("Routine name must be between 1 and 80 characters."));
    }
    if body.steps.is_empty() || body.steps.len() > 16 {
        return Err(refused("Routine must contain 1 to 16 steps."));
    }
    for step in &body.steps {
        if step.action == "navigate" {
            validate_safe_url(&step.target).map_err(refused)?;
        }
    }
    let id = if body.id.trim().is_empty() {
        let mut slug: String = name
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        slug.truncate(32);
        slug.trim_matches('-').to_string()
    } else {
        body.id.trim().to_string()
    };
    Ok(FieldRoutine {
        id: if id.is_empty() {
            "routine".to_string()
        } else {
            id
        },
        name: name.to_string(),
        description: body.description.trim().to_string(),
        steps: body.steps,
    })
}

fn save(state: &Shared, routine: FieldRoutine) -> Result<Value, Refusal> {
    let file = routines_file(state)?;
    let routines = file.update(|routines: &mut Vec<FieldRoutine>| {
        if let Some(known) = routines.iter_mut().find(|known| known.id == routine.id) {
            *known = routine;
        } else if routines.len() < MAX_ROUTINES {
            routines.push(routine);
        } else {
            return Err(Refusal::new(
                StatusCode::BAD_REQUEST,
                "Maximum saved routines limit (32) reached.",
            ));
        }
        Ok(routines.clone())
    })?;
    Ok(json!({ "path": file.path().display().to_string(), "routines": routines }))
}

#[derive(Deserialize)]
pub(crate) struct RoutineIdRequest {
    pub(super) id: String,
    #[serde(default)]
    pub(super) approved: bool,
}

pub(crate) async fn delete_routine(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<RoutineIdRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let left = routines_file(&state).and_then(|file| {
        file.update(|routines: &mut Vec<FieldRoutine>| {
            routines.retain(|routine| routine.id != body.id.trim());
            Ok(json!({ "routines": routines }))
        })
    });
    answer(&state, left)
}
