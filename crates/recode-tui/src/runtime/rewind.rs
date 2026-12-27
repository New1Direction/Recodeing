//! `/rewind`, `/undo` and `/redo` in the running terminal: the agent goes back, and the screen
//! follows. What is done and said is [`recode_agent::recovery`]'s, as in every front end.

use crate::rewind_picker::{RewindRequest, TuiRewindPoint};
use crate::state::AppState;
use recode_agent::recovery::{RecoveryError, ago, went_back};
use recode_agent::{Agent, RewindPoint};

pub(super) async fn open_rewind_picker(agent: &Agent, state: &mut AppState) {
    match agent.rewind_points().await {
        Ok(points) => {
            let shown = |point: RewindPoint| TuiRewindPoint {
                message: point.message.as_str().to_owned(),
                text: point.text,
                age: ago(point.created_ms),
                files: point.files.ok().map(|files| files.files.len()),
            };
            state.open_rewind_picker(points.into_iter().map(shown).collect());
        }
        Err(error) => state.push_notice(&error.to_string(), true),
    }
}

pub(super) async fn rewind(agent: &mut Agent, state: &mut AppState, request: &RewindRequest) {
    match agent.go_back(request).await {
        Ok(back) => {
            let notice = went_back(&back, "/resume");
            state.apply_rewind(back.take.as_str(), &back.messages, &back.text, &notice);
        }
        Err(error) => state.push_notice(&error.to_string(), true),
    }
}

pub(super) async fn undo(agent: &Agent, state: &mut AppState, arg: Option<&str>) {
    let done = match agent.recovery() {
        Ok(recovery) => recovery.undo_command(arg).await,
        Err(error) => Err(error),
    };
    say(state, done);
}

pub(super) async fn redo(agent: &Agent, state: &mut AppState) {
    let done = match agent.recovery() {
        Ok(recovery) => recovery.redo_command().await,
        Err(error) => Err(error),
    };
    say(state, done);
}

fn say(state: &mut AppState, done: Result<String, RecoveryError>) {
    match done {
        Ok(text) => state.push_notice(&text, false),
        Err(error) => state.push_notice(&error.to_string(), true),
    }
}
