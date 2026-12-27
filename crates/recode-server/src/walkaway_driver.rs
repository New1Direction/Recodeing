//! Choose the agent before making a worktree or starting a billable run.

use super::super::cli::{agent_command, check_driver};
use super::{LaunchSpec, WalkAwayManager};
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl WalkAwayManager {
    /// Open a manager with the dashboard's own executable for built-in runs and checks.
    /// A relative path is refused. The lookup must never depend on the worktree or PATH.
    pub fn open_with_launcher(data_dir: Option<PathBuf>, executable: &Path) -> Self {
        let mut manager = Self::open(data_dir);
        manager.launcher = executable.is_absolute().then(|| executable.to_path_buf());
        manager
    }

    pub(super) async fn prepare_drivers(
        &self,
        specs: &mut [LaunchSpec],
        cap_micro_usd: u64,
    ) -> Result<(), String> {
        // Before anything is made for them.
        for spec in specs.iter_mut().filter(|spec| spec.fixture.is_none()) {
            spec.provider = spec.provider.trim().to_ascii_lowercase();
            agent_command(&spec.provider, &spec.model, &spec.prompt, cap_micro_usd)?;
            check_driver(&spec.provider)?;
            if spec.provider == "recode" && self.launcher.is_none() {
                return Err("Missing Recodeing executable".into());
            }
        }
        if specs
            .iter()
            .any(|s| s.fixture.is_none() && s.provider != "recode" && s.model.trim().is_empty())
        {
            let detector = Arc::clone(&self.detector);
            let detected = tokio::task::spawn_blocking(move || detector.report(false))
                .await
                .map_err(|e| format!("provider detection task failed: {e}"))?;
            for spec in specs.iter_mut().filter(|s| {
                s.fixture.is_none() && s.provider != "recode" && s.model.trim().is_empty()
            }) {
                spec.model = detected.model_of(&spec.provider);
            }
        }

        Ok(())
    }
}
