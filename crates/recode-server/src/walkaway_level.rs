//! What the `recode` that does the work of a Walk Away run may do: the level on the page, as arguments for it. It is told
//! the level whatever the person's settings say, as those can change before it reads them.
//!
//! # Limits
//!
//! The level is not saved with the run. One that goes on after its limit gets the level that is on the page then.

use super::exec::FixtureConfig;
use super::handle::{LaunchWalkAwayRequest, WalkAwayRunHandle, WalkAwayRunView};
use super::runtime::WalkAwayManager;
use crate::Shared;
use crate::permissions_api::PermissionState;
use crate::run_access::Access;
use std::path::Path;
use std::sync::{Arc, PoisonError, Weak};

/// The level of a run. Of the one it was asked for at and the one on the page when it starts, the stricter holds.
#[derive(Clone)]
pub(crate) struct Level {
    asked_at: Access,
    page: Weak<Shared>,
}

impl Level {
    /// For a run that is asked for now.
    pub(super) fn of(state: &Arc<Shared>) -> Self {
        Self {
            asked_at: on_the_page(state),
            page: Arc::downgrade(state),
        }
    }

    /// The arguments of a `recode` that starts now.
    fn args(&self) -> Vec<&'static str> {
        let access = match self.page.upgrade() {
            Some(state) => self.asked_at.and(&on_the_page(&state)),
            None => self.asked_at.clone(),
        };
        let mut args = access.args();
        if access.gate_mode == "ask" {
            args[1] = "ask";
        }
        if !args.contains(&"--no-secret-reads") {
            args.push("--no-secret-reads");
        }
        args
    }
}

fn on_the_page(state: &Shared) -> Access {
    let chosen = state.permission_state.lock();
    let chosen = chosen.unwrap_or_else(PoisonError::into_inner).clone();
    let intro = &state.config.intro;
    let booth = match (chosen.gate_mode.as_str(), intro.booth.as_str()) {
        ("free", _) if !chosen.free_in_sandbox() => "off",
        // The demo begins with "no questions", which nobody chose.
        ("free", _) if intro.mode != "live" => {
            let by_default = PermissionState {
                gate_mode: "workspace".to_owned(),
                ..chosen
            };
            return Access::of(&by_default, "required");
        }
        (_, "off") => "required",
        (_, booth) => booth,
    };
    Access::of(&chosen, booth)
}

/// The arguments with which the program of `provider` learns the level of its run.
pub(super) fn args_of_level(handle: &WalkAwayRunHandle, provider: &str) -> Vec<&'static str> {
    if provider != "recode" {
        return Vec::new();
    }
    let level = handle.lock_inner().level.clone();
    level.map(|level| level.args()).unwrap_or_default()
}

impl WalkAwayManager {
    /// Launch a single task, a batch or a race, for a caller that has no page.
    pub async fn launch(
        self: &Arc<Self>,
        default_project_root: &Path,
        req: LaunchWalkAwayRequest,
    ) -> Result<Vec<WalkAwayRunView>, String> {
        self.launch_at(default_project_root, req, None).await
    }

    /// Raise the limit of a run that has stopped at it, and let it go on, for a caller that has no page.
    pub async fn bump_cap_and_resume(
        self: &Arc<Self>,
        run_id: &str,
        new_cap_micro_usd: u64,
        override_fixture: Option<FixtureConfig>,
    ) -> Result<WalkAwayRunView, String> {
        self.resume_at(run_id, new_cap_micro_usd, override_fixture, None)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::super::handle::tests::stopped_after;
    use super::*;
    use recode_core::walkaway::WalkAwayRunState;

    fn choose(state: &Shared, gate: &str, booth: &str, no_push: bool) {
        *state.permission_state.lock().unwrap() = PermissionState {
            no_push,
            ..PermissionState::at_start(gate, booth)
        };
    }

    #[tokio::test]
    async fn a_run_is_told_the_stricter_of_the_level_it_was_asked_for_at_and_the_one_now() {
        let state = crate::tests::test_state("live", None);
        let told = |level: &Level| level.args().join(" ");
        let full =
            "--gate workspace --booth required --booth-network deny --no-push --no-secret-reads";

        choose(&state, "free", "off", false);
        let at_full = Level::of(&state);
        assert_eq!(told(&at_full), full);
        choose(&state, "free", "off", true);
        assert_eq!(told(&at_full), full);
        choose(&state, "ask", "required", false);
        assert_eq!(
            told(&at_full),
            "--gate ask --booth required --booth-network deny --no-push --no-secret-reads"
        );

        let at_ask = Level::of(&state);
        choose(&state, "free", "off", false);
        assert_eq!(
            told(&at_ask),
            "--gate ask --booth required --booth-network deny --no-push --no-secret-reads"
        );
        drop(state);
        assert_eq!(told(&at_full), full, "the page is gone");
    }

    #[tokio::test]
    async fn a_run_keeps_its_level_when_it_cannot_go_on() {
        let state = crate::tests::test_state("live", None);
        let data = tempfile::tempdir().unwrap();
        let runs = Arc::new(WalkAwayManager::open(Some(data.path().to_path_buf())));
        let run = Arc::new(stopped_after(&serde_json::json!(0)));
        choose(&state, "ask", "required", false);
        {
            let mut inner = run.lock_inner();
            inner.level = Some(Level::of(&state));
            inner.state = WalkAwayRunState::Completed;
        }
        let known = Arc::clone(&run);
        runs.runs.write().unwrap().insert(run.id.clone(), known);

        choose(&state, "free", "off", false);
        let looser = Some(Level::of(&state));
        let refused = runs.resume_at(&run.id, 1_000_000, None, looser).await;

        assert!(refused.unwrap_err().contains("COMPLETED"));
        let level = run.lock_inner().level.clone().unwrap();
        assert_eq!(
            level.args().join(" "),
            "--gate ask --booth required --booth-network deny --no-push --no-secret-reads"
        );
        runs.shutdown_all();
    }

    #[tokio::test]
    async fn no_questions_in_the_sandbox_stays_in_it() {
        let state = crate::tests::test_state("live", None);
        choose(&state, "free", "required", false);
        let level = Level::of(&state);
        assert_eq!(
            level.args().join(" "),
            "--gate workspace --booth required --booth-network deny --no-push --no-secret-reads"
        );
    }

    #[tokio::test]
    async fn the_demo_gives_a_run_no_more_than_the_default() {
        let state = crate::tests::test_state("demo", None);
        choose(&state, "free", "required", false);
        let level = Level::of(&state);
        assert_eq!(
            level.args().join(" "),
            "--gate workspace --booth required --booth-network deny --no-push --no-secret-reads"
        );
    }
}
